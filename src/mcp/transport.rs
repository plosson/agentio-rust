use super::*;
use std::io::{BufRead, BufReader};
use std::time::Duration;
const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
pub struct Transport<'a> {
    url: url::Url,
    creds: &'a Value,
    agent: ureq::Agent,
    session: Option<String>,
    id: u32,
    pub version: String,
    pub modern: bool,
    pub info: Value,
}
impl<'a> Transport<'a> {
    pub fn connect(url: &str, creds: &'a Value, era: &Value) -> Result<Self> {
        let url = validate_url(url)?;
        let mut t = Self {
            url,
            creds,
            agent: crate::services::http_agent(Duration::from_secs(60)),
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
            let (mut status, mut probe) = t.discover()?;
            if matches!(rpc_code(&probe.value["error"]), Some(-32022..=-32020))
                && let Some(version) = probe.value["error"]["data"]["supported"][0].as_str()
            {
                t.version = version.into();
                (status, probe) = t.discover()?;
            }
            if (200..300).contains(&status) && !js_truthy(&probe.value["error"]) {
                t.info = require_result(decode(probe)?, "attempt.value.supportedVersions")?.value;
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
    fn discover(&mut self) -> Result<(u16, JsonDocument)> {
        self.id += 1;
        self.send("server/discover", &json!({}).into(), self.id)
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
        let (_, rpc) = self.send("initialize", &params.into(), self.id)?;
        self.info = require_result(decode(rpc)?, "result.protocolVersion")?.value;
        self.version = self.info["protocolVersion"]
            .as_str()
            .unwrap_or(LEGACY)
            .into();
        self.send("notifications/initialized", &Value::Null.into(), 0)?;
        Ok(())
    }
    // Mirror the reference object spreads. Profile headers override the
    // defaults, then the current call supplies its negotiated MCP fields.
    fn headers(
        &self,
        method: Option<&str>,
        params: &Value,
    ) -> std::collections::BTreeMap<String, String> {
        let mut h = std::collections::BTreeMap::new();
        if method.is_some() {
            h.insert("Content-Type".into(), "application/json".into());
            h.insert(
                "Accept".into(),
                "application/json, text/event-stream".into(),
            );
        } else if let Some(id) = &self.session {
            h.insert("Mcp-Session-Id".into(), id.clone());
        }
        for (k, v) in self.creds["headers"].as_object().into_iter().flatten() {
            if let Some(value) = v.as_str() {
                h.insert(k.clone(), value.into());
            }
        }
        if let Some(method) = method {
            if method != "initialize" {
                h.insert("MCP-Protocol-Version".into(), self.version.clone());
            }
            if self.modern {
                h.insert("Mcp-Method".into(), method.into());
                if let Some(name) = params["name"].as_str().filter(|s| !s.is_empty()) {
                    h.insert("Mcp-Name".into(), name.into());
                }
            }
            if let Some(id) = &self.session {
                h.insert("Mcp-Session-Id".into(), id.clone());
            }
        }
        let token = match self.creds["auth"].as_str() {
            Some("bearer") => self.creds["bearerToken"].as_str(),
            Some("oauth") => self.creds["accessToken"].as_str(),
            _ => None,
        };
        if let Some(token) = token.filter(|s| !s.is_empty()) {
            h.retain(|k, _| !k.eq_ignore_ascii_case("authorization"));
            h.insert("Authorization".into(), format!("Bearer {token}"));
        }
        h
    }
    fn send(
        &mut self,
        method: &str,
        params: &JsonDocument,
        id: u32,
    ) -> Result<(u16, JsonDocument)> {
        let mut req = self.agent.post(self.url.as_str());
        for (k, v) in self.headers(Some(method), &params.value) {
            req = req.header(k, v);
        }
        let notify = method == "notifications/initialized";
        let mut body = if notify {
            json!({"jsonrpc":"2.0","method":method})
        } else {
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params.value})
        };
        if self.modern {
            body["params"]["_meta"] = params.literal(&json!({
                "io.modelcontextprotocol/protocolVersion":self.version,
                "io.modelcontextprotocol/clientInfo":{"name":"agentio","version":env!("CARGO_PKG_VERSION")},
                "io.modelcontextprotocol/clientCapabilities":{}
            }));
        }
        let network = |reason: String| {
            Error(
                "NETWORK_ERROR",
                format!("Could not reach the MCP server: {reason}"),
            )
        };
        let mut response = req
            .send(params.render_part(&body, false).as_bytes())
            .map_err(|e| {
                network(
                    crate::services::fetch_reason(self.url.as_str(), e)
                        .unwrap_or_else(|| "Connection failed".into()),
                )
            })?;
        let status = response.status().as_u16();
        // fetch(..., {redirect:"error"}) fails before protocol negotiation.
        // Never send discovery again as legacy initialization on a redirect.
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Err(network(format!(
                r#"UnexpectedRedirect fetching "{}". For more information, pass `verbose: true` in the second argument to fetch()"#,
                self.url
            )));
        }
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
            return Ok((status, Value::Null.into()));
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
                .filter(|s| !s.is_empty())
                .map(String::from)
        }
        let sse = crate::services::response_header(response.headers(), "content-type")
            .is_some_and(|s| s.contains("text/event-stream"));
        const LIMIT: u64 = 16 * 1024 * 1024;
        let tool_call = method == "tools/call";
        let rpc = if sse && ok {
            // Bun reads the complete HTTP body before accepting a result
            // or printing progress. Spill long streams to disk while keeping
            // the limit on individual events, not on all heartbeats combined.
            let stream = crate::attachment::stage_download(response.body_mut().as_reader())?;
            read_event(BufReader::new(stream), id, LIMIT as usize, tool_call)?
        } else {
            // Modern HTTP errors may have no readable JSON-RPC envelope.
            // Successful responses must propagate transfer errors.
            let bytes = crate::services::response_bytes(response.body_mut(), LIMIT, "MCP");
            match bytes {
                Ok(bytes) => parse_message(&crate::services::fetch_text(&bytes), tool_call).ok(),
                Err(error) if ok => return Err(error),
                Err(_) => None,
            }
        };
        if !ok {
            let rpc = rpc.unwrap_or_else(|| Value::Null.into());
            let error = rpc.map(|mut v| json!({"error":v.get_mut("error").map(Value::take)}));
            return Ok((status, error));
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
        if rpc.value.is_null() {
            return Err(no_object("null", "message.error"));
        }
        Ok((status, rpc))
    }
    pub fn request(&mut self, method: &str, params: JsonDocument) -> Result<Option<JsonDocument>> {
        self.id += 1;
        let id = self.id;
        let (mut status, mut rpc) = self.send(method, &params, id)?;
        if status == 404 && self.session.is_some() {
            self.initialize()?;
            (status, rpc) = self.send(method, &params, id)?;
        }
        if !(200..300).contains(&status) && !js_truthy(&rpc.value["error"]) {
            return Err(Error(
                "API_ERROR",
                format!("MCP server answered HTTP {status} to {method}"),
            ));
        }
        decode(rpc)
    }
}
// Only tool output goes through the document renderer. Keep parsing
// persisted identifiers strictly so we never rename a tool by substituting
// a replacement character for an isolated UTF-16 unit.
fn parse_message(raw: &str, tool_call: bool) -> serde_json::Result<JsonDocument> {
    if tool_call {
        JsonDocument::parse(raw, false)
    } else {
        json_for_output(raw).map(Into::into)
    }
}

// Each SSE data block is one JSON-RPC message. Ignore unrelated IDs
// and notifications, but print progress until the requested reply arrives.
fn read_event(
    mut reader: impl BufRead,
    id: u32,
    limit: usize,
    tool_call: bool,
) -> Result<Option<JsonDocument>> {
    // Limit a single message, not the stream. Heartbeats and completed
    // notifications must not consume the budget for a later response.
    let mut data = String::new();
    let mut bytes = Vec::new();
    let mut first = true;
    loop {
        bytes.clear();
        // Allow the field prefix, BOM and CRLF in addition to the payload.
        let line_limit = limit + 10;
        let size = reader
            .by_ref()
            .take(line_limit as u64)
            .read_until(b'\n', &mut bytes)?;
        let complete = bytes.last() == Some(&b'\n');
        if complete {
            bytes.pop();
        }
        let line = if first {
            first = false;
            crate::services::fetch_text(&bytes)
        } else {
            String::from_utf8_lossy(&bytes)
        };
        let line = line.strip_suffix('\r').unwrap_or(&line);
        if let Some(s) = line.strip_prefix("data:") {
            let payload = s.trim_start_matches(js_space);
            if data.len() + payload.len() > limit || (!complete && size == line_limit) {
                return Err(Error(
                    "API_ERROR",
                    "MCP event exceeds the response size limit".into(),
                ));
            }
            data.push_str(payload);
            data.push('\n');
        } else if !complete && size == line_limit {
            // Discard the rest of a long comment or unrecognized field.
            reader.skip_until(b'\n')?;
        }
        if !line.is_empty() {
            continue;
        }
        if !data.is_empty()
            && let Ok(doc) = parse_message(&data, tool_call)
        {
            let v = &doc.value;
            if v.is_null() {
                return Err(no_object("null", "message.id"));
            }
            if v["id"].as_f64() == Some(f64::from(id))
                && (v.get("result").is_some() || v.get("error").is_some())
            {
                return Ok(Some(doc));
            }
            if v["method"] == "notifications/progress" {
                let params = v
                    .get("params")
                    .map(|v| doc.render_part(v, false))
                    .unwrap_or_else(|| "undefined".into());
                eprintln!("progress: {params}");
            }
        }
        if size == 0 {
            return Ok(None);
        }
        data.clear();
    }
}

#[test]
fn stream_limits_apply_to_individual_messages() {
    // Force boundaries inside the BOM, UTF-8 characters and line endings.
    let stream = format!(
        "\u{feff}:{}\r\ndata: {{\"id\":9,\"result\":0}}\n\ndata: {{\"id\":1,\r\ndata: \"result\":\"é\"}}",
        "x".repeat(200)
    );
    let reader = BufReader::with_capacity(2, stream.as_bytes());
    assert_eq!(
        read_event(reader, 1, 32, false).unwrap().unwrap().value["result"],
        "é"
    );
    for event in [
        "data: 123456789012345678901234567890123456789012345",
        "data: 1234567890123456\ndata: 1234567890123456\n\n",
    ] {
        assert_eq!(
            read_event(event.as_bytes(), 1, 32, false).err().unwrap().0,
            "API_ERROR"
        );
    }
}

// JavaScript treats integral JSON decimals and integers as the same
// Number. A string containing digits is still a different error code.
fn rpc_code(error: &Value) -> Option<i64> {
    let code = error["code"].as_f64()?;
    (code.fract() == 0.).then_some(code as i64)
}

fn no_object(value: &str, field: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!("{value} is not an object (evaluating '{field}')"),
    )
}

// Missing and null results are distinct in JSON-RPC. In particular neither
// completes discovery, initializes a session, or replaces an existing catalog.
pub(super) fn require_result(result: Option<JsonDocument>, field: &str) -> Result<JsonDocument> {
    match result {
        None => Err(no_object("undefined", field)),
        Some(doc) if doc.value.is_null() => Err(no_object("null", field)),
        Some(value) => Ok(value),
    }
}

fn decode(mut rpc: JsonDocument) -> Result<Option<JsonDocument>> {
    let error = &rpc.value["error"];
    if !js_truthy(error) {
        let value = rpc.value.get_mut("result").map(Value::take);
        return Ok(value.map(|v| rpc.map(|_| v)));
    }
    let msg = rpc.display(&js_field(error, "message"));
    Err(match rpc_code(error) {
        Some(-32602) => invalid(format!("MCP server: {msg}")),
        Some(-32601) => Error(
            "NOT_FOUND",
            format!(
                "MCP server: {msg}\nSuggestion: If the server changed its tools, run: agentio mcp profile refresh <cmd>"
            ),
        ),
        _ => Error(
            "API_ERROR",
            format!(
                "MCP server error {}: {msg}",
                error["code"]
                    .as_f64()
                    .map(decimal_string)
                    .unwrap_or_else(|| rpc.display(&js_field(error, "code")))
            ),
        ),
    })
}
impl Drop for Transport<'_> {
    fn drop(&mut self) {
        if self.session.is_none() {
            return;
        }
        // Unlike JSON-RPC POSTs, legacy session cleanup follows redirects.
        // Never forward the session ID or custom headers to another origin.
        let headers = self.headers(None, &Value::Null);
        let _ = crate::services::redirect_chain(
            "DELETE",
            self.url.as_str(),
            Some(Duration::from_secs(5)),
            crate::services::FETCH_REDIRECT_LIMIT,
            |_| (),
            |method, url, same_origin, remaining| {
                if !same_origin {
                    return Err(());
                }
                let mut req = if method == "GET" {
                    self.agent.get(url)
                } else {
                    self.agent.delete(url)
                };
                for (key, value) in &headers {
                    // A 303 converts DELETE to GET and drops the content type.
                    if method == "GET" && key.eq_ignore_ascii_case("content-type") {
                        continue;
                    }
                    req = req.header(key.as_str(), value.as_str());
                }
                req.config()
                    .timeout_global(remaining)
                    .build()
                    .call()
                    .map_err(|_| ())
            },
        );
    }
}

pub(super) fn validate_url(url: &str) -> Result<url::Url> {
    let mut uri = url::Url::parse(url).map_err(|_| invalid(format!("Not a URL: {url}")))?;
    let local = matches!(uri.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !uri.username().is_empty()
        || uri.password().is_some()
        || !(uri.scheme() == "https" || uri.scheme() == "http" && local)
    {
        return Err(invalid(
            "MCP servers must use https (http only for localhost)",
        ));
    }
    uri.set_fragment(None);
    Ok(uri)
}

#[test]
#[ignore = "Loopback subprocess for tests/mcp-transport.ts"]
fn fixture() {
    assert!(std::path::Path::new("/.dockerenv").exists());
    let case: Value = serde_json::from_str(&std::env::var("MCP_TEST_CASE").unwrap()).unwrap();
    let url = text(&case, "url");
    assert_eq!(url::Url::parse(url).unwrap().host_str(), Some("127.0.0.1"));
    let run = || -> Result<Value> {
        let mut t = Transport::connect(url, &case["credentials"], &case["era"])?;
        let result = if case["list"] == true {
            let (tools, ttl) = super::list_tools(&mut t)?;
            json!({"tools":tools,"ttl":ttl})
        } else {
            t.request(
                "tools/call",
                json!({"name":"example","arguments":{"q":"value"}}).into(),
            )?
            .map(|doc| doc.value)
            .unwrap_or_default()
        };
        Ok(json!({"result":result,"version":t.version,"modern":t.modern}))
    };
    let output = run().unwrap_or_else(|Error(code, msg)| json!({"code":code,"message":msg}));
    println!("OUTPUT {}", js_json(&output, false));
}

#[test]
#[ignore = "Docker with the pinned Bun MCP client"]
fn compare_bun_mcp_transport() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/mcp-transport.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    );
}
