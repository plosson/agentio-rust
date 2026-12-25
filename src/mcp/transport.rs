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
    pub fn connect(url: &'a str, creds: &'a Value, era: &Value) -> Result<Self> {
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
        if era["kind"] != "legacy" {
            if let Some(v) = era["protocolVersion"].as_str() {
                t.version = v.into();
            }
            let mut probe = t.discover()?;
            if matches!(probe["error"]["code"].as_i64(), Some(-32022..=-32020))
                && let Some(version) = probe["error"]["data"]["supported"][0].as_str()
            {
                t.version = version.into();
                probe = t.discover()?;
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
        t.initialize()?;
        Ok(t)
    }
    fn discover(&mut self) -> Result<Value> {
        self.id += 1;
        Ok(self.send("server/discover", json!({}), self.id)?.1)
    }
    fn initialize(&mut self) -> Result<()> {
        self.modern = false;
        self.session = None;
        self.id += 1;
        let params = json!({
            "protocolVersion":LEGACY,
            "capabilities":{},
            "clientInfo":{"name":"agentio","version":env!("CARGO_PKG_VERSION")}
        });
        let (_, rpc) = self.send("initialize", params, self.id)?;
        self.info = decode(rpc)?;
        self.version = self.info["protocolVersion"]
            .as_str()
            .unwrap_or(LEGACY)
            .into();
        self.send("notifications/initialized", Value::Null, 0)?;
        Ok(())
    }
    fn headers(&self) -> Vec<(String, String)> {
        let mut h = vec![];
        for (k, v) in self.creds["headers"].as_object().into_iter().flatten() {
            if let Some(v) = v.as_str() {
                h.push((k.clone(), v.into()))
            }
        }
        let token = match self.creds["auth"].as_str() {
            Some("bearer") => self.creds["bearerToken"].as_str(),
            Some("oauth") => self.creds["accessToken"].as_str(),
            _ => None,
        };
        if let Some(token) = token.filter(|s| !s.is_empty()) {
            h.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
            h.push(("Authorization".into(), format!("Bearer {token}")))
        }
        if let Some(id) = &self.session {
            h.push(("Mcp-Session-Id".into(), id.clone()))
        }
        h
    }
    fn send(&mut self, method: &str, mut params: Value, id: u32) -> Result<(u16, Value)> {
        let mut req = self
            .agent
            .post(self.url)
            .header("Accept", "application/json, text/event-stream");
        if method != "initialize" {
            req = req.header("MCP-Protocol-Version", &self.version);
        }
        for (k, v) in self.headers() {
            req = req.header(k, v)
        }
        if self.modern {
            req = req.header("Mcp-Method", method);
            if let Some(name) = params["name"].as_str() {
                req = req.header("Mcp-Name", name)
            }
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":self.version,
                "io.modelcontextprotocol/clientInfo":{"name":"agentio","version":env!("CARGO_PKG_VERSION")},
                "io.modelcontextprotocol/clientCapabilities":{}
            });
        }
        let notify = method == "notifications/initialized";
        let body = if notify {
            json!({"jsonrpc":"2.0","method":method})
        } else {
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        };
        let mut response = req
            .header("Content-Type", "application/json")
            .send(js_json(&body, false).as_bytes())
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
            if status == 401 {
                return Err(Error(
                    "AUTH_EXPIRED",
                    "MCP server requires authorization (401)".into(),
                ));
            }
            return Err(Error(
                "PERMISSION_DENIED",
                if self.creds["_probe"] == true {
                    "The MCP server refused these headers (403)"
                } else {
                    "MCP server refused the request (403)"
                }
                .into(),
            ));
        }
        let ok = (200..300).contains(&status);
        if notify || (!ok && !self.modern && method != "initialize") {
            return Ok((status, Value::Null));
        }
        if method == "initialize" {
            if !ok {
                return Err(config(format!(
                    "MCP server rejected initialize (HTTP {status})\nSuggestion: agentio supports Streamable HTTP servers only; the deprecated HTTP+SSE transport is not supported"
                )));
            }
            self.session = response
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        }
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            .is_some_and(|s| s.contains("text/event-stream"));
        const LIMIT: u64 = 16 * 1024 * 1024;
        let rpc = if sse && ok {
            let reader = response.body_mut().as_reader().take(LIMIT);
            read_event(BufReader::new(reader), id)?
        } else {
            crate::services::response_json(response.body_mut(), LIMIT)
        };
        if !ok {
            return Ok((status, json!({"error":rpc.unwrap_or_default()["error"]})));
        }
        let rpc = rpc.ok_or_else(|| {
            Error(
                "API_ERROR",
                if sse {
                    "MCP server closed the stream without a response".into()
                } else {
                    format!(
                        "MCP server answered with something that is not JSON-RPC (HTTP {status})"
                    )
                },
            )
        })?;
        Ok((status, rpc))
    }
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        let (mut status, mut rpc) = self.send(method, params.clone(), id)?;
        if status == 404 && self.session.is_some() {
            self.initialize()?;
            (status, rpc) = self.send(method, params, id)?;
        }
        if !(200..300).contains(&status) && rpc["error"].is_null() {
            return Err(Error(
                "API_ERROR",
                format!("MCP server answered HTTP {status} to {method}"),
            ));
        }
        decode(rpc)
    }
}
// Each SSE data block is one JSON-RPC message. Ignore unrelated IDs
// and notifications, but print progress until the requested reply arrives.
fn read_event(reader: impl BufRead, id: u32) -> Result<Option<Value>> {
    let mut data = String::new();
    for (index, line) in reader
        .split(b'\n')
        .chain(std::iter::once(Ok(Vec::new())))
        .enumerate()
    {
        let bytes = line?;
        let line = if index == 0 {
            crate::services::fetch_text(&bytes)
        } else {
            String::from_utf8_lossy(&bytes)
        };
        let line = line.strip_suffix('\r').unwrap_or(&line);
        if let Some(s) = line.strip_prefix("data:") {
            data.push_str(s.trim_start_matches(js_space));
            data.push('\n');
        }
        if !line.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&data) {
            if v["id"].as_f64() == Some(f64::from(id))
                && (v.get("result").is_some() || v.get("error").is_some())
            {
                return Ok(Some(v));
            }
            if v["method"] == "notifications/progress" {
                let params = v
                    .get("params")
                    .map(|v| js_json(v, false))
                    .unwrap_or_else(|| "undefined".into());
                eprintln!("progress: {params}");
            }
        }
        data.clear();
    }
    Ok(None)
}

fn decode(mut rpc: Value) -> Result<Value> {
    let error = &rpc["error"];
    if error.is_null() {
        return Ok(rpc.get_mut("result").map(Value::take).unwrap_or_default());
    }
    let msg = text(error, "message");
    Err(match error["code"].as_i64() {
        Some(-32602) => invalid(format!("MCP server: {msg}")),
        Some(-32601) => Error(
            "NOT_FOUND",
            format!(
                "MCP server: {msg}\nSuggestion: If the server changed its tools, run: agentio mcp profile refresh <cmd>"
            ),
        ),
        _ => Error(
            "API_ERROR",
            format!("MCP server error {}: {msg}", error["code"]),
        ),
    })
}
impl Drop for Transport<'_> {
    fn drop(&mut self) {
        if self.session.is_some() {
            let mut req = self.agent.delete(self.url);
            for (k, v) in self.headers() {
                req = req.header(k, v)
            }
            let _ = req
                .config()
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .call();
        }
    }
}

pub(super) fn validate_url(url: &str) -> Result<()> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid(format!("Not a URL: {url}")))?;
    if uri.scheme().is_none() {
        return Err(invalid(format!("Not a URL: {url}")));
    }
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
