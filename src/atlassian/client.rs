use super::*;
use std::time::Duration;

pub(super) struct Client<'a> {
    agent: ureq::Agent,
    token: &'a str,
    base: &'a str,
    jira: bool,
}

fn retry_wait(after: Option<&str>, attempt: u32) -> Duration {
    let seconds = after
        .map(str::trim)
        .and_then(|s| {
            if s.is_empty() {
                Some(0.)
            } else {
                s.parse::<f64>().ok()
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
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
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
        macro_rules! headers {
            ($req:expr) => {
                $req.header("Authorization", format!("Bearer {}", self.token))
                    .header("Accept", "application/json")
            };
        }
        let mut retries = 0;
        loop {
            let mut res = match method {
                "GET" => headers!(self.agent.get(&url)).call(),
                "POST" => headers!(self.agent.post(&url))
                    .header("Content-Type", "application/json")
                    .send_json(&body),
                "PUT" => headers!(self.agent.put(&url))
                    .header("Content-Type", "application/json")
                    .send_json(&body),
                _ => return Err(invalid("Unsupported Atlassian method")),
            }
            .map_err(|e| match services::fetch_reason(&url, e) {
                Some(reason) => Error("UNKNOWN_ERROR", reason),
                None => Error("NETWORK_ERROR", format!("Could not reach {product}")),
            })?;
            let status = res.status().as_u16();
            // A transport failure may have committed a write. Only replay explicit
            // Jira backpressure responses, never a lost connection.
            if self.jira && matches!(status, 429 | 503) && retries < 4 {
                let wait = retry_wait(
                    res.headers()
                        .get("Retry-After")
                        .and_then(|v| v.to_str().ok()),
                    retries,
                );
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
                let detail = res
                    .body_mut()
                    .with_config()
                    .limit(1024 * 1024)
                    .read_to_string()
                    .unwrap_or_else(|_| format!("HTTP {status}"))
                    .replace(self.token, "[redacted]");
                let code = match status {
                    401 => "AUTH_FAILED",
                    403 => "PERMISSION_DENIED",
                    404 => "NOT_FOUND",
                    429 => "RATE_LIMITED",
                    _ => "API_ERROR",
                };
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
            return res
                .body_mut()
                .with_config()
                .limit(128 * 1024 * 1024)
                .read_json()
                .map_err(|_| Error("API_ERROR", format!("Invalid {product} response")));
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
        (Some("900"), 3, 30000),
        (Some("0"), 2, 0),
    ] {
        assert_eq!(retry_wait(header, attempt), Duration::from_millis(ms));
    }
}
