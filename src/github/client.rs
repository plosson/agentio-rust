use super::*;
use std::time::Duration;

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}
fn response(mut res: ureq::http::Response<ureq::Body>) -> Result<Value> {
    if res.status().as_u16() == 204 {
        return Ok(json!({}));
    }
    res.body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_json()
        .map_err(|_| {
            Error(
                "NETWORK_ERROR",
                "Failed to connect to GitHub: Invalid JSON response".into(),
            )
        })
}
fn redact(mut message: String, private: &[&str]) -> String {
    for value in private.iter().filter(|v| !v.is_empty()) {
        message = message.replace(value, "[redacted]");
    }
    message
}
pub(super) fn exchange(
    url: &str,
    id: &str,
    secret: &str,
    code: &str,
    redirect: &str,
) -> Result<String> {
    let res = agent()
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .send_json(
            json!({"client_id":id,"client_secret":secret,"code":code,"redirect_uri":redirect}),
        )
        .map_err(|_| Error("NETWORK_ERROR", "Failed to connect to GitHub OAuth".into()))?;
    let v = response(res)?;
    let access = text(&v, "access_token");
    if access.is_empty() || !text(&v, "error").is_empty() {
        let reason = ["error_description", "error"]
            .iter()
            .map(|k| text(&v, k))
            .find(|v| !v.is_empty())
            .unwrap_or("Failed to get access token");
        let reason = redact(reason.into(), &[secret, code, access]);
        return Err(Error(
            "AUTH_FAILED",
            format!("{reason}\nSuggestion: Try again: agentio github profile add"),
        ));
    }
    Ok(access.to_owned())
}

pub(super) struct Client<'a> {
    agent: ureq::Agent,
    token: &'a str,
}
impl<'a> Client<'a> {
    pub fn new(token: &'a str) -> Result<Self> {
        if token.is_empty() {
            return Err(config("Missing GitHub token"));
        }
        Ok(Self {
            agent: agent(),
            token,
        })
    }
    pub fn user(&self, base: &str) -> Result<Value> {
        let u = self.request("GET", &format!("{base}/user"), Value::Null)?;
        if text(&u, "login").is_empty() {
            return Err(config("Missing GitHub login"));
        }
        Ok(u)
    }
    pub fn request(&self, method: &str, url: &str, body: Value) -> Result<Value> {
        macro_rules! headers {
            ($req:expr) => {
                $req.header("Authorization", format!("Bearer {}", self.token))
                    .header("Accept", "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2022-11-28")
            };
        }
        let res = match method {
            "GET" => headers!(self.agent.get(url)).call(),
            "DELETE" => headers!(self.agent.delete(url)).call(),
            "PUT" => headers!(self.agent.put(url))
                .header("Content-Type", "application/json")
                .send_json(body),
            _ => return Err(invalid("Unsupported GitHub method")),
        }
        .map_err(|e| {
            let reason =
                crate::services::fetch_reason(url, e).unwrap_or_else(|| "Request failed".into());
            Error(
                "NETWORK_ERROR",
                format!("Failed to connect to GitHub: {reason}"),
            )
        })?;
        let status = res.status();
        let data = response(res)?;
        if status.is_success() {
            return Ok(data);
        }
        let detail = data["message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown GitHub API error");
        let detail = redact(detail.into(), &[self.token]);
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
