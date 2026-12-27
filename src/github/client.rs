use super::*;
use crate::google::text;
use std::time::Duration;

use crate::services::fields::{
    Fields,
    Shape::{self, Keep},
};
use crate::services::{
    FETCH_REDIRECT_LIMIT, fetch_reason, fetch_text, follow_redirects, http_agent,
};
const TIMEOUT: Duration = Duration::from_secs(60);

// A renamed repository may redirect a key lookup, secret update or deletion.
// Keep the original encrypted body for redirects preserving the method.
fn send(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<ureq::http::Response<ureq::Body>> {
    let payload = body.to_string();
    follow_redirects(
        method,
        url,
        TIMEOUT,
        FETCH_REDIRECT_LIMIT,
        |verb, target, same_origin, remaining| {
            // Even a GET may supply a public key or an OAuth identity. Only
            // trust responses from the configured GitHub endpoint.
            if !same_origin {
                return Err(Error(
                    "NETWORK_ERROR",
                    "Refusing a cross-origin GitHub redirect".into(),
                ));
            }
            macro_rules! headers {
                ($builder:expr) => {{
                    let req = $builder.config().timeout_global(Some(remaining)).build();
                    if let Some(token) = token {
                        req.header("Authorization", format!("Bearer {token}"))
                            .header("Accept", "application/vnd.github+json")
                            .header("X-GitHub-Api-Version", "2022-11-28")
                    } else {
                        req.header("Accept", "application/json")
                    }
                }};
            }
            match verb {
                "GET" => headers!(agent.get(target)).call(),
                "DELETE" => headers!(agent.delete(target)).call(),
                "PUT" => headers!(agent.put(target))
                    .header("Content-Type", "application/json")
                    .send(payload.as_str()),
                "POST" => headers!(agent.post(target))
                    .header("Content-Type", "application/json")
                    .send(payload.as_str()),
                _ => return Err(invalid("Unsupported GitHub method")),
            }
            .map_err(|e| {
                let fallback = if token.is_some() {
                    "Request failed"
                } else {
                    "Failed to connect to GitHub OAuth"
                };
                Error(
                    "NETWORK_ERROR",
                    fetch_reason(target, e).unwrap_or_else(|| fallback.into()),
                )
            })
        },
    )
}
fn response(
    mut res: ureq::http::Response<ureq::Body>,
    private: &[&str],
    fields: &[&str],
    decode: impl FnOnce(&str) -> serde_json::Result<Value>,
) -> std::result::Result<Value, String> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    // The shared reader can project a larger object down to the requested
    // fields. Writes only require syntactically complete JSON, of any shape.
    let raw = if fields.is_empty() {
        crate::services::response_bytes(res.body_mut(), 4 * LIMIT, "GitHub")
    } else {
        crate::services::response::read(res.body_mut(), LIMIT, "GitHub", fields)
    }
    .map_err(|error| error.1)?;
    // Bun fetch parses a zero-byte body as null. A status that forbids a
    // body has no JSON reader and instead reports an empty-input error.
    if matches!(res.status().as_u16(), 204 | 205 | 304) {
        return Err("Unexpected end of JSON input".into());
    }
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    // A nonempty body still goes through JSON.parse after BOM removal.
    let raw = fetch_text(&raw);
    decode(&raw).map_err(|err| {
        // A parse error may quote the first identifier of a malformed body.
        if private.iter().any(|v| !v.is_empty() && raw.contains(v)) {
            "Invalid JSON response".into()
        } else {
            crate::services::json_parse_error(&raw, &err)
        }
    })
}
pub(super) fn exchange(
    url: &str,
    id: &str,
    secret: &str,
    code: &str,
    redirect: &str,
) -> Result<String> {
    let res = send(
        &http_agent(TIMEOUT),
        "POST",
        url,
        None,
        json!({"client_id":id,"client_secret":secret,"code":code,"redirect_uri":redirect}),
    )
    .map_err(|e| Error("UNKNOWN_ERROR", e.1))?;
    // The setup context uses fetch directly for the OAuth exchange. Only
    // GitHub API calls wrap transport and parsing errors as NETWORK_ERROR.
    let fields = &["access_token", "error", "error_description"];
    let v = response(res, &[secret, code], fields, |raw| {
        crate::oauth::parse_grant(raw, fields)
    })
    .map_err(|msg| Error("UNKNOWN_ERROR", msg))?;
    if v.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating 'tokenData.error')".into(),
        ));
    }
    let access = text(&v, "access_token");
    if access.is_empty() || js_truthy(&v["error"]) {
        let reason = ["error_description", "error"]
            .iter()
            .map(|k| &v[*k])
            .find(|value| js_truthy(value))
            .map(js_label)
            .unwrap_or_else(|| "Failed to get access token".into());
        let reason = crate::oauth::redact(reason, [secret, code, access]);
        return Err(Error(
            "AUTH_FAILED",
            format!("{reason}\nSuggestion: Try again: agentio github profile add"),
        ));
    }
    Ok(access.to_owned())
}

pub(crate) struct Client<'a> {
    agent: ureq::Agent,
    token: &'a str,
}
impl<'a> Client<'a> {
    pub fn new(token: &'a str) -> Result<Self> {
        if token.is_empty() {
            return Err(config("Missing GitHub token"));
        }
        Ok(Self::with_token(token))
    }
    pub(super) fn with_token(token: &'a str) -> Self {
        Self {
            agent: http_agent(TIMEOUT),
            token,
        }
    }
    // A status check consumes only login. Unused profile fields must not
    // cause bulk renewal to select a healthy account for sign-in.
    pub(super) fn status_identity(&self, base: &str) -> Result<Value> {
        self.request("GET", &format!("{base}/user"), Value::Null, &[("login", Keep)])
    }
    pub fn user(&self, base: &str) -> Result<Value> {
        self.request(
            "GET",
            &format!("{base}/user"),
            Value::Null,
            &[("login", Keep), ("email", Keep)],
        )
    }
    pub fn public_key(&self, url: &str) -> Result<Value> {
        self.request("GET", url, Value::Null, &[("key_id", Keep), ("key", Keep)])
    }
    pub fn put(&self, url: &str, body: Value) -> Result<()> {
        self.request("PUT", url, body, &[]).map(drop)
    }
    pub fn delete(&self, url: &str) -> Result<()> {
        self.request("DELETE", url, Value::Null, &[]).map(drop)
    }
    fn request(&self, method: &str, url: &str, body: Value, fields: Fields) -> Result<Value> {
        let network = |reason: String| {
            Error(
                "NETWORK_ERROR",
                format!("Failed to connect to GitHub: {reason}"),
            )
        };
        let res =
            send(&self.agent, method, url, Some(self.token), body).map_err(|e| network(e.1))?;
        let status = res.status();
        if status.as_u16() == 204 {
            return Ok(json!({}));
        }
        let fields: Fields = if status.is_success() {
            fields
        } else {
            &[("message", Keep)]
        };
        let names: Vec<_> = fields.iter().map(|(key, _)| *key).collect();
        let data = response(res, &[self.token], &names, |raw| {
            if fields.is_empty() {
                Shape::Acknowledgement.read(raw)
            } else {
                Shape::Object(fields).read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
            }
        })
        .map_err(network)?;
        if status.is_success() {
            return Ok(data);
        }
        if data.is_null() {
            return Err(network(
                "null is not an object (evaluating 'data.message')".into(),
            ));
        }
        let detail = data
            .get("message")
            .filter(|v| js_truthy(v))
            .map(js_label)
            .unwrap_or_else(|| "Unknown GitHub API error".into());
        let detail = crate::oauth::redact(detail, [self.token]);
        let (code, prefix, hint) = match status.as_u16() {
            401 => ("AUTH_FAILED", "GitHub authentication failed", ""),
            403 => (
                "PERMISSION_DENIED",
                "Permission denied",
                "\nSuggestion: You need admin access to set secrets on this repository",
            ),
            404 => (
                "NOT_FOUND",
                "Not found",
                "\nSuggestion: Check that the repository exists and you have access to it",
            ),
            429 => ("RATE_LIMITED", "Rate limited", ""),
            _ => ("API_ERROR", "GitHub API error", ""),
        };
        Err(Error(code, format!("{prefix}: {detail}{hint}")))
    }
}

#[test]
fn echoed_credentials_are_redacted() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for body in [
            json!({"error":"bad_request","error_description":"rejected demo-secret and demo-code","access_token":"unused"}),
            json!({"message":"invalid bearer demo-bearer"}),
        ] {
            let req = server
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap();
            req.respond(Response::from_string(body.to_string()).with_status_code(401))
                .unwrap();
        }
    });
    let error = exchange(
        &base,
        "demo-id",
        "demo-secret",
        "demo-code",
        "http://localhost/callback",
    )
    .unwrap_err();
    assert_eq!(error.0, "AUTH_FAILED");
    assert_eq!(
        error.1,
        "rejected [redacted] and [redacted]\nSuggestion: Try again: agentio github profile add"
    );
    let error = Client::new("demo-bearer").unwrap().user(&base).unwrap_err();
    assert_eq!(
        error.1,
        "GitHub authentication failed: invalid bearer [redacted]"
    );
    worker.join().unwrap()
}
