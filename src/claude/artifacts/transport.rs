use super::*;
pub(super) const AUTH_HELP: &str = "The token is invalid or expired. Sign in with your Claude account, which renews itself: agentio claude profile add --method account, or agentio profile reauth claude <profile>.";
const UNCERTAIN: &str = "The write may have completed. Inspect artifact list/info before retrying; writes are not retried automatically.";

fn failure(code: &'static str, mut message: String, hint: Option<&str>) -> Error {
    if let Some(hint) = hint {
        message.push_str("\nSuggestion: ");
        message.push_str(hint)
    }
    Error(code, message)
}
fn http_error(status: u16, message: String, writing: bool) -> Error {
    let code = match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    };
    let hint = if matches!(status, 401 | 403) {
        Some(AUTH_HELP)
    } else {
        (writing && status >= 500).then_some(UNCERTAIN)
    };
    failure(code, message, hint)
}
fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}
fn starts<'a>(s: &'a str, prefix: &'a str) -> impl Iterator<Item = (usize, &'a str)> {
    s.match_indices(prefix)
        .filter(|(i, _)| *i == 0 || !word(s.as_bytes()[*i - 1]))
        .map(|(i, _)| (i, &s[i + prefix.len()..]))
}
fn scrub(s: &str, prefix: &str, placeholder: &str) -> String {
    let mut out = String::new();
    let mut offset = 0;
    for (i, suffix) in starts(s, prefix) {
        if i < offset {
            continue;
        }
        let n = suffix
            .bytes()
            .take_while(|b| word(*b) || *b == b'-')
            .count();
        if n > 0 {
            out.push_str(&s[offset..i]);
            out.push_str(placeholder);
            offset = i + prefix.len() + n;
        }
    }
    out.push_str(&s[offset..]);
    out
}
fn status_code(msg: &str) -> Option<u16> {
    starts(msg, "HTTP ").find_map(|(_, s)| {
        let code = s.get(..3)?;
        if !code.bytes().all(|b| b.is_ascii_digit())
            || s.as_bytes().get(3).is_some_and(|b| word(*b))
        {
            return None;
        }
        code.parse().ok()
    })
}
// Validate the full envelope, including ignored fields, without converting
// provider metadata into numbers or strings. Only these result fields are
// consumed by tools/list and tools/call.
fn envelope(raw: &str) -> serde_json::Result<Value> {
    use crate::services::fields::Shape::{Keep, Object};
    Object(&[
        ("id", Keep),
        ("error", Object(&[("code", Keep), ("message", Keep)])),
        (
            "result",
            Object(&[
                ("content", Keep),
                ("isError", Keep),
                ("tools", Keep),
                ("nextCursor", Keep),
            ]),
        ),
    ])
    .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
}

fn response(text: &str, id: u64) -> Option<Value> {
    let matches = |v: &Value| v["id"].as_f64() == Some(id as f64);
    if let Ok(value) = envelope(text) {
        return matches(&value).then_some(value);
    }
    // Borrow single-line events, including large HTML resources. Join only
    // events that actually use multiple data fields.
    let mut data = Vec::new();
    for line in text.lines().chain(std::iter::once("")) {
        if let Some(field) = line.strip_prefix("data:") {
            data.push(field.trim_start_matches(js_space));
        } else if line.is_empty() && !data.is_empty() {
            let event = match data.as_slice() {
                [field] => envelope(field),
                _ => envelope(&data.join("\n")),
            };
            if let Some(value) = event.ok().filter(matches) {
                return Some(value);
            }
            data.clear();
        }
    }
    None
}
impl Client<'_> {
    fn clean(&self, message: &str) -> String {
        let msg = message.replace(self.token, "[token]");
        let msg = scrub(&msg, "sk-ant-", "[token]");
        let msg = scrub(&msg, "sk=", "sk=[redacted]");
        String::from_utf16_lossy(&msg.encode_utf16().take(1000).collect::<Vec<_>>())
    }
    pub(super) fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let writing = matches!(
            params["name"].as_str(),
            Some("publish_version" | "edit_version" | "delete_artifact")
        );
        let network = || {
            if writing {
                failure(
                    "NETWORK_ERROR",
                    "The artifact write could not be confirmed".into(),
                    Some(UNCERTAIN),
                )
            } else {
                failure(
                    "NETWORK_ERROR",
                    "Cannot reach the Claude artifacts service".into(),
                    Some("Check your network and retry"),
                )
            }
        };
        let invalid = |msg: &str| failure("API_ERROR", msg.into(), writing.then_some(UNCERTAIN));
        let client = crate::services::http_agent(std::time::Duration::from_secs(30));
        let body = js_json(
            &json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}),
            false,
        );
        let mut r = client
            .post(self.url)
            .header("Authorization", format!("Bearer {}", self.token))
            .header("User-Agent", "claude-code/2.1.346 (cli)")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .send(body.as_bytes())
            .map_err(|_| network())?;
        if matches!(r.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Err(network());
        }
        // A 16 MiB document can expand sixfold through JSON escaping.
        // Leave space for the RPC envelope and service metadata as well.
        let limit = if r.status().is_success() { 128 } else { 40 };
        let raw = r
            .body_mut()
            .with_config()
            .limit(limit * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| network())?;
        let raw = crate::services::fetch_text(&raw);
        if !r.status().is_success() {
            let status = r.status().as_u16();
            return Err(http_error(
                status,
                format!(
                    "Claude artifacts answered HTTP {status}: {}",
                    self.clean(&raw)
                ),
                writing,
            ));
        }
        let mut payload = response(&raw, self.id)
            .ok_or_else(|| invalid("Claude artifacts returned an invalid MCP response"))?;
        if payload["error"].is_object() {
            let msg = self.clean(
                &payload["error"]
                    .get("message")
                    .filter(|m| !m.is_null())
                    .map(js_label)
                    .unwrap_or_else(|| "MCP request failed".into()),
            );
            return Err(failure(
                "API_ERROR",
                format!("Claude artifacts: {msg}"),
                (writing && payload["error"]["code"].as_f64() == Some(-32603.))
                    .then_some(UNCERTAIN),
            ));
        }
        if !payload["result"].is_object() {
            return Err(invalid("Claude artifacts returned no MCP result"));
        }
        Ok(payload["result"].take())
    }
    pub(super) fn call(&mut self, tool: &str, args: Value) -> Result<Value> {
        let result = self.rpc("tools/call", json!({"name":tool,"arguments":args}))?;
        let writing = matches!(tool, "publish_version" | "edit_version" | "delete_artifact");
        if !result["content"]
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_object))
        {
            return Err(failure(
                "API_ERROR",
                "Claude artifacts returned invalid tool content".into(),
                writing.then_some(UNCERTAIN),
            ));
        }
        if js_truthy(&result["isError"]) {
            let msg = self.clean(
                &items(&result, "content")
                    .iter()
                    .map(|x| {
                        if x["text"].is_null() {
                            String::new()
                        } else {
                            js_label(&x["text"])
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            let e = http_error(status_code(&msg).unwrap_or_default(), msg, writing);
            if tool == "read_file" && !matches!(e.0, "AUTH_FAILED" | "RATE_LIMITED") {
                return Err(Error("FILE_TOOL_FAILED", e.1));
            }
            return Err(e);
        }
        Ok(result)
    }
}

#[test]
#[ignore = "uses the pinned Bun reference in Docker"]
fn compare_bun_artifact_transport() {
    use tiny_http::{Response, Server};
    let out = Command::new("bun")
        .arg("tests/claude-artifacts.ts")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cases: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let replies = cases.clone();
    let serve = std::thread::spawn(move || {
        for case in replies {
            let mut req = server
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(req.method().as_str(), "POST");
            for (key, value) in case["headers"].as_object().unwrap() {
                assert!(
                    req.headers().iter().any(|h| h
                        .field
                        .as_str()
                        .as_str()
                        .eq_ignore_ascii_case(key)
                        && value == h.value.as_str()),
                    "header {key}"
                );
            }
            let body: Value = serde_json::from_reader(req.as_reader()).unwrap();
            assert_eq!(body, case["request"]);
            let status = case["status"].as_u64().unwrap_or(200) as u16;
            req.respond(Response::from_string(text(&case, "text")).with_status_code(status))
                .unwrap();
        }
    });
    for case in &cases {
        let mut client = Client {
            url: &base,
            token: "sk-ant-oat-fixture",
            id: 0,
        };
        match client.call(text(case, "tool"), json!({"slug":"sample"})) {
            Ok(data) => assert_eq!(data, case["ok"], "{case}"),
            Err(Error(code, msg)) => assert_eq!(json!([code, msg]), case["error"], "{case}"),
        }
    }
    serve.join().unwrap();
    println!("Matched {} Claude artifact MCP exchanges", cases.len());
}
