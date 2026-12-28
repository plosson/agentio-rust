use super::*;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn agent() -> ureq::Agent {
    services::http_agent(TIMEOUT)
}

/// One fetch attempt, including any redirects. The caller decides whether
/// an explicit rate limit warrants another attempt from the initial URL.
pub(super) fn request(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: &Value,
) -> Result<ureq::http::Response<ureq::Body>> {
    services::follow_redirects(
        method,
        url,
        TIMEOUT,
        services::FETCH_REDIRECT_LIMIT,
        |verb, target, authorized, remaining| {
            macro_rules! headers {
                ($builder:expr) => {{
                    let req = $builder.config().timeout_global(Some(remaining)).build();
                    if let Some(token) = token {
                        let req = req.header("Accept", "application/json");
                        if authorized {
                            req.header("Authorization", format!("Bearer {token}"))
                        } else {
                            req
                        }
                    } else {
                        // OAuth responses are the source of the new credentials.
                        if !authorized {
                            return Err(Error(
                                "NETWORK_ERROR",
                                "Refusing a cross-origin Atlassian token redirect".into(),
                            ));
                        }
                        req.header("Accept", "*/*")
                    }
                }};
            }
            match verb {
                "GET" => headers!(agent.get(target)).call(),
                "POST" => headers!(agent.post(target))
                    .header("Content-Type", "application/json")
                    .send(body.to_string().as_str()),
                "PUT" => headers!(agent.put(target))
                    .header("Content-Type", "application/json")
                    .send(body.to_string().as_str()),
                _ => return Err(invalid("Unsupported Atlassian method")),
            }
            .map_err(|e| {
                Error(
                    "UNKNOWN_ERROR",
                    services::fetch_reason(target, e)
                        .unwrap_or_else(|| "Could not reach Atlassian".into()),
                )
            })
        },
    )
}

pub(super) enum Payload {
    Api,
    Object(&'static [&'static str]),
    Rows(services::fields::Fields),
}

pub(super) fn decode_with(
    mut response: ureq::http::Response<ureq::Body>,
    payload: Payload,
    private: &[&str],
    parse: impl FnOnce(&str) -> serde_json::Result<Value>,
) -> Result<Value> {
    // Fetch's JSON reader distinguishes a null body from a stream
    // containing zero bytes. API methods handle 204 separately.
    if matches!(response.status().as_u16(), 204 | 205) {
        return Err(Error(
            "UNKNOWN_ERROR",
            "Unexpected end of JSON input".into(),
        ));
    }
    const LIMIT: u64 = 4 * 1024 * 1024;
    let body = response.body_mut();
    let bytes = match payload {
        Payload::Api => services::response_bytes(body, 128 * 1024 * 1024, "Atlassian"),
        Payload::Object(fields) => {
            services::response::read_object(body, LIMIT, "Atlassian", fields)
        }
        Payload::Rows(fields) => services::response::read_rows(body, LIMIT, "Atlassian", fields),
    }?;
    let raw = services::fetch_text(&bytes);
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    parse(&raw).map_err(|e| {
        let detail = services::json_parse_error(&raw, &e);
        Error(
            "UNKNOWN_ERROR",
            crate::oauth::redact(detail, private.iter().copied()),
        )
    })
}

pub(super) struct Client<'a> {
    agent: ureq::Agent,
    token: &'a str,
    base: &'a str,
    jira: bool,
}

fn retry_wait(after: Option<&str>, attempt: u32) -> Duration {
    let seconds = after
        .map(|s| s.trim_matches(js_space))
        .and_then(|s| {
            if s.is_empty() {
                Some(0.)
            } else {
                numeric_option(s)
            }
        })
        .filter(|s| s.is_finite() && *s >= 0.)
        .unwrap_or_else(|| f64::from(1u32 << attempt));
    Duration::from_secs_f64(seconds.min(30.))
}

impl<'a> Client<'a> {
    pub fn new(ctx: &'a Context, base: &'a str) -> Result<Self> {
        let token = text(ctx.credentials, "accessToken");
        if token.is_empty() {
            return Err(Error(
                "AUTH_FAILED",
                "Missing Atlassian access token".into(),
            ));
        }
        let agent = agent();
        Ok(Self {
            agent,
            token,
            base,
            jira: ctx.service == "jira",
        })
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, Value::Null)
    }
    pub fn call(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let product = if self.jira { "JIRA" } else { "Confluence" };
        let mut retries = 0;
        loop {
            let mut res = request(&self.agent, method, &url, Some(self.token), &body)?;
            let status = res.status().as_u16();
            // A transport failure may have committed a write. Only replay explicit
            // Jira backpressure responses, never a lost connection.
            if self.jira && matches!(status, 429 | 503) && retries < 4 {
                let wait = retry_wait(
                    crate::services::retry_after(res.headers()).as_deref(),
                    retries,
                );
                // Jira explicitly ignores body failures on these intermediate
                // responses. The final attempt must surface any read error.
                let _ = res
                    .body_mut()
                    .with_config()
                    .limit(1024 * 1024)
                    .read_to_vec();
                retries += 1;
                std::thread::sleep(wait);
                continue;
            }
            if !res.status().is_success() {
                let body = services::response_bytes(res.body_mut(), 1024 * 1024, "Atlassian")?;
                let detail =
                    crate::oauth::redact(services::fetch_text(&body).into_owned(), [self.token]);
                let code = services::http_code(status);
                let hint = if self.jira
                    && matches!(status, 401 | 403)
                    && matches!(path.split('?').next(), Some("/user" | "/user/search"))
                {
                    "\nSuggestion: User lookup needs the read:jira-user scope, which agentio's Atlassian sign-in does not request yet, and the \"Browse users and groups\" permission. Assignee and reporter account ids (and emails, when visible) are in: agentio jira search --json"
                } else {
                    ""
                };
                return Err(Error(code, format!("{product} API error: {detail}{hint}")));
            }
            if status == 204 {
                return Ok(json!({}));
            }
            return decode_with(res, Payload::Api, &[self.token], |raw| {
                if self.jira && method == "GET" {
                    adf::jira_response(path, raw)
                } else {
                    parse_bounded(raw.as_bytes())
                }
            });
        }
    }
}

#[test]
fn retry_timing() {
    for (header, attempt, ms) in [
        (None, 0, 1000),
        (None, 3, 8000),
        (Some("invalid"), 2, 4000),
        (Some("-1"), 1, 2000),
        (Some("0.25"), 0, 250),
        (Some("0x02"), 0, 2000),
        (Some("\u{feff}0"), 1, 0),
        (Some("900"), 3, 30000),
        (Some("0"), 2, 0),
    ] {
        assert_eq!(retry_wait(header, attempt), Duration::from_millis(ms));
    }
}
