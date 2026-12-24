use super::*;
use std::io::{BufRead, BufReader};
use std::time::Duration;
const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
pub struct Transport<'a> {
    url: &'a str,
    creds: &'a Value,
    agent: ureq::Agent,
    session: Option<String>,
    id: u32,
    pub version: String,
    pub modern: bool,
    pub info: Value,
}
impl<'a> Transport<'a> {
    pub fn connect(url: &'a str, creds: &'a Value, legacy: bool) -> Result<Self> {
        validate_url(url)?;
        let mut t = Self {
            url,
            creds,
            agent: ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .build()
                .into(),
            session: None,
            id: 0,
            version: MODERN.into(),
            modern: true,
            info: Value::Null,
        };
        if !legacy {
            let mut probe = t.send("server/discover", json!({}))?;
            if let Some(version) = probe["error"]["data"]["supported"][0].as_str() {
                t.version = version.into();
                probe = t.send("server/discover", json!({}))?;
            }
            if probe["result"].is_object() {
                t.info = probe["result"].take();
                if let Some(versions) = t.info["supportedVersions"].as_array()
                    && !versions.iter().any(|v| v == MODERN)
                    && let Some(v) = versions.first().and_then(Value::as_str)
                {
                    t.version = v.into()
                }
                return Ok(t);
            }
        }
        t.modern = false;
        t.version = LEGACY.into();
        t.info=t.request("initialize",json!({"protocolVersion":LEGACY,"capabilities":{},"clientInfo":{"name":"agentio","version":env!("CARGO_PKG_VERSION")}}))?;
        if let Some(v) = t.info["protocolVersion"].as_str() {
            t.version = v.into()
        }
        t.send("notifications/initialized", Value::Null)?;
        Ok(t)
    }
    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![
            (
                "Accept".into(),
                "application/json, text/event-stream".into(),
            ),
            ("MCP-Protocol-Version".into(), self.version.clone()),
        ];
        for (k, v) in self.creds["headers"].as_object().into_iter().flatten() {
            if let Some(v) = v.as_str() {
                h.push((k.clone(), v.into()))
            }
        }
        if let Some(token) = self.creds["bearerToken"]
            .as_str()
            .or(self.creds["accessToken"].as_str())
        {
            h.push(("Authorization".into(), format!("Bearer {token}")))
        }
        if let Some(id) = &self.session {
            h.push(("Mcp-Session-Id".into(), id.clone()))
        }
        h
    }
    fn send(&mut self, method: &str, mut params: Value) -> Result<Value> {
        self.id += 1;
        let mut req = self.agent.post(self.url);
        for (k, v) in self.headers() {
            req = req.header(k, v)
        }
        if self.modern {
            req = req.header("Mcp-Method", method);
            if let Some(name) = params["name"].as_str() {
                req = req.header("Mcp-Name", name)
            }
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":self.version,"io.modelcontextprotocol/clientInfo":{"name":"agentio","version":env!("CARGO_PKG_VERSION")},"io.modelcontextprotocol/clientCapabilities":{}});
        }
        let notify = method == "notifications/initialized";
        let mut body = json!({"jsonrpc":"2.0","method":method});
        if !notify {
            body["id"] = self.id.into();
            body["params"] = params
        }
        let mut response = req
            .send_json(body)
            .map_err(|_| Error("NETWORK_ERROR", "Cannot connect to MCP server".into()))?;
        let status = response.status().as_u16();
        if matches!(status, 401 | 403) {
            if self.creds["_probe"] == true && (status == 401 || self.creds["auth"] == "none") {
                let header = response
                    .headers()
                    .get("www-authenticate")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or_default();
                return Err(Error("MCP_CHALLENGE", header.into()));
            }
            return Err(Error(
                if status == 401 {
                    "AUTH_EXPIRED"
                } else {
                    "PERMISSION_DENIED"
                },
                format!("MCP authorization failed ({status})"),
            ));
        }
        if method == "initialize" {
            self.session = response
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        }
        if notify && (200..300).contains(&status) {
            return Ok(Value::Null);
        }
        let sse = response
            .headers()
            .get("content-type")
            .is_some_and(|s| s.as_bytes().starts_with(b"text/event-stream"));
        let reader = response.body_mut().as_reader().take(16 * 1024 * 1024);
        let mut rpc: Option<Value> = None;
        if sse {
            let mut data = String::new();
            for line in BufReader::new(reader).lines() {
                let line = line?;
                if let Some(s) = line.strip_prefix("data:") {
                    data.push_str(s.trim_start());
                    data.push('\n')
                }
                if line.is_empty() {
                    if let Ok(v) = serde_json::from_str::<Value>(&data)
                        && v["id"] == self.id
                    {
                        rpc = Some(v);
                        break;
                    }
                    data.clear();
                }
            }
        } else {
            rpc = serde_json::from_reader(reader).ok()
        }
        if method == "server/discover" && !(200..300).contains(&status) {
            return Ok(rpc.unwrap_or_default());
        }
        if !(200..300).contains(&status) {
            return Err(Error("API_ERROR", format!("MCP HTTP {status}")));
        }
        rpc.filter(|v| v["id"] == self.id)
            .ok_or_else(|| config("Invalid MCP reply"))
    }
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let mut rpc = self.send(method, params)?;
        if let Some(v) = rpc.get_mut("result") {
            return Ok(v.take());
        }
        Err(Error(
            "API_ERROR",
            rpc["error"]["message"]
                .as_str()
                .unwrap_or("MCP request failed")
                .into(),
        ))
    }
}
impl Drop for Transport<'_> {
    fn drop(&mut self) {
        if self.session.is_some() {
            let mut req = self.agent.delete(self.url);
            for (k, v) in self.headers() {
                req = req.header(k, v)
            }
            let _ = req.call();
        }
    }
}

pub(super) fn validate_url(url: &str) -> Result<()> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid MCP URL"))?;
    if uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || !matches!(
            (uri.scheme_str(), uri.host()),
            (Some("https"), Some(_)) | (Some("http"), Some("localhost" | "127.0.0.1" | "[::1]"))
        )
    {
        return Err(invalid(
            "MCP servers must use https (http only for localhost)",
        ));
    }
    Ok(())
}
