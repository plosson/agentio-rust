use super::*;
use std::time::Duration;

pub(super) struct Client<'a> {
    pub base: &'a str,
    token: &'a str,
    agent: ureq::Agent,
}
fn detail(data: &Value, raw: &str) -> Option<String> {
    if data.is_null() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || line.starts_with('<') {
            return None;
        }
        return Some(snippet(&line, 300));
    }
    match &data["detail"] {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Array(parts) if !parts.is_empty() => Some(
            parts
                .iter()
                .map(|p| {
                    let loc = items(p, "loc")
                        .iter()
                        .filter(|v| *v != "body")
                        .map(|v| match v {
                            Value::String(s) => s.clone(),
                            _ => v.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(".");
                    let msg = p["msg"].as_str().unwrap_or("invalid");
                    if loc.is_empty() {
                        msg.to_owned()
                    } else {
                        format!("{loc}: {msg}")
                    }
                })
                .collect::<Vec<_>>()
                .join("; "),
        ),
        _ => None,
    }
}
impl<'a> Client<'a> {
    pub fn new(c: &'a Value) -> Result<Self> {
        let base = c["baseUrl"]
            .as_str()
            .ok_or_else(|| config("Missing server URL"))?
            .trim_end_matches('/');
        let token = c["token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| config("Missing token"))?;
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self { base, token, agent })
    }
    fn error(&self, status: u16, data: &Value, raw: &str) -> Error {
        let base = self.base;
        let message = detail(data, raw).map(|s| s.replace(self.token, "[token]"));
        match status{
            401|403=>Error("AUTH_FAILED",format!("The Graphiti server at {base} refused the token\nSuggestion: Check the proxy's bearer token, then run: agentio memory profile add")),
            404=>Error("NOT_FOUND",format!("{}\nSuggestion: Check the profile URL, and the id (see: agentio memory episodes)",message.unwrap_or_else(||format!("Not found on the Graphiti server at {base}")))),
            400|422=>invalid(format!("The Graphiti server refused the request: {}",message.as_deref().unwrap_or("invalid request"))),
            429=>Error("RATE_LIMITED","The Graphiti server is rate limiting requests\nSuggestion: Wait a little and retry".into()),
            _=>{
                let mut msg=message.map(|s|format!("Graphiti server error: {s}")).unwrap_or_else(||format!("The Graphiti server answered {status}"));
                if status>=500 {msg.push_str("\nSuggestion: The server or its LLM provider failed; retry, or check the server logs")}
                Error("API_ERROR",msg)
            }
        }
    }
    pub fn call(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        macro_rules! auth {
            ($req:expr) => {
                $req.header("Accept", "application/json")
                    .header("Authorization", format!("Bearer {}", self.token))
            };
        }
        let mut attempt = 0;
        loop {
            let response = match method {
                "POST" => auth!(self.agent.post(&url))
                    .header("Content-Type", "application/json")
                    .send_json(&payload),
                "DELETE" => auth!(self.agent.delete(&url)).call(),
                "GET" => auth!(self.agent.get(&url)).call(),
                _ => return Err(invalid("Unsupported Graphiti method")),
            };
            // The ingestion queue may already have accepted a message when
            // the connection drops. Never submit the same message twice.
            if path != "/messages"
                && attempt < 2
                && response
                    .as_ref()
                    .map_or(true, |r| matches!(r.status().as_u16(), 502..=504))
            {
                drop(response);
                attempt += 1;
                std::thread::sleep(Duration::from_millis(400 * attempt));
                continue;
            }
            let mut response=response.map_err(|_|Error("NETWORK_ERROR",format!("Cannot reach the Graphiti server at {}\nSuggestion: Check the profile URL, your network, and that the server is running",self.base)))?;
            let status = response.status();
            let raw = response
                .body_mut()
                .with_config()
                .limit(128 * 1024 * 1024)
                .read_to_string()
                .unwrap_or_default();
            let data = serde_json::from_str::<Value>(&raw).unwrap_or_default();
            if !status.is_success() {
                return Err(self.error(status.as_u16(), &data, &raw));
            }
            if data.is_null() {
                return Err(Error(
                    "API_ERROR",
                    format!(
                        "The Graphiti server at {} did not answer with JSON\nSuggestion: Check the profile URL",
                        self.base
                    ),
                ));
            }
            return Ok(data);
        }
    }
    pub fn health(&self) -> Result<()> {
        if self.call("GET", "/healthcheck", Value::Null)?["status"] != "healthy" {
            return Err(config(format!(
                "{} does not look like a Graphiti server\nSuggestion: Check the URL: GET /healthcheck should answer {{\"status\":\"healthy\"}}",
                self.base
            )));
        }
        Ok(())
    }
    pub fn episodes(&self, g: &str, n: usize) -> Result<Vec<Value>> {
        match self.call("GET", &format!("/episodes/{g}?last_n={n}"), Value::Null)? {
            Value::Array(rows) => Ok(rows),
            _ => Err(Error(
                "API_ERROR",
                "The Graphiti server did not answer with a list of episodes".into(),
            )),
        }
    }
}
