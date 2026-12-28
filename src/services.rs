pub(crate) mod byte_auth;
pub(crate) mod fields;
pub(crate) mod response;
use crate::cli::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use std::time::Duration;

/// Fetch turns a header value into a ByteString. UTF-8 would turn one
/// accented character into two bytes and change the account or key.
pub(crate) fn fetch_header(value: &str) -> Option<std::borrow::Cow<'_, [u8]>> {
    let value = value.trim_matches([' ', '\t', '\r', '\n']);
    if value.bytes().any(|b| (b < 32 && b != b'\t') || b == 127) {
        return None;
    }
    if value.is_ascii() {
        return Some(value.as_bytes().into());
    }
    value
        .chars()
        .map(u8::try_from)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()
        .map(Into::into)
}

/// A continuation token may be reused while a provider advances its results.
/// Include the request parameters so a smaller page or the first use of a
/// cursor can return the same batch without being mistaken for a loop.
/// Keep only fingerprints so streaming exports can release previous pages.
#[derive(Default)]
pub(crate) struct PageProgress(std::collections::HashSet<u64>);

impl PageProgress {
    pub(crate) fn advances(
        &mut self,
        params: &[(&str, String)],
        next: &str,
        batch: &Value,
    ) -> bool {
        use std::hash::BuildHasher;
        let key = self.0.hasher().hash_one((params, next, batch));
        self.0.insert(key)
    }
}

#[test]
fn pagination_progress_tracks_data_and_requested_size() {
    let mut pages = PageProgress::default();
    let a = serde_json::json!([{"id":"a"}]);
    let b = serde_json::json!([{"id":"b"}]);
    let request = [("pageSize", "10".into()), ("pageToken", "cursor".into())];
    assert!(pages.advances(&request[..1], "cursor", &a));
    assert!(pages.advances(&request, "cursor", &a));
    assert!(pages.advances(&request, "cursor", &b));
    assert!(pages.advances(
        &[("pageSize", "9".into()), ("pageToken", "cursor".into())],
        "cursor",
        &a
    ));
    assert!(pages.advances(&request, "other", &a));
    assert!(!pages.advances(&request, "cursor", &a));
}

/// Fetch exposes response header bytes as a ByteString. In particular, a
/// Latin-1 filename must not discard the entire Content-Disposition field
/// (which can also contain a separate, percent-encoded UTF-8 filename).
pub(crate) fn response_header(headers: &ureq::http::HeaderMap, key: &str) -> Option<String> {
    let mut value = String::new();
    for (index, field) in headers.get_all(key).iter().enumerate() {
        if index != 0 {
            value.push_str(", ");
        }
        value.extend(field.as_bytes().iter().copied().map(char::from));
    }
    headers.contains_key(key).then_some(value)
}

/// Fetch combines repeated fields before each service parses or displays the
/// hint. Taking the first value alone could turn a conflicting hint into 0.
pub(crate) fn retry_after(headers: &ureq::http::HeaderMap) -> Option<String> {
    response_header(headers, "retry-after").filter(|value| value.is_ascii())
}

#[test]
fn retry_after_matches_fetch() {
    let mut headers = ureq::http::HeaderMap::new();
    assert_eq!(retry_after(&headers), None);
    headers.append("retry-after", "0".parse().unwrap());
    assert_eq!(retry_after(&headers).as_deref(), Some("0"));
    headers.append("Retry-After", "2".parse().unwrap());
    assert_eq!(retry_after(&headers).as_deref(), Some("0, 2"));
}

/// Bun's setTimeout accepts a signed 32-bit millisecond delay. It truncates
/// fractional milliseconds and schedules out-of-range values after 1 ms.
pub(crate) fn timer_delay(ms: f64) -> Duration {
    Duration::from_millis(if (1.0..=f64::from(i32::MAX)).contains(&ms) {
        ms as u64
    } else {
        1
    })
}

#[test]
fn timer_delay_matches_bun_limits() {
    let max = f64::from(i32::MAX);
    for ms in [-1., 0., 0.9, max + 1., 1e30, f64::INFINITY, f64::NAN] {
        assert_eq!(timer_delay(ms).as_millis(), 1);
    }
    assert_eq!(timer_delay(84.75).as_millis(), 84);
    assert_eq!(timer_delay(max).as_millis(), i32::MAX as u128);
}

/// Fetch decodes HTTP bodies as UTF-8, dropping exactly one leading BOM.
/// Binary downloads and JSON read directly from files have separate rules.
pub(crate) fn fetch_text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
}

/// Stored profiles can predate setup validation. These clients strip trailing
/// slashes before the first request, including during status checks.
pub(crate) fn profile_base<'a>(credentials: &'a Value, service: &str) -> Result<&'a str> {
    let single = service == "discourse";
    let base = credentials.get("baseUrl");
    match base {
        Some(Value::String(s)) => Ok(if single {
            s.strip_suffix('/').unwrap_or(s)
        } else {
            s.trim_end_matches('/')
        }),
        None | Some(Value::Null) => {
            let value = if base.is_none() { "undefined" } else { "null" };
            Err(Error(
                "UNKNOWN_ERROR",
                format!("{value} is not an object (evaluating 'credentials.baseUrl.replace')"),
            ))
        }
        _ => {
            let pattern = if single { r"/\/$/" } else { r"/\/+$/" };
            Err(Error(
                "UNKNOWN_ERROR",
                format!(
                    r#"credentials.baseUrl.replace is not a function. (In 'credentials.baseUrl.replace({pattern}, "")', 'credentials.baseUrl.replace' is undefined)"#
                ),
            ))
        }
    }
}

/// A non-JSON response (for example a proxy's HTML error page) leaves the
/// caller to interpret the status. Decode bytes like fetch().text() first.
pub(crate) fn response_json(
    body: &mut ureq::Body,
    limit: u64,
    fields: fields::Fields,
) -> Option<Value> {
    let bytes = body.with_config().limit(limit).read_to_vec().ok()?;
    let text = fetch_text(&bytes);
    fields::Shape::Object(fields)
        .read(text.trim_start_matches([' ', '\r', '\n', '\t']))
        .ok()
}

pub fn encode_component(r: &str) -> String {
    const ESC: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~')
        .remove(b'!')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')')
        .remove(b'*');
    utf8_percent_encode(r, ESC).to_string()
}
mod encoding;
pub(crate) mod tls;

/// Service clients handle status codes and redirects themselves so a
/// credential never follows an HTTP redirect implicitly.
pub(crate) fn http_agent(timeout: impl Into<Option<Duration>>) -> ureq::Agent {
    agent_with_tls(timeout.into(), tls::service_tls())
}

pub(crate) fn update_agent(timeout: Duration) -> ureq::Agent {
    // Executable downloads and their checksums always use bundled roots.
    agent_with_tls(Some(timeout), ureq::tls::TlsConfig::default())
}

fn agent_with_tls(timeout: Option<Duration>, tls: ureq::tls::TlsConfig) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(tls)
        .middleware(encoding::decode)
        .accept_encoding(encoding::ACCEPT)
        .max_redirects(0)
        .timeout_global(timeout)
        .http_status_as_error(false)
        .build()
        .into()
}

/// Most commands construct JSON directly. Editors also accept JSON input
/// containing escaped UTF-16 units that cannot be stored in a Rust string.
pub(crate) trait JsonBody {
    fn json_body(&self) -> Option<String>;
}
impl JsonBody for Value {
    fn json_body(&self) -> Option<String> {
        (!self.is_null()).then(|| js_json(self, false))
    }
}
impl JsonBody for JsonDocument {
    fn json_body(&self) -> Option<String> {
        (!self.value.is_null()).then(|| self.render(false))
    }
}

/// Follow fetch-style redirects only for callers that opt in. A single
/// deadline covers the entire chain, including the final response body.
pub(crate) fn request_following_redirects(
    method: &str,
    raw: &str,
    token: Option<&str>,
    body: &impl JsonBody,
    accept: &str,
    timeout: Duration,
    max_redirects: usize,
) -> Result<ureq::http::Response<ureq::Body>> {
    follow_redirects(
        method,
        raw,
        timeout,
        max_redirects,
        |method, url, authorized, remaining| {
            request_with(
                &http_agent(remaining),
                method,
                url,
                token.filter(|_| authorized),
                body,
                accept,
            )
        },
    )
}

/// Bun fetch permits 127 requests including the initial request.
pub(crate) const FETCH_REDIRECT_LIMIT: usize = 126;

pub(crate) const TOO_MANY_REDIRECTS: &str = concat!(
    "TooManyRedirects: The response redirected too many times. ",
    "For more information, pass `verbose: true` in the second argument to fetch()"
);

/// Share the redirect policy across JSON, form and binary requests. The
/// sender keeps its service-specific headers and serialization on each hop.
pub(crate) fn follow_redirects(
    method: &str,
    raw: &str,
    timeout: Duration,
    max_redirects: usize,
    mut send: impl FnMut(&str, &str, bool, Duration) -> Result<ureq::http::Response<ureq::Body>>,
) -> Result<ureq::http::Response<ureq::Body>> {
    redirect_chain(
        method,
        raw,
        Some(timeout),
        max_redirects,
        |cause| match cause {
            RedirectFailure::Limit => Error("NETWORK_ERROR", TOO_MANY_REDIRECTS.into()),
            _ => Error("NETWORK_ERROR", "Service request failed".into()),
        },
        |verb, url, authorized, remaining| send(verb, url, authorized, remaining.unwrap()),
    )
}

pub(crate) enum RedirectFailure {
    Invalid,
    Timeout,
    Limit,
}

// Clients with their own retry or timeout diagnostics supply an error mapper.
// An unbounded timeout is used only for transfers without a deadline.
pub(crate) fn redirect_chain<E, B>(
    mut method: &str,
    raw: &str,
    timeout: Option<Duration>,
    max_redirects: usize,
    fail: impl Fn(RedirectFailure) -> E,
    mut send: impl FnMut(
        &str,
        &str,
        bool,
        Option<Duration>,
    ) -> std::result::Result<ureq::http::Response<B>, E>,
) -> std::result::Result<ureq::http::Response<B>, E> {
    let mut authorized = true;
    let offline = || fail(RedirectFailure::Invalid);
    let mut url = url::Url::parse(raw).map_err(|_| offline())?;
    let start = std::time::Instant::now();
    for _ in 0..=max_redirects {
        let remaining = timeout
            .map(|limit| {
                limit
                    .checked_sub(start.elapsed())
                    .filter(|t| !t.is_zero())
                    .ok_or_else(|| fail(RedirectFailure::Timeout))
            })
            .transpose()?;
        let response = send(method, url.as_str(), authorized, remaining)?;
        let status = response.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        let Some(location) = response.headers().get("location") else {
            return Ok(response);
        };
        let next = url
            .join(location.to_str().map_err(|_| offline())?)
            .map_err(|_| offline())?;
        if !matches!(next.scheme(), "http" | "https")
            || !next.username().is_empty()
            || next.password().is_some()
            || (url.scheme() == "https" && next.scheme() == "http")
        {
            return Err(offline());
        }
        if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
            method = "GET";
        }
        // Never replay request bodies on another site.
        // A redirected read stays anonymous even if it returns to the original host.
        if next.origin() != url.origin() {
            if method != "GET" {
                return Err(offline());
            }
            authorized = false;
        }
        url = next;
    }
    Err(fail(RedirectFailure::Limit))
}

pub(crate) fn request_with(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: &impl JsonBody,
    accept: &str,
) -> Result<ureq::http::Response<ureq::Body>> {
    macro_rules! auth {
        ($req:expr) => {{
            let req = $req.header("Accept", accept);
            if let Some(token) = token {
                req.header("Authorization", format!("Bearer {token}"))
            } else {
                req
            }
        }};
    }
    let payload = if matches!(method, "POST" | "PUT" | "PATCH") {
        body.json_body()
    } else {
        None
    };
    if let Some(token) = token.filter(|s| !s.is_ascii()) {
        if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
            return Err(invalid("Unsupported HTTP method"));
        }
        let header = format!("Bearer {token}");
        let bytes = fetch_header(&header).ok_or_else(|| {
            Error(
                "NETWORK_ERROR",
                "Header 'Authorization' has invalid value".into(),
            )
        })?;
        let data = payload
            .as_deref()
            .or_else(|| (method == "PUT").then_some("null"));
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(url)
            .header("Authorization", bytes.as_ref())
            .header("Accept", accept);
        if data.is_some() {
            req = req.header("Content-Type", "application/json");
        }
        return byte_auth::send(req, data, agent.config().timeouts().global).map_err(|e| {
            Error(
                "NETWORK_ERROR",
                fetch_reason(url, e).unwrap_or_else(|| "Service request failed".into()),
            )
        });
    }
    match (method, payload.as_deref()) {
        ("GET", _) => auth!(agent.get(url)).call(),
        ("PUT", data) => auth!(agent.put(url))
            .header("Content-Type", "application/json")
            .send(data.unwrap_or("null").as_bytes()),
        ("POST", None) => auth!(agent.post(url)).send_empty(),
        ("POST", Some(data)) => auth!(agent.post(url))
            .header("Content-Type", "application/json")
            .send(data.as_bytes()),
        ("PATCH", None) => auth!(agent.patch(url)).send_empty(),
        ("PATCH", Some(data)) => auth!(agent.patch(url))
            .header("Content-Type", "application/json")
            .send(data.as_bytes()),
        ("DELETE", _) => auth!(agent.delete(url)).call(),
        _ => return Err(invalid("Unsupported HTTP method")),
    }
    .map_err(|e| {
        Error(
            "NETWORK_ERROR",
            fetch_reason(url, e).unwrap_or_else(|| "Service request failed".into()),
        )
    })
}

pub(crate) fn lookup_error_code(message: &str) -> Option<&'static str> {
    if message.contains("Temporary failure") || message.contains("try again") {
        Some("EAI_AGAIN")
    } else if message.contains("Name or service not known")
        || message.contains("nodename nor servname")
    {
        Some("ENOTFOUND")
    } else {
        None
    }
}

/// Match fetch diagnostics without passing through request URLs, headers
/// or opaque transport error strings. Only DNS errors identify the host.
pub(crate) fn fetch_reason(url: &str, error: ureq::Error) -> Option<String> {
    let code = match &error {
        ureq::Error::HostNotFound => "ENOTFOUND",
        ureq::Error::Io(e)
            if e.to_string()
                .starts_with("failed to lookup address information:") =>
        {
            lookup_error_code(&e.to_string())?
        }
        _ => return transport_detail(error).strip_prefix(": ").map(String::from),
    };
    let endpoint = url::Url::parse(url).ok()?;
    Some(format!("getaddrinfo {code} {}", endpoint.host_str()?))
}

const CONNECTION_RESET: &str = ": ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()";

fn interrupted_body(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
    )
}

/// Distinguish HTTP body failures from local file errors during streaming.
pub(crate) fn body_disconnect(error: &std::io::Error) -> Option<Error> {
    if interrupted_body(error) {
        return Some(incomplete_body());
    }
    encoding::detail(error)
        .map(|detail| Error("UNKNOWN_ERROR", detail.trim_start_matches(": ").into()))
}

pub(crate) fn incomplete_body() -> Error {
    Error(
        "UNKNOWN_ERROR",
        CONNECTION_RESET.trim_start_matches(": ").into(),
    )
}

/// Read a fetch response in full before decoding its JSON, interpreting a
/// provider error, or deciding whether the request can be retried.
pub(crate) fn response_bytes(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    body.with_config()
        .limit(limit)
        .read_to_vec()
        .map(zeroize::Zeroizing::new)
        .map_err(|error| response_read_error(error, source))
}

// Keep response diagnostics identical when a client streams the body
// into a private file instead of collecting it into a byte vector.
pub(crate) fn response_read_error(error: ureq::Error, source: &str) -> Error {
    if let ureq::Error::BodyExceedsLimit(n) = error {
        return Error("API_ERROR", format!("{source} response exceeds {n} bytes"));
    }
    let detail = transport_detail(error);
    if detail.is_empty() {
        Error(
            "NETWORK_ERROR",
            format!("Could not read the {source} response"),
        )
    } else {
        Error("UNKNOWN_ERROR", detail.trim_start_matches(": ").into())
    }
}

/// For clients that explicitly catch response.text() failures and use an
/// empty body. Keep local size limits distinct from transport failures.
pub(crate) fn response_bytes_or_empty(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    match response_bytes(body, limit, source) {
        Err(Error("UNKNOWN_ERROR" | "NETWORK_ERROR", _)) => Ok(Default::default()),
        result => result,
    }
}

/// Static fetch diagnostics shared by provider requests and the vault hub.
pub(crate) fn transport_detail(error: ureq::Error) -> &'static str {
    // Do not include raw errors which can contain bearer headers or paths.
    match error {
        ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            ": ECONNREFUSED: Unable to connect. Is the computer able to access the url?"
        }
        ureq::Error::Io(e) if interrupted_body(&e) => CONNECTION_RESET,
        ureq::Error::Io(e) => encoding::detail(&e).unwrap_or_default(),
        ureq::Error::Timeout(_) => ": The operation timed out.",
        _ => "",
    }
}

pub(crate) fn http_code(status: u16) -> &'static str {
    match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
}

pub(crate) fn json_parse_error(raw: &str, err: &serde_json::Error) -> String {
    format!("JSON Parse error: {}", json_error(raw, err))
}

#[test]
fn transport_diagnostics_omit_private_request_data() {
    let url = "https://user:password@example.invalid/private?token=secret";
    assert_eq!(
        fetch_reason(url, ureq::Error::HostNotFound).as_deref(),
        Some("getaddrinfo ENOTFOUND example.invalid")
    );
    let io = |msg: &str| ureq::Error::Io(std::io::Error::other(msg.to_owned()));
    assert_eq!(
        fetch_reason(
            url,
            io("failed to lookup address information: Temporary failure in name resolution")
        )
        .as_deref(),
        Some("getaddrinfo EAI_AGAIN example.invalid")
    );
    assert_eq!(
        fetch_reason(url, io("custom failure: Bearer private")),
        None
    );
}

#[test]
fn redirect_chain_never_restores_credentials_or_replays_foreign_writes() {
    let source = "https://api.example.test/start";
    let other = "https://cdn.example.test/file";
    let response = |status, location: &str| {
        Ok(ureq::http::Response::builder()
            .status(status)
            .header("Location", location)
            .body(ureq::Body::builder().data(Vec::new()))
            .unwrap())
    };
    let timeout = Duration::from_secs(5);
    for (verb, status, target) in [
        ("POST", 307, other),
        ("PUT", 308, other),
        ("DELETE", 301, other),
        ("GET", 302, "http://api.example.test/plain"),
        ("GET", 302, "https://name:password@api.example.test/next"),
        ("GET", 302, "file:///unexpected"),
    ] {
        let mut sent = 0;
        let result = follow_redirects(verb, source, timeout, 3, |_, _, _, _| {
            sent += 1;
            response(status, target)
        });
        assert!(matches!(result, Err(Error("NETWORK_ERROR", _))));
        assert_eq!(sent, 1);
    }
    let mut trace = Vec::new();
    follow_redirects(
        "POST",
        source,
        timeout,
        3,
        |verb, url, authorized, remaining| {
            assert!(remaining <= timeout);
            trace.push((verb.to_owned(), url.to_owned(), authorized));
            match trace.len() {
                1 => response(303, other),
                2 => response(307, source),
                _ => response(200, source),
            }
        },
    )
    .unwrap();
    assert_eq!(
        trace,
        [
            ("POST".to_owned(), source.to_owned(), true),
            ("GET".to_owned(), other.to_owned(), false),
            ("GET".to_owned(), source.to_owned(), false)
        ]
    );
}

#[test]
fn redirect_deadlines_and_hop_limits() {
    let source = "https://api.example.test/start";
    let expired = redirect_chain::<_, ()>(
        "GET",
        source,
        Some(Duration::ZERO),
        1,
        |cause| cause,
        |_, _, _, _| panic!("sent after deadline"),
    );
    assert!(matches!(expired, Err(RedirectFailure::Timeout)));
    let mut requests = 0;
    let looped = redirect_chain(
        "GET",
        source,
        None,
        FETCH_REDIRECT_LIMIT,
        |cause| cause,
        |_, _, _, remaining| {
            assert!(remaining.is_none());
            requests += 1;
            Ok(ureq::http::Response::builder()
                .status(302)
                .header("Location", "/again")
                .body(ureq::Body::builder().data(Vec::new()))
                .unwrap())
        },
    );
    assert!(matches!(looped, Err(RedirectFailure::Limit)));
    assert_eq!(requests, 127);
}
