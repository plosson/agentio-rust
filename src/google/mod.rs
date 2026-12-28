pub mod calendar;
pub mod chat;
pub mod files;
pub mod gmail;
mod response;
use response::SdkFields;
pub mod tasks;
mod workers;
use crate::{cli::*, plugins::Context, services};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::{borrow::Cow, time::Duration};

// SDK response fields marked required reject null and missing values,
// including those in later rows. Check a full page before printing it.
fn require_field(value: &Value, label: &str) -> Result<()> {
    if value.is_null() {
        return Err(Error::required(&format!("{label} in Google response")));
    }
    Ok(())
}

fn require_id(item: &Value) -> Result<()> {
    require_field(&item["id"], "ID")
}

// Calendar descriptions and task notes both accept piped text on creation.
// An explicit empty string on update clears the field and must win over stdin.
fn prepare_description(a: &mut Args, flag: &str, create: bool) -> Result<()> {
    if a.get(flag).is_none_or(|value| create && value.is_empty())
        && let Some(value) = read_stdin()?.filter(|s| !s.is_empty())
    {
        a.flags.insert(flag.into(), vec![value]);
    }
    Ok(())
}

fn limit(a: &Args, default: i64, cap: i64) -> String {
    match a.get("limit") {
        None => default.to_string(),
        Some(s) if decimal_number(s) > cap as f64 => cap.to_string(),
        Some(s) => decimal_prefix(s),
    }
}
pub fn enc(s: &str) -> String {
    const ESC: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(s, ESC).to_string()
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn items<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn field_or(data: &Value, key: &str, fallback: &str) -> String {
    if js_truthy(&data[key]) {
        js_label(&data[key])
    } else {
        fallback.into()
    }
}

fn optional_field(data: &Value, key: &str, label: &str) {
    if js_truthy(&data[key]) {
        println!("{label}: {}", js_field(data, key));
    }
}

pub fn opt(v: &Value, key: &str, label: &str) {
    let s = text(v, key);
    if !s.is_empty() {
        println!("{label}: {s}");
    }
}
pub fn query(path: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return path.to_owned();
    }
    format!(
        "{path}?{}",
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", enc(v)))
            .collect::<Vec<_>>()
            .join("&")
    )
}
fn access_field(service: &str) -> &'static str {
    match service {
        "gmail" | "gcal" | "gtasks" => "access_token",
        _ => "accessToken",
    }
}

// googleapis enables Gaxios retries for idempotent methods. This layer
// uses the HTTP status, before Gmail's separate batch retry policy reads
// the service code from the JSON body.
fn sdk_request<T>(
    method: &str,
    mut send: impl FnMut() -> Result<ureq::http::Response<T>>,
) -> Result<ureq::http::Response<T>> {
    if !matches!(method, "GET" | "HEAD" | "OPTIONS" | "PUT" | "DELETE") {
        return send();
    }
    for (attempt, delay) in [100, 500, 1500].into_iter().enumerate() {
        let reply = send();
        match &reply {
            Ok(response) if matches!(response.status().as_u16(), 100..=199 | 408 | 429 | 500..=599) =>
                {}
            Err(Error("NETWORK_ERROR", _)) if attempt < 2 => {}
            _ => return reply,
        }
        drop(reply);
        std::thread::sleep(Duration::from_millis(delay));
    }
    send()
}

#[test]
fn google_transport_retry_limits() {
    for (method, expected) in [("GET", 3), ("POST", 1), ("PATCH", 1)] {
        let mut attempts = 0;
        let result = sdk_request::<()>(method, || {
            attempts += 1;
            Err(Error("NETWORK_ERROR", "connection closed".into()))
        });
        assert!(matches!(result, Err(Error("NETWORK_ERROR", _))));
        assert_eq!(attempts, expected);
    }
}

// Drive, the Workspace editors and Chat use error.code || error.status.
// Gaxios only exposes numbers and strings as codes. A nonempty string
// overrides the HTTP status but cannot match a numeric error category.
fn service_status(http: u16, code: &Value) -> u16 {
    match code {
        Value::String(s) if !s.is_empty() => 0,
        Value::Number(n) => match n.as_f64() {
            Some(0.0) => http,
            Some(v) if v.fract() == 0.0 => v as u16,
            _ => 0,
        },
        _ => http,
    }
}

// The SDK shares temporary access across requests and workers of one client.
// Only the profile lifecycle persists refreshed credentials.
struct Renewal {
    refresh: zeroize::Zeroizing<String>,
    before_request: bool,
    on_denial: bool,
    access: std::sync::OnceLock<Result<zeroize::Zeroizing<String>>>,
}

impl Renewal {
    fn token(&self) -> Result<&str> {
        let result = self.access.get_or_init(|| {
            if self.refresh.is_empty() {
                return Err(config("No refresh token is set."));
            }
            let grant = exchange(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", self.refresh.as_str()),
            ])?;
            Ok(zeroize::Zeroizing::new(js_label(&grant["access_token"])))
        });
        result
            .as_ref()
            .map(|s| s.as_str())
            .map_err(|Error(code, msg)| Error(code, msg.clone()))
    }
}

pub struct Client<'a> {
    base: &'a str,
    token: Option<Cow<'a, str>>,
    renewal: Option<std::sync::Arc<Renewal>>,
}
impl<'a> Client<'a> {
    pub fn new(ctx: &'a Context, base: &'a str) -> Self {
        Self::from_credentials(ctx.service, ctx.credentials, base)
    }
    fn from_credentials(service: &str, credentials: &'a Value, base: &'a str) -> Self {
        // The SDK tests presence before interpolating the bearer into a
        // header. Borrow standard grants and convert imported JSON only once.
        let raw = &credentials[access_field(service)];
        let token = js_truthy(raw).then(|| match raw {
            Value::String(s) => Cow::Borrowed(s.as_str()),
            value => Cow::Owned(js_label(value)),
        });
        let camel = access_field(service) == "accessToken";
        let expiry = if camel { "expiryDate" } else { "expiry_date" };
        let secret = &credentials[if camel {
            "refreshToken"
        } else {
            "refresh_token"
        }];
        let dated = js_truthy(&credentials[expiry]);
        let expiring =
            dated && crate::lifecycle::Refresh::Local.due(credentials.get(expiry), false);
        let renewal = (expiring || (js_truthy(secret) && (!dated || token.is_none()))).then(|| {
            std::sync::Arc::new(Renewal {
                refresh: zeroize::Zeroizing::new(if js_truthy(secret) {
                    js_label(secret)
                } else {
                    String::new()
                }),
                before_request: expiring || token.is_none(),
                on_denial: !dated && token.is_some(),
                access: std::sync::OnceLock::new(),
            })
        });
        Self {
            base,
            token,
            renewal,
        }
    }
    // Like the SDK, report an absent grant at the first authenticated request.
    // This lets argument checks and operation-specific diagnostics run first.
    fn token(&self) -> Result<&str> {
        if let Some(renewal) = &self.renewal
            && (renewal.before_request || renewal.access.get().is_some())
        {
            return renewal.token();
        }
        self.token.as_deref().ok_or_else(|| {
            Error(
                "API_ERROR",
                "No access, refresh token, API key or refresh handler callback is set.".into(),
            )
        })
    }
    fn request(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        self.request_with_status(method, path, payload)
            .map_err(|(_, err)| err)
    }
    // Only replay repeatable requests, once, on an undated grant. Upload
    // streams never enter this path, even if the server responds with 401.
    fn authorized<T>(
        &self,
        send: impl Fn(&str) -> Result<ureq::http::Response<T>>,
    ) -> Result<ureq::http::Response<T>> {
        if let Some(renewal) = &self.renewal
            && renewal.on_denial
            && renewal.access.get().is_none()
            && let Some(original) = self.token.as_deref()
        {
            let response = send(original)?;
            if matches!(response.status().as_u16(), 401 | 403) {
                return send(renewal.token()?);
            }
            return Ok(response);
        }
        send(self.token()?)
    }
    fn send(
        &self,
        method: &str,
        path: &str,
        payload: impl services::JsonBody,
        fields: SdkFields<'_>,
    ) -> Result<ureq::http::Response<Value>> {
        let url = format!("{}{path}", self.base);
        #[cfg(test)]
        let url = if self.base.starts_with("https://") {
            oauth_endpoint(self.base) + path
        } else {
            url
        };
        self.authorized(|token| {
            sdk_request(method, || {
                let reply = services::request_following_redirects(
                    method,
                    &url,
                    Some(token),
                    &payload,
                    "*/*",
                    Duration::from_secs(60),
                    services::FETCH_REDIRECT_LIMIT,
                )?;
                // Gaxios finishes reading the response before deciding whether
                // this attempt failed at the transport or HTTP layer. In particular
                // a truncated 403 must not be reported as a permission denial.
                let status = reply.status();
                let limit = if !status.is_success() {
                    1024 * 1024
                } else if matches!(fields, SdkFields::Gmail(view) if view.includes_content()) {
                    // Allow a 50 MiB incoming message plus base64 and JSON overhead.
                    80 * 1024 * 1024
                } else {
                    32 * 1024 * 1024
                };
                let data = match read_sdk_fields(reply, limit, fields) {
                    Ok(data) if status.is_success() => data,
                    Ok(data) => api_error_data(status.as_u16(), data, token),
                    Err(e) if e.0 == "NETWORK_ERROR" || status.is_success() => return Err(e),
                    Err(_) => Value::Null,
                };
                let mut response = ureq::http::Response::new(data);
                *response.status_mut() = status;
                Ok(response)
            })
        })
    }
    // Drive, Docs and Chat send one-shot upload streams. A 303 can
    // retrieve a receipt, but no redirect may send the file a second time.
    fn upload_stream(
        &self,
        method: &str,
        url: &str,
        content_type: &str,
        stream: &mut impl std::io::Read,
        timeout: Duration,
        receipt: &[&str],
    ) -> std::result::Result<Value, (u16, Error)> {
        let offline = |err| (0, err);
        let token = self.token().map_err(offline)?;
        let reply = services::follow_redirects(
            method,
            url,
            timeout,
            services::FETCH_REDIRECT_LIMIT,
            |method, url, authorized, remaining| {
                let agent = services::http_agent(remaining);
                if method == "GET" {
                    return services::request_with(
                        &agent,
                        method,
                        url,
                        authorized.then_some(token),
                        &Value::Null,
                        "*/*",
                    );
                }
                let request = match method {
                    "POST" => agent.post(url),
                    "PATCH" => agent.patch(url),
                    _ => return Err(invalid("Unsupported upload method")),
                };
                let response = request
                    .header("Authorization", format!("Bearer {token}"))
                    .header("Content-Type", content_type)
                    .send(ureq::SendBody::from_reader(&mut *stream))
                    .map_err(|e| {
                        Error(
                            "NETWORK_ERROR",
                            services::fetch_reason(url, e)
                                .unwrap_or_else(|| "Upload failed".into()),
                        )
                    })?;
                if matches!(response.status().as_u16(), 301 | 302 | 307 | 308)
                    && response.headers().contains_key("location")
                {
                    return Err(Error(
                        "NETWORK_ERROR",
                        "Request body is a ReadableStream and cannot be replayed for this redirect"
                            .into(),
                    ));
                }
                Ok(response)
            },
        )
        .map_err(offline)?;
        // A dropped error response is a transport failure too. Never use
        // partial metadata to share a file or post a message.
        let status = reply.status();
        let limit = if status.is_success() {
            10 * 1024 * 1024
        } else {
            1024 * 1024
        };
        let data = read_sdk_fields(reply, limit, SdkFields::Object(receipt)).map_err(offline)?;
        if status.is_success() {
            return Ok(data);
        }
        let error = api_error_data(status.as_u16(), data, token);
        let code = service_status(status.as_u16(), &error["error"]["code"]);
        let message = error["error"]["message"]
            .as_str()
            .unwrap_or("Google API error");
        Err((code, Error("API_ERROR", message.into())))
    }

    // Gaxios completes the body within each GET attempt. Stage it before
    // returning so retries restart at the original URL and a partial body
    // can never truncate a previous export. Large responses spill to disk.
    fn media(&self, url: &str, operation: &str) -> Result<ureq::http::Response<ureq::Body>> {
        use std::io::Seek;
        self.authorized(|token| {
            sdk_request("GET", || {
                let response = services::request_following_redirects(
                    "GET",
                    url,
                    Some(token),
                    &Value::Null,
                    "*/*",
                    Duration::from_secs(120),
                    20,
                )?;
                let (parts, mut body) = response.into_parts();
                let mut staged = tempfile::spooled_tempfile(1024 * 1024);
                std::io::copy(&mut body.as_reader(), &mut staged).map_err(|e| {
                    match services::body_disconnect(&e) {
                        Some(Error(_, reason)) => Error("NETWORK_ERROR", reason),
                        None => e.into(),
                    }
                })?;
                staged.rewind()?;
                Ok(ureq::http::Response::from_parts(
                    parts,
                    ureq::Body::builder().reader(staged),
                ))
            })
        })
        .map_err(|Error(_, reason)| Error("API_ERROR", format!("Failed to {operation}: {reason}")))
    }
    fn request_with_status(
        &self,
        method: &str,
        path: &str,
        payload: Value,
    ) -> std::result::Result<Value, (u16, Error)> {
        self.request_with_codes(method, path, payload)
            .map_err(|(status, _, error)| (status, error))
    }

    fn request_with_service_status(
        &self,
        method: &str,
        path: &str,
        payload: Value,
        fields: SdkFields<'_>,
    ) -> std::result::Result<Value, (u16, Error)> {
        self.request_decoded(method, path, payload, fields)
            .map_err(|(http, code, error)| (service_status(http, &code), error))
    }

    // The SDK exposes both the HTTP status and the service code. Gmail
    // uses the latter for retry decisions, including quota responses.
    fn request_with_codes(
        &self,
        method: &str,
        path: &str,
        payload: Value,
    ) -> std::result::Result<Value, (u16, Value, Error)> {
        self.request_decoded(method, path, payload, SdkFields::All)
    }

    fn get_fields(&self, path: &str, fields: &[&str]) -> Result<Value> {
        self.request_decoded("GET", path, Value::Null, SdkFields::Object(fields))
            .map_err(|(_, _, err)| err)
    }

    fn request_decoded(
        &self,
        method: &str,
        path: &str,
        payload: impl services::JsonBody,
        fields: SdkFields<'_>,
    ) -> std::result::Result<Value, (u16, Value, Error)> {
        let response = self
            .send(method, path, payload, fields)
            .map_err(|e| (0, Value::Null, e))?;
        let status = response.status();
        if !status.is_success() {
            let error = response.into_body();
            // Gaxios copies an explicit service code even when it is not
            // an HTTP status. Only a numeric 404 matches the SDK's strict
            // not-found check. Batch retry falls back to HTTP for nonnumbers.
            let code = error["error"]
                .get("code")
                .cloned()
                .unwrap_or_else(|| status.as_u16().into());
            let missing = code.as_f64() == Some(404.0);
            let message = error["error"]["message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    if error.is_null() {
                        format!("Service returned HTTP {}", status.as_u16())
                    } else {
                        format!("Request failed with status code {}", status.as_u16())
                    }
                });
            return Err((
                status.as_u16(),
                code,
                Error(if missing { "NOT_FOUND" } else { "API_ERROR" }, message),
            ));
        }
        Ok(response.into_body())
    }
}
fn api_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}
// Gaxios selects the decoder by Content-Type. In particular a plain-text
// body that looks like a list of IDs must never drive a follow-up write.
// A completed malformed JSON response becomes text, but a broken transfer
// is still an error. Raw fetch callers use the strict JSON reader below.
fn read_sdk_data(reply: ureq::http::Response<ureq::Body>, limit: u64) -> Result<Value> {
    read_sdk_fields(reply, limit, SdkFields::All)
}

fn read_sdk_fields(
    reply: ureq::http::Response<ureq::Body>,
    limit: u64,
    fields: SdkFields<'_>,
) -> Result<Value> {
    // Error responses use the SDK error schema regardless of the operation.
    let fields = if reply.status().is_success() {
        fields
    } else {
        SdkFields::ErrorEnvelope
    };
    match sdk_payload_with_fields(reply, limit, fields)? {
        // Only a decoded object can establish that a replacement is safe.
        // Leave JSON null to the service's existing missing-object checks.
        SdkPayload::Data(v) if v.is_object() || v.is_null() => Ok(v),
        _ if matches!(fields, SdkFields::Rows { .. } | SdkFields::Inspection(_)) => {
            Err(fields.decode_error())
        }
        SdkPayload::Data(v) => Ok(v),
        SdkPayload::Blob(..) if matches!(fields, SdkFields::JsonSource) => Ok(json!("{}")),
        SdkPayload::Blob(..) => Ok(json!({})),
    }
}

enum SdkPayload {
    Data(Value),
    Blob(usize, String),
}

fn sdk_payload(reply: ureq::http::Response<ureq::Body>, limit: u64) -> Result<SdkPayload> {
    sdk_payload_with_fields(reply, limit, SdkFields::All)
}

fn sdk_payload_with_fields(
    mut reply: ureq::http::Response<ureq::Body>,
    limit: u64,
    fields: SdkFields<'_>,
) -> Result<SdkPayload> {
    let source = matches!(fields, SdkFields::JsonSource);
    let string = |s: String| {
        SdkPayload::Data(Value::String(if source {
            serde_json::to_string(&s).unwrap()
        } else {
            s
        }))
    };
    if reply.status() == 204 {
        return Ok(string(String::new()));
    }
    let content_type = services::response_header(reply.headers(), "content-type")
        .map(|s| s.to_ascii_lowercase());
    let is_json = content_type
        .as_ref()
        .is_some_and(|ty| ty.contains("application/json"));
    let body = reply.body_mut();
    let bytes = match fields {
        SdkFields::Chat(selected)
        | SdkFields::Tasks(selected)
        | SdkFields::Drive(selected)
        | SdkFields::Editor(selected)
            if is_json =>
        {
            services::response::read_fields(body, limit, "Google", selected)
        }
        SdkFields::Object(keys) if is_json => {
            services::response::read_object(body, limit, "Google", keys)
        }
        _ => services::response_bytes(body, limit, "Google"),
    }
    .map_err(|Error(code, message)| {
        // Only recognized transport failures carry a retryable SDK diagnostic.
        if code == "UNKNOWN_ERROR" {
            Error("NETWORK_ERROR", message)
        } else {
            Error("API_ERROR", "Invalid JSON response".into())
        }
    })?;
    // Other media types become a Blob in Gaxios, with no API fields.
    if let Some(ty) = content_type
        && !is_json
        && !ty.starts_with("text/")
    {
        return Ok(SdkPayload::Blob(bytes.len(), ty));
    }
    let text = api_text(&bytes);
    if is_json {
        if source {
            // Validate without constructing a recursive tree. Gaxios returns
            // malformed JSON as a string, just like a text/plain response.
            return Ok(
                if serde_json::from_str::<&serde_json::value::RawValue>(&text).is_ok() {
                    SdkPayload::Data(Value::String(text.into_owned()))
                } else {
                    string(text.into_owned())
                },
            );
        }
        // Skip unused card widgets, task links and Drive metadata before building a tree.
        if let SdkFields::Chat(selected) | SdkFields::Tasks(selected) | SdkFields::Drive(selected) =
            fields
            && let Ok(value) = read_fields(&text, selected)
        {
            return Ok(SdkPayload::Data(value));
        }
        if let Ok(value) = parse_bounded(text.as_bytes()) {
            return Ok(SdkPayload::Data(value));
        }
        // A valid object can exceed the decoder's depth or number range in
        // unrelated metadata. Never plan an edit as if its fields were absent.
        if let Some(data) = fields.recover(&text)? {
            return Ok(SdkPayload::Data(data));
        }
    }
    Ok(string(text.into_owned()))
}

#[test]
fn sdk_content_type_and_transfer_limits() {
    let decode = |ty: &str, data: &'static str, limit| {
        let reply = ureq::http::Response::builder()
            .header("Content-Type", ty)
            .body(ureq::Body::builder().data(data))
            .unwrap();
        read_sdk_data(reply, limit)
    };
    let data = r#"{"id":"abc"}"#;
    assert_eq!(
        decode("Application/JSON; charset=UTF-8", data, 32).unwrap()["id"],
        "abc"
    );
    assert_eq!(decode("text/plain", data, 32).unwrap(), data);
    assert_eq!(decode("application/json", "{", 32).unwrap(), "{");
    assert!(decode("application/json", data, 3).is_err());
    assert!(decode("text/plain", data, 3).is_err());
}

#[test]
fn oversized_receipts_require_a_complete_successful_json_object() {
    let receipt = |status: u16, ty: &str, data: &'static str| {
        let reply = ureq::http::Response::builder()
            .status(status)
            .header("Content-Type", ty)
            .body(ureq::Body::builder().data(data))
            .unwrap();
        read_sdk_fields(reply, 20, SdkFields::Object(&["id"]))
    };
    let data = r#"{"id":"abc","extra":"unneeded metadata"}"#;
    let json = "application/json";
    assert_eq!(receipt(200, json, data).unwrap(), json!({"id":"abc"}));
    assert!(receipt(400, json, data).is_err());
    assert!(receipt(200, "text/plain", data).is_err());
    assert!(receipt(200, json, r#"{"id":"abc","extra":"unneeded metadata"}{}"#).is_err());
    assert!(receipt(200, json, r#"{"id":"abc","extra":[0,]}"#).is_err());
    assert!(receipt(200, json, r#"{"id":"exceeds the retained limit"}"#).is_err());
}

fn read_fields(raw: &str, fields: services::fields::Fields) -> serde_json::Result<Value> {
    services::fields::Shape::Object(fields).read(raw.trim_start_matches([' ', '\n', '\r', '\t']))
}

fn read_api_json(
    body: &mut ureq::Body,
    limit: u64,
    token: &str,
    fields: services::fields::Fields,
) -> Result<Value> {
    let bytes = services::response_bytes(body, limit, "Google")?;
    let raw = api_text(&bytes);
    read_fields(&raw, fields)
        .or_else(|_| parse_bounded(raw.as_bytes()))
        .map_err(|e| {
            Error(
                "UNKNOWN_ERROR",
                crate::oauth::redact(services::json_parse_error(&raw, &e), [token]),
            )
        })
}
fn safe_message(message: &str, token: &str) -> bool {
    crate::oauth::redact(message.to_owned(), [token]) == message
}

fn redact_refresh(detail: String, credentials: &Value) -> String {
    let values = ["refreshToken", "refresh_token"]
        .map(|key| js_truthy(&credentials[key]).then(|| js_field_ref(credentials, key)));
    crate::oauth::redact(detail, values.iter().flatten().map(|value| value.as_ref()))
}

#[test]
fn google_errors_hide_refresh_values_as_sent() {
    let credentials = json!({"refreshToken":67890,"refresh_token":["old","token"]});
    assert_eq!(
        redact_refresh("Rejected 67890 and old%2Ctoken".into(), &credentials),
        "Rejected [redacted] and [redacted]"
    );
}

#[test]
fn transfer_errors_hide_reflected_credentials() {
    for data in [
        "Access denied for a+b/c",
        "Access denied for a%2Bb%2Fc",
        r#"{"error":{"errors":[{"message":"a%2Bb%2Fc"}]}}"#,
        r#"{"error":"a+b/c"}"#,
        r#"{"error":{"details":1e400,"message":"denied a\u002bb/c"}}"#,
        r#"{"error":{"errors":[{"meta":1e400,"message":"a%2Bb%2Fc"}]}}"#,
        r#"{"error":{"message":"denied a\u002bb\/c"}}"#,
    ] {
        let reply = ureq::http::Response::builder()
            .status(400)
            .header("Content-Type", "application/json")
            .body(ureq::Body::builder().data(data))
            .unwrap();
        assert!(read_api_error(reply, "a+b/c").is_null());
    }
}

// A proxy or upload endpoint can return a plain-text error instead of
// the Google JSON envelope. Check for the token after JSON decoding.
fn read_api_error(reply: ureq::http::Response<ureq::Body>, token: &str) -> Value {
    let status = reply.status().as_u16();
    let Ok(value) = read_sdk_data(reply, 1024 * 1024) else {
        return Value::Null;
    };
    api_error_data(status, value, token)
}

fn api_error_data(status: u16, mut value: Value, token: &str) -> Value {
    // Only a structured error may override the HTTP status used for
    // retries. Preserve nested reasons for Docs write-access checks.
    let mut error = value.get_mut("error").map(Value::take).unwrap_or_default();
    let message = value
        .as_str()
        .or_else(|| error.as_str().filter(|s| !s.is_empty()))
        .or_else(|| error["message"].as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let details = items(&error, "errors")
                .iter()
                .filter_map(|detail| detail["message"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if details.is_empty() {
                format!("Request failed with status code {status}")
            } else {
                details
            }
        });
    if !safe_message(&message, token) {
        return Value::Null;
    }
    if !error.is_object() {
        error = json!({});
    }
    error["message"] = message.into();
    json!({"error":error})
}

fn oauth_endpoint(url: &str) -> String {
    #[cfg(test)]
    if let Ok(base) = std::env::var("GOOGLE_FIXTURE") {
        return format!("{base}{}", url::Url::parse(url).unwrap().path());
    }
    url.to_string()
}

fn account_email(token: &str) -> Result<Value> {
    let lookup = || -> Result<Value> {
        let mut res = services::request_following_redirects(
            "GET",
            &oauth_endpoint("https://www.googleapis.com/oauth2/v2/userinfo"),
            Some(token),
            &Value::Null,
            "*/*",
            Duration::from_secs(60),
            services::FETCH_REDIRECT_LIMIT,
        )?;
        if !res.status().is_success() {
            return Err(config(format!(
                "Failed to fetch user info: {}",
                res.status().as_u16()
            )));
        }
        // Userinfo may include large, unrelated account metadata. Retain
        // only the email on overflow, still requiring a complete response.
        let bytes = services::response::read_object(
            res.body_mut(),
            1024 * 1024,
            "Google userinfo",
            &["email"],
        )
        .map_err(|_| config("Invalid userinfo response"))?;
        let raw = services::fetch_text(&bytes);
        let info: Value = if raw.is_empty() {
            Value::Null
        } else {
            crate::oauth::parse_grant(&raw, &["email"]).map_err(|err| {
                // Parsing diagnostics can quote just a prefix of an echoed token.
                if !safe_message(&raw, token) {
                    return config("Invalid userinfo response");
                }
                config(services::json_parse_error(&raw, &err))
            })?
        };
        if info.is_null() {
            return Err(js_missing_object(Some(&info), "data.email"));
        }
        info.get("email")
            .filter(|value| js_truthy(value))
            .cloned()
            .ok_or_else(|| config("No email returned from userinfo endpoint"))
    };
    lookup().map_err(|e| {
        Error(
            "AUTH_FAILED",
            format!(
                "Could not read the Google account's email: {}\nSuggestion: Try again",
                e.1
            ),
        )
    })
}
fn exchange(fields: &[(&str, &str)]) -> Result<Value> {
    let (id, secret) = crate::oauth::desktop::GOOGLE.registration()?;
    let mut params = vec![
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ];
    params.extend_from_slice(fields);
    let offline = || Error("NETWORK_ERROR", "Cannot reach Google OAuth".into());
    let mut res = services::follow_redirects(
        "POST",
        &oauth_endpoint("https://oauth2.googleapis.com/token"),
        Duration::from_secs(30),
        services::FETCH_REDIRECT_LIMIT,
        |method, url, authorized, remaining| {
            let agent = services::http_agent(remaining);
            match method {
                "POST" if authorized => agent.post(url).send_form(params.iter().copied()),
                "GET" => agent.get(url).call(),
                _ => return Err(offline()),
            }
            .map_err(|_| offline())
        },
    )?;
    let data = crate::oauth::token_json(
        &mut res,
        1024 * 1024,
        &[
            "access_token",
            "refresh_token",
            "scope",
            "token_type",
            "expires_in",
            "expiry_date",
            "error",
        ],
    );
    if !res.status().is_success() {
        // A failed authorization-code exchange bubbles up as an SDK error.
        // Refresh errors go through the shared credential lifecycle instead.
        let mut reason = data
            .and_then(|body| {
                body["error"]
                    .as_str()
                    .or_else(|| body["error"]["message"].as_str())
                    .filter(|s| {
                        !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
                    })
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                format!("Request failed with status code {}", res.status().as_u16())
            });
        // The provider may reflect submitted fields in its error message.
        let kind = if fields.iter().any(|(name, _)| *name == "refresh_token") {
            "API_ERROR"
        } else {
            "UNKNOWN_ERROR"
        };
        reason = crate::oauth::redact(reason, crate::oauth::private_fields(&params));
        return Err(Error(kind, reason));
    }
    let tokens = data.ok_or_else(|| config("Invalid token response"))?;
    // The SDK requires a non-null access value and retains its JSON type.
    // Only the HTTP header or form field needs a string.
    require_field(&tokens["access_token"], "access token")?;
    Ok(tokens)
}
// A refresh reuses the established Google grant. A sign-in starts
// with an empty credential object, even when renewing an existing profile.
fn merge_tokens(mut c: Value, tokens: &Value, camel: bool) -> Value {
    let (access, refresh, kind, expiry) = if camel {
        ("accessToken", "refreshToken", "tokenType", "expiryDate")
    } else {
        ("access_token", "refresh_token", "token_type", "expiry_date")
    };
    c[access] = tokens["access_token"].clone();
    if !js_truthy(&c[refresh]) && js_truthy(&tokens["refresh_token"]) {
        c[refresh] = tokens["refresh_token"].clone();
    }
    if js_truthy(&tokens["scope"]) {
        c["scope"] = tokens["scope"].clone();
    }
    c[kind] = tokens
        .get("token_type")
        .filter(|v| js_truthy(v))
        .cloned()
        .unwrap_or_else(|| "Bearer".into());
    // The SDK applies JavaScript truthiness before converting seconds to
    // milliseconds. A string "0" means immediate expiry, numeric 0 does not.
    let seconds = &tokens["expires_in"];
    let expires = if js_truthy(seconds) {
        Some(crate::lifecycle::token_expiry(tokens))
    } else {
        tokens.get("expiry_date").cloned()
    };
    if let Some(value) = expires.filter(js_truthy) {
        c[expiry] = value;
    } else if let Some(map) = c.as_object_mut() {
        map.remove(expiry);
    }
    c
}

fn renewed(existing: &Value, next: Value) -> Value {
    // The provider may omit refresh_token, scope or expiry on a new login.
    // Preserve custom profile fields without carrying over the prior grant.
    let mut metadata = existing.clone();
    if let Some(fields) = metadata.as_object_mut() {
        for key in [
            "access_token",
            "accessToken",
            "refresh_token",
            "refreshToken",
            "token_type",
            "tokenType",
            "expiry_date",
            "expiryDate",
            "scope",
        ] {
            fields.remove(key);
        }
    }
    crate::profiles::merge_renewal(&metadata, next)
}

pub fn refresh_snake(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh(c, policy, false)
}
pub fn refresh_camel(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh(c, policy, true)
}
fn refresh(c: &Value, policy: crate::lifecycle::Refresh, camel: bool) -> Result<Option<Value>> {
    let expires = c.get(if camel { "expiryDate" } else { "expiry_date" });
    if !policy.due(expires, false) {
        return Ok(None);
    }
    let token = &c[if camel {
        "refreshToken"
    } else {
        "refresh_token"
    }];
    if !js_truthy(token) {
        return Ok(None);
    }
    let updated = exchange(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &js_label(token)),
    ])?;
    Ok(Some(merge_tokens(c.clone(), &updated, camel)))
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let svc = a.arg(0)?;
    if svc == "gchat" && c["type"] == "webhook" {
        eprintln!("\nRenewing gchat / {id}: a webhook is replaced by a new URL.");
        return crate::profiles::renew_via_setup(a, id, &[("chat-method", "webhook")]);
    }
    let opts: &[(&str, &str)] = match svc {
        "gchat" => &[("chat-method", "oauth")],
        "gdrive" if c["accessLevel"] == "full" => &[("full", "true")],
        "gdrive" => &[("readonly", "true")],
        _ => &[],
    };
    eprintln!("\nRe-authenticating {svc} / {id}...");
    let mut next = crate::profiles::renew_via_setup(a, id, opts)?;
    if svc == "gdrive" {
        // Only "full" grants write scopes. Preserve legacy access labels
        // independently of the scope chosen for the authorization request.
        if js_truthy(&c["accessLevel"]) {
            next["accessLevel"] = c["accessLevel"].clone();
        }
        eprintln!(
            "  Done ({}, {})",
            js_field(&next, "email"),
            interpolate_field(&next, "accessLevel")?
        );
    } else {
        eprintln!("  Done ({})", js_field(&next, "email"));
    }
    Ok(renewed(c, next))
}
fn drive_full_access(a: &Args, ask: impl FnOnce() -> Result<String>) -> Result<bool> {
    if a.has("readonly") || a.has("read-only") {
        if a.has("full") {
            let flag = if a.has("readonly") {
                "--readonly"
            } else {
                "--read-only"
            };
            return Err(invalid(format!(
                "Choose one of {flag} and --full\nSuggestion: Pass only one of them"
            )));
        }
        return Ok(false);
    }
    if a.has("full") {
        return Ok(true);
    }
    match ask()?.trim() {
        "" | "1" | "readonly" => Ok(false),
        "2" | "full" => Ok(true),
        _ => Err(invalid("Choose readonly or full")),
    }
}

// The SDK uses the initial choice without consuming stdin outside a
// terminal. The next line may already contain the OAuth redirect.
fn setup_choice(label: &str, choices: [(&str, &str); 2]) -> Result<String> {
    setup::ask(&json!({
        "label":label,"kind":"choice","default":choices[0].0,
        "choices":choices.map(|(value,label)|json!({"value":value,"label":label}))
    }))
}

fn probe_access(id: &str, credentials: &Value, base: &str, path: &str) -> Result<Value> {
    Client::from_credentials(id, credentials, base).request("GET", path, Value::Null)
}

fn check_chat_access(credentials: &Value) -> Result<()> {
    let base = oauth_endpoint("https://chat.googleapis.com");
    probe_access(
        "gchat",
        credentials,
        base.trim_end_matches('/'),
        "/v1/spaces?pageSize=1",
    )
    .map(|_| ())
}

pub fn setup(a: &Args) -> Result<crate::profiles::SetupResult> {
    let svc = if a.path[0] == "profile" {
        a.arg(0)?
    } else {
        &a.path[0]
    };
    let initial = !a.has("renewal");
    if svc == "gchat" {
        if initial {
            eprintln!("\nGoogle Chat Setup\n");
        }
        let method = match a.get("chat-method") {
            Some(method) => method.to_owned(),
            None => setup_choice(
                "Profile type",
                [
                    (
                        "oauth",
                        "Google account: full API access (Google Workspace)",
                    ),
                    ("webhook", "Webhook: send messages to one space"),
                ],
            )?,
        };
        match method.as_str() {
            "webhook" => {
                if initial {
                    eprintln!("Webhook Setup\n");
                }
                let url = crate::webhook::Webhook::Chat
                    .ask(&mut crate::cli::setup::Questions::default())?;
                return Ok(crate::profiles::SetupResult::new(
                    "webhook",
                    json!({"type":"webhook","webhookUrl":url}),
                    Some("Webhook profile\nTest with: agentio gchat send \"Hello from agentio\""),
                ));
            }
            "oauth" | "" => {
                if initial {
                    eprintln!("OAuth Setup\n");
                    eprintln!("Starting OAuth flow for Google Chat profile...\n");
                }
            }
            _ => return Err(invalid("Expected oauth or webhook")),
        }
    }
    if initial && svc != "gchat" && svc != "gdrive" {
        eprintln!("Signing in to Google for {svc}...\n");
    }
    let scopes = match svc {
        "gtasks" => "tasks",
        "gmail" => "gmail.readonly gmail.send gmail.compose gmail.modify gmail.settings.basic",
        "gcal" => "calendar",
        "gdrive" => {
            let mut shown = false;
            let full = drive_full_access(a, || {
                eprintln!("Google Drive Setup\n");
                shown = true;
                setup_choice(
                    "Access",
                    [
                        ("readonly", "Read-only: list, search and download files"),
                        ("full", "Full: also upload, create folders and change files"),
                    ],
                )
            })?;
            if initial {
                if !shown {
                    eprintln!("Google Drive Setup\n");
                }
                let access = if full { "full" } else { "readonly" };
                eprintln!("\nStarting OAuth flow ({access} access)...\n");
            }
            if full { "drive" } else { "drive.readonly" }
        }
        "gdocs" => "documents drive",
        "gsheets" => "spreadsheets drive.file drive.readonly",
        "gslides" => "presentations drive.file drive.readonly",
        "gscript" => "script.projects drive",
        "gchat" => {
            "chat.messages.create chat.messages.readonly chat.spaces.readonly chat.memberships.readonly directory.readonly drive.readonly"
        }
        _ => return Err(invalid("Unknown Google service")),
    };
    let full_drive = scopes == "drive";
    let (client_id, _) = crate::oauth::desktop::GOOGLE.registration()?;
    let scopes = scopes
        .split_whitespace()
        .chain(["userinfo.email"])
        .map(|s| format!("https://www.googleapis.com/auth/{s}"))
        .collect::<Vec<_>>()
        .join(" ");
    let (code, redirect) = crate::oauth::authorize(
        "Google",
        a.has("no-browser"),
        0,
        "https://accounts.google.com/o/oauth2/v2/auth",
        vec![
            ("response_type", "code".into()),
            ("client_id", client_id),
            ("access_type", "offline".into()),
            ("prompt", "consent".into()),
            ("scope", scopes),
        ],
    )?;
    let tokens = exchange(&[
        ("grant_type", "authorization_code"),
        ("redirect_uri", &redirect),
        ("code", &code),
    ])?;
    // The SDK starts the lifetime at token exchange, before userinfo I/O.
    let mut credentials = merge_tokens(
        json!({}),
        &tokens,
        !matches!(svc, "gmail" | "gtasks" | "gcal"),
    );
    credentials["email"] = account_email(&js_field_ref(&tokens, "access_token"))?;
    if svc == "gchat" {
        credentials["type"] = "oauth".into();
        if !a.has("chat-method") {
            check_chat_access(&credentials)
                .map_err(|e| Error("AUTH_FAILED", format!(
                    "Failed to validate Google Chat access: {}\nSuggestion: Google Chat API requires a Google Workspace account. Personal Gmail accounts cannot use the Chat API.",
                    redact_refresh(e.1, &credentials)
                )))?;
        }
    }
    if svc == "gdrive" {
        credentials["accessLevel"] = if full_drive { "full" } else { "readonly" }.into();
    }
    let email = interpolate_field(&credentials, "email")?;
    let summary = match svc {
        "gchat" => {
            format!("OAuth profile ({email})\nTest with: agentio gchat send \"Hello from agentio\"")
        }
        "gdrive" => format!(
            "Email: {email}\nAPI Access: {}\nTest with: agentio gdrive list",
            if credentials["accessLevel"] == "full" {
                "Full (read & write)"
            } else {
                "Read-only"
            }
        ),
        _ => format!(
            "Email: {email}\nTest with: agentio {svc} {}",
            if matches!(svc, "gmail" | "gcal" | "gtasks") {
                "--help"
            } else {
                "list"
            }
        ),
    };
    Ok(crate::profiles::SetupResult::from_suggestion(
        credentials.get("email").cloned(),
        credentials,
        Some(&summary),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_preserves_long_lived_fields() {
        let old = json!({"accessToken":"old","refreshToken":"keep","scope":"scope","custom":1});
        let v = merge_tokens(old, &json!({"access_token":"new","expires_in":3600}), true);
        assert_eq!(v["accessToken"], "new");
        assert_eq!(v["refreshToken"], "keep");
        assert_eq!(v["custom"], 1);
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use std::thread;
    use tiny_http::{Response, Server};
    fn exercise(argv: &[&str], steps: Vec<(&'static str, &'static str, Value, Value)>) {
        let s = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", s.server_addr());
        let worker = thread::spawn(move || {
            for (method, path, expected, reply) in steps {
                let mut req = s
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap()
                    .expect("expected an API call");
                assert_eq!(req.method().as_str(), method);
                assert_eq!(req.url(), path);
                assert!(req.headers().iter().any(
                    |h| h.field.equiv("Authorization") && h.value.as_str() == "Bearer fixture"
                ));
                let mut body = String::new();
                req.as_reader().read_to_string(&mut body).unwrap();
                if !expected.is_null() {
                    let actual: Value = serde_json::from_str(&body).unwrap();
                    if expected == "mime" {
                        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
                        let mime = String::from_utf8(
                            URL_SAFE_NO_PAD
                                .decode(actual["raw"].as_str().unwrap())
                                .unwrap(),
                        )
                        .unwrap();
                        assert!(mime.contains("Subject: Hello\r\n"));
                        assert!(mime.ends_with("\r\n\r\nBody"));
                    } else {
                        assert_eq!(actual, expected);
                    }
                }
                req.respond(
                    Response::from_string(reply.to_string()).with_header(
                        tiny_http::Header::from_bytes(
                            "Content-Type",
                            "application/json; charset=utf-8",
                        )
                        .unwrap(),
                    ),
                )
                .unwrap();
            }
        });
        let a = Args::parse(&crate::catalog::load(), argv).unwrap();
        let credentials = json!({(access_field(argv[0])):"fixture","accessLevel":"full"});
        let ctx = Context {
            remote: false,
            args: &a,
            service: argv[0],
            credentials: &credentials,
            profile: "local",
            read_only: false,
        };
        let client = Client::new(&ctx, &base);
        if argv[0] == "gchat" {
            chat::execute(&ctx, &client, &client, &client).unwrap()
        } else if argv[0] == "gcal" {
            calendar::execute(&ctx, &client).unwrap();
        } else if matches!(
            argv[0],
            "gdrive" | "gdocs" | "gsheets" | "gslides" | "gscript"
        ) {
            files::execute(&ctx, &client, &client).unwrap();
        } else if argv[0] == "gmail" {
            gmail::execute(&ctx, &client).unwrap();
        } else {
            tasks::execute(&ctx, &client).unwrap();
        }
        worker.join().unwrap();
    }
    #[test]
    fn chat_reply_and_list() {
        exercise(
            &[
                "gchat",
                "send",
                "test",
                "--space",
                "spaces/abc",
                "--thread",
                "def",
            ],
            vec![
                (
                    "GET",
                    "/spaces/abc",
                    Value::Null,
                    json!({"name":"spaces/abc"}),
                ),
                (
                    "POST",
                    "/spaces/abc/messages?messageReplyOption=REPLY_MESSAGE_OR_FAIL",
                    json!({"text":"test","thread":{"name":"spaces/abc/threads/def"}}),
                    json!({"name":"spaces/abc/messages/done"}),
                ),
            ],
        );
        exercise(
            &["gchat", "spaces", "--filter", "demo"],
            vec![(
                "GET",
                "/spaces?pageSize=100",
                Value::Null,
                json!({"spaces":[{"displayName":"demo","name":"spaces/abc"}]}),
            )],
        );
    }
    #[test]
    fn drive_access_selection() {
        let catalog = crate::catalog::load();
        for (answer, full) in [("", false), ("readonly", false), ("full", true)] {
            assert_eq!(
                drive_full_access(&Args::default(), || Ok(answer.into())).unwrap(),
                full
            );
        }
        for flag in ["--full", "--readonly", "--read-only"] {
            let mut args = vec!["gdrive", "profile", "add", flag];
            let parsed = Args::parse(&catalog, &args).unwrap();
            assert_eq!(
                drive_full_access(&parsed, || panic!()).unwrap(),
                flag == "--full"
            );
            if flag != "--full" {
                args.push("--full");
                let parsed = Args::parse(&catalog, &args).unwrap();
                assert!(
                    drive_full_access(&parsed, || panic!())
                        .unwrap_err()
                        .1
                        .contains(flag)
                );
            }
        }
    }
    #[test]
    fn drive_single_file_writes() {
        exercise(
            &["gdrive", "move", "file", "new"],
            vec![
                (
                    "GET",
                    "/files/file?fields=parents&supportsAllDrives=true",
                    Value::Null,
                    json!({"name":"doc","parents":["old"]}),
                ),
                (
                    "PATCH",
                    "/files/file?addParents=new&fields=id%2Cname%2CmimeType%2Csize%2CcreatedTime%2CmodifiedTime%2Cowners%2Cparents%2CwebViewLink%2CwebContentLink%2Cstarred%2Ctrashed%2Cshared%2Cdescription&supportsAllDrives=true&removeParents=old",
                    Value::Null,
                    json!({"id":"file","name":"doc","parents":["new"]}),
                ),
            ],
        );
        exercise(
            &["gdrive", "share", "file", "--anyone"],
            vec![(
                "POST",
                "/files/file/permissions?supportsAllDrives=true&sendNotificationEmail=false&fields=id%2Ctype%2Crole%2CemailAddress%2Cdomain",
                json!({"type":"anyone","role":"reader","allowFileDiscovery":false}),
                json!({"id":"permission","type":"anyone","role":"reader"}),
            )],
        );
        exercise(
            &[
                "gdrive",
                "rename",
                "https://drive.google.com/file/d/test/view",
                "new name",
            ],
            vec![(
                "PATCH",
                "/files/test?fields=id,name,mimeType,size,createdTime,modifiedTime,owners,parents,webViewLink,webContentLink,starred,trashed,shared,description&supportsAllDrives=true",
                json!({"name":"new name"}),
                json!({"id":"test","name":"new name"}),
            )],
        );
    }
    #[test]
    fn calendar_and_workspace_requests() {
        exercise(
            &["gcal", "calendars", "--limit", "3"],
            vec![(
                "GET",
                "/users/me/calendarList?maxResults=3",
                Value::Null,
                json!({"items":[]}),
            )],
        );
        exercise(
            &[
                "gsheets",
                "append",
                "https://docs.google.com/spreadsheets/d/demo/edit",
                "Sheet 1!A1",
                "hello|world,1|2",
            ],
            vec![(
                "POST",
                "/demo/values/Sheet%201%21A1:append?valueInputOption=USER_ENTERED",
                json!({"values":[["hello","world"],["1","2"]]}),
                json!({"updates":{"updatedCells":4,"updatedRows":2,"updatedColumns":2,"updatedRange":"A1:B2"}}),
            )],
        );
        exercise(
            &["gsheets", "resize", "sample", "'Tab 2'!Z:AA", "--auto"],
            vec![
                (
                    "GET",
                    "/sample",
                    Value::Null,
                    json!({"sheets":[{"properties":{"title":"First","sheetId":0}},{"properties":{"title":"Tab 2","sheetId":42}}]}),
                ),
                (
                    "POST",
                    "/sample:batchUpdate",
                    json!({"requests":[{"autoResizeDimensions":{"dimensions":{"sheetId":42,"dimension":"COLUMNS","startIndex":25,"endIndex":27}}}]}),
                    json!({}),
                ),
            ],
        );
        exercise(
            &["gdocs", "structure", "doc", "--tab", "second"],
            vec![(
                "GET",
                "/doc?includeTabsContent=true",
                Value::Null,
                json!({"tabs":[{"childTabs":[{"tabProperties":{"tabId":"second"},"documentTab":{}}]}]}),
            )],
        );
        exercise(
            &[
                "gslides",
                "batch",
                "slide",
                "--requests-json",
                r#"[{"createSlide":{}}]"#,
            ],
            vec![(
                "POST",
                "/slide:batchUpdate",
                json!({"requests":[{"createSlide":{}}]}),
                json!({"replies":[{}]}),
            )],
        );
        let old = json!({"name":"appsscript","type":"JSON","source":"{}"});
        exercise(
            &[
                "gscript",
                "put",
                "proj",
                "Code.gs",
                "--source",
                "function main(){}",
            ],
            vec![
                ("GET", "/proj/content", Value::Null, json!({"files":[old]})),
                (
                    "PUT",
                    "/proj/content",
                    json!({"files":[old,{"name":"Code","type":"SERVER_JS","source":"function main(){}"}]}),
                    json!({"files":[old]}),
                ),
            ],
        );
    }
    #[test]
    fn task_paths_and_patches() {
        exercise(
            &[
                "gtasks", "update", "list/a", "id", "--due", "", "--notes", "note",
            ],
            vec![(
                "PATCH",
                "/lists/list%2Fa/tasks/id",
                json!({"due":null,"notes":"note"}),
                json!({"id":"id"}),
            )],
        );
        exercise(
            &[
                "gtasks",
                "add",
                "one",
                "--title",
                "test",
                "--notes",
                "hi",
                "--due",
                "2026-01-02",
                "--parent",
                "parent",
            ],
            vec![(
                "POST",
                "/lists/one/tasks?parent=parent",
                json!({"title":"test","notes":"hi","due":"2026-01-02T00:00:00.000Z"}),
                json!({"id":"new"}),
            )],
        );
        exercise(
            &["gtasks", "lists", "list"],
            vec![(
                "GET",
                "/users/@me/lists?maxResults=100",
                Value::Null,
                json!({"items":[]}),
            )],
        );
    }
    #[test]
    fn mail_read_modify_and_compose() {
        exercise(
            &["gmail", "get", "id", "--body-only"],
            vec![(
                "GET",
                "/messages/id?format=full",
                Value::Null,
                json!({"id":"id","threadId":"thread","payload":{"parts":[{"mimeType":"text/plain","body":{"data":"SGk"}}]}}),
            )],
        );
        exercise(
            &["gmail", "label", "id", "--apply", "urgent"],
            vec![
                (
                    "GET",
                    "/labels",
                    Value::Null,
                    json!({"labels":[{"name":"Urgent","id":"L1"}]}),
                ),
                (
                    "POST",
                    "/messages/id/modify",
                    json!({"addLabelIds":["L1"]}),
                    json!({}),
                ),
            ],
        );
        exercise(
            &[
                "gmail",
                "send",
                "--to",
                "nobody@example.invalid",
                "--subject",
                "Hello",
                "--body",
                "Body",
            ],
            vec![
                (
                    "GET",
                    "/profile",
                    Value::Null,
                    json!({"emailAddress":"fixture@example.invalid"}),
                ),
                (
                    "POST",
                    "/messages/send",
                    json!("mime"),
                    json!({"id":"id","threadId":"thread"}),
                ),
            ],
        );
    }
    #[test]
    fn read_only_and_remote_redaction() {
        let cat = crate::catalog::load();
        for argv in [
            vec!["gmail", "mark", "m", "--read"],
            vec!["gtasks", "done", "list", "id"],
        ] {
            let a = Args::parse(&cat, &argv).unwrap();
            let raw = json!({"access_token":"fixture","refresh_token":"never-export","refreshToken":"private"});
            let plugin = crate::plugins::lookup(argv[0]).unwrap();
            let public = plugin.public_credentials(&raw);
            assert_eq!(public, json!({"access_token":"fixture"}));
            let ctx = Context {
                remote: false,
                args: &a,
                service: argv[0],
                credentials: &public,
                profile: "test",
                read_only: true,
            };
            let result = if argv[0] == "gmail" {
                gmail::run(&ctx)
            } else {
                tasks::run(&ctx)
            };
            assert!(matches!(result, Err(Error("PERMISSION_DENIED", _))));
        }
    }
}

pub fn validate(id: &str, c: &Value) -> Result<Option<Value>> {
    let host = match id {
        "gmail" => "https://gmail.googleapis.com",
        "gtasks" => "https://tasks.googleapis.com",
        "gchat" => "https://chat.googleapis.com",
        _ => "https://www.googleapis.com",
    };
    #[cfg(test)]
    let endpoint = oauth_endpoint(host);
    #[cfg(test)]
    let host = endpoint.trim_end_matches('/');
    validate_at(id, c, host)
}

fn validate_at(id: &str, c: &Value, base: &str) -> Result<Option<Value>> {
    if id == "gchat" && c["type"] == "webhook" {
        return Ok(Some("webhook".into()));
    }
    let path = match id {
        "gmail" => "/gmail/v1/users/me/profile".into(),
        "gtasks" => "/tasks/v1/users/@me/lists?maxResults=1".into(),
        "gcal" => "/calendar/v3/users/me/calendarList/primary".into(),
        "gchat" => "/v1/spaces?pageSize=1".into(),
        _ => {
            let mime = match id {
                "gdocs" => "document",
                "gsheets" => "spreadsheet",
                "gslides" => "presentation",
                "gscript" => "script",
                _ => "",
            };
            let mut params = vec![("pageSize", "1".into())];
            if !mime.is_empty() {
                params.push((
                    "q",
                    format!("mimeType='application/vnd.google-apps.{mime}'"),
                ))
            }
            query("/drive/v3/files", &params)
        }
    };
    let v = probe_access(id, c, base, &path).map_err(|mut err| {
        // Only status probes have fixed paths and queries. Other requests
        // can include private search terms or resource names.
        if err.1.starts_with("getaddrinfo ") {
            err.1 = format!("request to {base}{path} failed, reason: {}", err.1);
        }
        // A revoked grant needs a new login. Retrying it as a transient
        // validation failure would trigger another OAuth exchange.
        if err.1.contains("invalid_grant") || err.1.contains("Token has been expired or revoked") {
            err.1 = "refresh token expired, re-authenticate".into();
        }
        err.1 = redact_refresh(err.1, c);
        err
    })?;
    let label = |value: &Value, fallback: &str| {
        if js_truthy(value) {
            value.clone()
        } else {
            fallback.into()
        }
    };
    Ok(match id {
        "gtasks" => Some("tasks access ok".into()),
        "gmail" => Some(label(&v["emailAddress"], "me")),
        "gcal" => Some(label(&v["id"], "me")),
        "gchat" => Some(label(&c["email"], "oauth")),
        _ => c.get("email").cloned(),
    })
}

#[cfg(test)]
mod comparison {
    use super::*;
    #[test]
    #[ignore = "Docker Google renewal CLI subprocess"]
    fn renewal_cli() {
        let args: Vec<String> =
            serde_json::from_str(&std::env::var("GOOGLE_ARGS").unwrap()).unwrap();
        println!("BEGIN OUTPUT");
        crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
        std::process::exit(0);
    }

    #[test]
    #[ignore = "Docker Google token subprocess"]
    fn token_fixture() {
        let Ok(input) = std::env::var("GOOGLE_STATUS") else {
            return;
        };
        let (id, credentials, mode): (String, Value, String) =
            serde_json::from_str(&input).unwrap();
        let result = if mode == "signin" {
            let args = Args::parse(
                &crate::catalog::load(),
                &["profile", "reauth", &id, "demo", "--no-browser"],
            )
            .unwrap();
            let handler = crate::plugins::lookup(&id).unwrap().reauthenticate.unwrap();
            match handler(&args, "demo", &credentials) {
                Ok(next) => next,
                Err(error) => json!({"code":error.public_code(),"detail":error.1}),
            }
        } else {
            let policy = match mode.as_str() {
                "hub" => crate::lifecycle::Refresh::Hub,
                "forced" => crate::lifecycle::Refresh::Forced,
                _ => crate::lifecycle::Refresh::Local,
            };
            match crate::lifecycle::exchange(
                &id,
                "demo",
                &credentials,
                &Value::Null,
                &Value::Null,
                policy,
            ) {
                Ok(next) => next.unwrap_or_default(),
                Err(error) => json!({"code":error.public_code(),"detail":error.1}),
            }
        };
        println!("RESULT {result}");
    }
    #[test]
    #[ignore = "Docker Google validation subprocess"]
    fn validation_fixture() {
        let Ok(input) = std::env::var("GOOGLE_STATUS") else {
            return;
        };
        let (id, credentials): (String, Value) = serde_json::from_str(&input).unwrap();
        let base = std::env::var("GOOGLE_FIXTURE").unwrap();
        let result = crate::status::validation_info(validate_at(&id, &credentials, &base));
        println!(
            "RESULT {}",
            json!({"retry":crate::status::retry(&result),"result":result})
        );
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_editors() {
        compare("tests/google-editors.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_organizer() {
        compare("tests/google-organizer.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_commands_auth() {
        compare("tests/google-commands-auth.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_dashboard() {
        compare("tests/google-dashboard.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_hub_renewal() {
        let _callback = crate::oauth::CALLBACK_TEST
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        compare("tests/google-hub-renewal.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_validation() {
        let _callback = crate::oauth::CALLBACK_TEST
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Both suites exercise the Google OAuth callback on localhost:3000.
        compare("tests/google-status.ts");
        compare("tests/google-renewal.ts")
    }

    #[test]
    #[ignore = "Docker fixture subprocess for Google command comparisons"]
    fn fixture() {
        let Ok(input) = std::env::var("GOOGLE_CASE") else {
            return;
        };
        let mut args: Vec<String> = serde_json::from_str(&input).unwrap();
        if let Some(alias) = routing::alias(&args[0], &args[1]) {
            args[1] = alias.into();
        }
        let mut args = Args::parse(
            &crate::catalog::load(),
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .unwrap();
        println!("BEGIN OUTPUT");
        if let Err(Error(code, msg)) = crate::plugins::prepare(&mut args) {
            println!("{code}: {msg}\nEND OUTPUT");
            return;
        }
        let ctx = Context {
            remote: false,
            args: &args,
            service: &args.path[0],
            profile: "demo",
            read_only: std::env::var_os("GOOGLE_READ_ONLY").is_some(),
            credentials: &json!({(access_field(&args.path[0])):"synthetic-google-token","accessLevel":std::env::var("GOOGLE_ACCESS").unwrap_or_else(|_|"full".into()),"email":"test@example.org","type":"oauth","scope":std::env::var("GOOGLE_SCOPE").ok()}),
        };
        let base = std::env::var("GOOGLE_FIXTURE").unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        let client = Client::new(&ctx, &base);
        let result = match ctx.service {
            "gchat" if std::env::var_os("GOOGLE_WEBHOOK").is_some() => chat::webhook(&ctx),
            "gchat" => {
                let base = format!(
                    "{}/drive/v3",
                    url::Url::parse(&base)
                        .unwrap()
                        .origin()
                        .ascii_serialization()
                );
                chat::execute(&ctx, &client, &client, &Client::new(&ctx, &base))
            }
            "gdrive" | "gdocs" | "gslides" | "gsheets" | "gscript" => {
                let drive = format!(
                    "{}/drive/v3",
                    url::Url::parse(&base)
                        .unwrap()
                        .origin()
                        .ascii_serialization()
                );
                files::execute(&ctx, &client, &Client::new(&ctx, &drive))
            }
            "gmail" => {
                if args.has("dry-run") {
                    gmail::dry_run(&args)
                } else {
                    gmail::execute(&ctx, &client)
                }
            }
            "gcal" => calendar::execute(&ctx, &client),
            "gtasks" => tasks::execute(&ctx, &client),
            _ => panic!("unsupported Google fixture"),
        };
        if let Err(Error("PARTIAL_FAILURE", _)) = &result {
            std::process::exit(1);
        }
        if let Err(Error("MAIL_PARTIAL_FAILURE", _)) = &result {
            std::process::exit(5);
        }
        if let Err(error) = result {
            println!("{}: {}", error.public_code(), error.1);
        }
        println!("END OUTPUT");
    }
    fn compare(script: &str) {
        let mut command = std::process::Command::new("bun");
        if script == "tests/calendar.ts" {
            command.env(
                "GOOGLE_TEST_ZONES",
                jiff_tzdb::available().collect::<Vec<_>>().join(","),
            );
        }
        let status = command
            .arg(script)
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_calendar() {
        compare("tests/calendar.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_chat_profiles() {
        compare("tests/chat-profiles.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_chat() {
        compare("tests/chat.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_gmail() {
        compare("tests/gmail.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_script() {
        compare("tests/script.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_workspace() {
        compare("tests/workspace.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_drive_profiles() {
        compare("tests/drive-profiles.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_drive() {
        compare("tests/drive.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_uploads() {
        compare("tests/google-uploads.ts")
    }

    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_google_retries() {
        compare("tests/google-retries.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_docs() {
        compare("tests/docs.ts")
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_tasks() {
        compare("tests/tasks.ts")
    }
}
