use super::*;
use std::time::Duration;

pub(super) struct Client<'a> {
    pub base: &'a str,
    token: &'a str,
    same_origin: bool,
}
fn detail(data: &Value, raw: &str) -> Option<String> {
    if data.is_null() {
        let line = raw
            .split(js_space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if line.is_empty() || line.starts_with('<') {
            return None;
        }
        return Some(line);
    }
    match &data["detail"] {
        Value::String(s) if !s.trim_matches(js_space).is_empty() => {
            Some(s.trim_matches(js_space).to_owned())
        }
        Value::Array(parts) if !parts.is_empty() => Some(
            parts
                .iter()
                .map(|p| {
                    let parts = items(p, "loc")
                        .iter()
                        .filter(|v| *v != "body")
                        .cloned()
                        .collect::<Vec<_>>();
                    let loc = js_join(&parts, ".");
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
        let base = crate::services::profile_base(c, "memory")?;
        let token = c["token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| config("Missing token"))?;
        Ok(Self {
            base,
            token,
            same_origin: false,
        })
    }
    pub fn probe(c: &'a Value, token: &'a str) -> Result<Self> {
        Ok(Self {
            base: crate::services::profile_base(c, "memory")?,
            token,
            same_origin: false,
        })
    }
    pub fn for_deletion(mut self) -> Self {
        // IDs obtained while planning will later be deleted with credentials.
        // Never allow an anonymous redirect target to supply that plan.
        self.same_origin = true;
        self
    }
    fn error(&self, status: u16, data: &Value, raw: &str) -> Error {
        let base = self.base;
        // FastAPI validation details are decoded before status mapping.
        // A broken error envelope must not count as a missing fact (404)
        // and allow the deletion plan to proceed.
        if items(data, "detail").iter().any(Value::is_null) {
            return js_missing_object(Some(&Value::Null), "item.loc");
        }
        let message = detail(data, raw).filter(|s| !s.is_empty()).map(|s| {
            let redacted = crate::oauth::redact_with(s, [self.token], "[token]");
            if data.is_null() {
                snippet(&redacted, 300)
            } else {
                redacted
            }
        });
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
    pub fn call(&self, method: &str, path: &str, payload: Value, reply: Shape) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let mut attempt = 0;
        loop {
            let response = crate::services::follow_redirects(
                method,
                &url,
                Duration::from_secs(60),
                crate::services::FETCH_REDIRECT_LIMIT,
                |verb, target, authorized, remaining| {
                    if self.same_origin && !authorized {
                        return Err(Error(
                            "API_ERROR",
                            "Refusing a cross-origin redirect while forgetting a document".into(),
                        ));
                    }
                    crate::services::request_with(
                        &crate::services::http_agent(remaining),
                        verb,
                        target,
                        authorized.then_some(self.token),
                        &payload,
                        "application/json",
                    )
                },
            );
            if let Err(e @ Error("API_ERROR", _)) = response {
                return Err(e);
            }
            // The ingestion queue may already have accepted a message when
            // the connection drops. Never submit the same message twice.
            if path != "/messages"
                && attempt < 2
                && response
                    .as_ref()
                    .map_or(true, |r| matches!(r.status().as_u16(), 502..=504))
            {
                // Bun consumes a gateway response before starting backoff.
                // Discard its bytes without buffering a potentially large page.
                if let Ok(mut reply) = response {
                    let mut reader = reply
                        .body_mut()
                        .with_config()
                        .limit(128 * 1024 * 1024)
                        .reader();
                    let _ = std::io::copy(&mut reader, &mut std::io::sink());
                }
                attempt += 1;
                std::thread::sleep(Duration::from_millis(400 * attempt));
                continue;
            }
            let mut response=response.map_err(|_|Error("NETWORK_ERROR",format!("Cannot reach the Graphiti server at {}\nSuggestion: Check the profile URL, your network, and that the server is running",self.base)))?;
            let status = response.status();
            let bytes = crate::services::response_bytes_or_empty(
                response.body_mut(),
                128 * 1024 * 1024,
                "Graphiti",
            )?;
            let raw = crate::services::fetch_text(&bytes);
            let json = raw.trim_start_matches([' ', '\t', '\r', '\n']);
            if !status.is_success() {
                // A validation item may contain the entire rejected input.
                // Keep null rows for the same failure before deletion planning.
                let data = Object(&[("detail", Rows(&[("loc", Keep), ("msg", Keep)]))])
                    .read(json)
                    .unwrap_or_default();
                return Err(self.error(status.as_u16(), &data, &raw));
            }
            let data = reply.read(json).unwrap_or_default();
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
        if self.call(
            "GET",
            "/healthcheck",
            Value::Null,
            Object(&[("status", Keep)]),
        )?["status"]
            != "healthy"
        {
            return Err(config(format!(
                "{} does not look like a Graphiti server\nSuggestion: Check the URL: GET /healthcheck should answer {{\"status\":\"healthy\"}}",
                self.base
            )));
        }
        Ok(())
    }
    pub fn episodes(&self, g: &str, n: usize, fields: Fields) -> Result<Vec<Value>> {
        // Keep the entire server-side group name in one path segment.
        if matches!(g, "." | "..") {
            return Err(config("Invalid Memory default group"));
        }
        let path = format!("/episodes/{}?last_n={n}", encode(g));
        match self.call("GET", &path, Value::Null, Rows(fields))? {
            Value::Array(rows) => Ok(rows),
            _ => Err(Error(
                "API_ERROR",
                "The Graphiti server did not answer with a list of episodes".into(),
            )),
        }
    }
}
