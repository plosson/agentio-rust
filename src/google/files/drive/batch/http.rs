use super::*;
use std::{fmt::Write, sync::Arc};

pub(super) struct Call(pub &'static str, pub String, pub Option<Value>);
// An outer rejection applies to the whole batch. Share its parsed body
// instead of cloning potentially large error details once per file.
#[derive(Clone, Debug)]
pub(super) struct Reply(u16, pub Arc<Value>);
impl Reply {
    fn new(status: u16, body: Value) -> Self {
        Self(status, Arc::new(body))
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.0)
    }
    pub fn message(&self) -> String {
        let msg = self.1["error"]["message"]
            .as_str()
            .or(self.1.as_str())
            .filter(|v| !v.is_empty())
            .unwrap_or("Request failed");
        if self.0 == 0 {
            msg.into()
        } else {
            format!("{}: {msg}", self.0)
        }
    }
    fn retry(&self) -> bool {
        matches!(self.0, 0 | 429 | 500..)
            || self.0 == 403
                && items(&self.1["error"], "errors").iter().any(|e| {
                    matches!(
                        text(e, "reason"),
                        "rateLimitExceeded" | "userRateLimitExceeded"
                    )
                })
    }
}
fn encode(calls: &[&Call], boundary: &str) -> String {
    let mut out = String::new();
    for (i, Call(method, path, body)) in calls.iter().enumerate() {
        write!(out,"--{boundary}\r\nContent-Type: application/http\r\nContent-ID: <item-{i}>\r\nContent-Transfer-Encoding: binary\r\n\r\n{method} /drive/v3{path} HTTP/1.1\r\n").unwrap();
        if let Some(body) = body {
            write!(
                out,
                "Content-Type: application/json; charset=UTF-8\r\n\r\n{}\r\n",
                js_json(body, false)
            )
            .unwrap()
        } else {
            out.push_str("\r\n")
        }
    }
    write!(out, "--{boundary}--\r\n").unwrap();
    out
}
fn reply(status: u16, body: &str) -> Result<Reply> {
    let value = match parse_bounded(body.as_bytes()) {
        Ok(value) => value,
        // A valid but excessively nested lookup cannot safely be treated
        // as a text reply with no parents or existing shortcuts.
        Err(err) if err.to_string().starts_with("recursion limit exceeded") => {
            return Err(Error(
                "API_ERROR",
                "Drive batch response exceeds the JSON nesting limit".into(),
            ));
        }
        Err(_) => body.into(),
    };
    Ok(Reply::new(status, value))
}
fn response_boundary(content_type: &str) -> Option<&str> {
    let (_, value) = content_type
        .split_at(content_type.to_ascii_lowercase().find("boundary=")? + "boundary=".len());
    let boundary = if let Some(value) = value.strip_prefix('"') {
        value.split_once('"')?.0
    } else {
        value.split([';', ' ', '\t']).next()?
    };
    (!boundary.is_empty()).then_some(boundary)
}

fn response_id(headers: &str) -> Option<usize> {
    let mut lines = headers.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((key, mut value)) = line.split_once(':') else {
            continue;
        };
        if !key.eq_ignore_ascii_case("content-id") {
            continue;
        }
        // A folded field may put the entire ID on a continuation line.
        while value.trim_matches(js_space).is_empty() {
            let Some(next) = lines.next_if(|line| line.starts_with([' ', '\t'])) else {
                break;
            };
            value = next;
        }
        let value = value.trim_start_matches(js_space);
        let value = value.strip_prefix('<').unwrap_or(value);
        let prefix = "response-item-";
        if !value
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        {
            continue;
        }
        let digits = value[prefix.len()..]
            .split(|c: char| !c.is_ascii_digit())
            .next()?;
        // Oversized IDs are out of range, not positional replies.
        if !digits.is_empty() {
            return Some(digits.parse().unwrap_or(usize::MAX));
        }
    }
    None
}

fn status_code(head: &str) -> Option<u16> {
    let rest = head.strip_prefix("HTTP/")?;
    let (version, status) = rest.split_once(char::is_whitespace)?;
    if version.is_empty() || !version.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    let code = status.trim_start().get(..3)?;
    if !code.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    code.parse().ok()
}

fn decode(raw: &str, boundary: &str, count: usize) -> Result<Vec<Reply>> {
    let mut replies = vec![Reply::new(0, json!("No response for this call in the batch")); count];
    let input = raw.replace("\r\n", "\n");
    let delimiter = format!("--{boundary}");
    let parts = input
        .split(&delimiter)
        .skip(1)
        .take_while(|part| !part.starts_with("--"))
        .filter(|part| !part.trim_matches(js_space).is_empty());
    for (index, segment) in parts.enumerate() {
        let part = segment.strip_prefix('\n').unwrap_or(segment);
        let (headers, message) = part.split_once("\n\n").unwrap_or((part, ""));
        let id = response_id(headers).unwrap_or(index);
        if let Some(slot) = replies.get_mut(id) {
            // A 204 may end immediately after the HTTP status line.
            let (head, body) = message.split_once("\n\n").unwrap_or((message, ""));
            *slot = reply(
                status_code(head).unwrap_or_default(),
                body.trim_matches(js_space),
            )?;
        }
    }
    Ok(replies)
}
fn send(client: &Client, calls: &[&Call]) -> Result<Vec<Reply>> {
    let base = client.base.strip_suffix("/drive/v3").unwrap_or(client.base);
    let boundary = format!("agentio_{}", crate::keys::random::<18>());
    let body = encode(calls, &boundary);
    let auth = format!("Bearer {}", client.token()?);
    let content_type = format!("multipart/mixed; boundary={boundary}");
    // Follow fetch redirects with the original multipart bytes. A rejected
    // redirect is terminal: retrying the original POST may repeat a write.
    let response = services::redirect_chain(
        "POST",
        &format!("{base}/batch/drive/v3"),
        Some(Duration::from_secs(60)),
        services::FETCH_REDIRECT_LIMIT,
        |reason| {
            Some(Error(
                "NETWORK_ERROR",
                match reason {
                    services::RedirectFailure::Invalid => "Invalid Drive batch redirect",
                    services::RedirectFailure::Limit => services::TOO_MANY_REDIRECTS,
                    services::RedirectFailure::Timeout => "Drive batch request timed out",
                }
                .into(),
            ))
        },
        |method, url, authorized, remaining| {
            let agent = services::http_agent(remaining);
            if method == "GET" {
                let mut req = agent.get(url);
                if authorized {
                    req = req.header("Authorization", &auth);
                }
                req.call()
            } else {
                agent
                    .post(url)
                    .header("Authorization", &auth)
                    .header("Content-Type", &content_type)
                    .send(body.as_bytes())
            }
            .map_err(|_| None)
        },
    );
    let mut response = match response {
        Ok(response) => response,
        Err(Some(error)) => return Err(error),
        Err(None) => {
            return Ok(vec![
                Reply::new(
                    0,
                    json!("Network error: Drive batch request failed")
                );
                calls.len()
            ]);
        }
    };
    let status = response.status().as_u16();
    let boundary = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(response_boundary)
        .map(str::to_owned);
    // Bun consumes the complete envelope before classifying a refusal or
    // retrying individual calls. A broken transfer may include applied writes.
    let bytes = services::response_bytes(response.body_mut(), 32 * 1024 * 1024, "Drive batch")?;
    let raw = services::fetch_text(&bytes);
    if status == 401 {
        return Err(Error("AUTH_EXPIRED","Drive batch request was not authorized\nSuggestion: Run: agentio profile reauth gdrive <profile>".into()));
    }
    if !(200..300).contains(&status) {
        return Ok(vec![reply(status, &raw)?; calls.len()]);
    }
    let Some(boundary) = boundary else {
        return Ok(vec![
            Reply::new(
                0,
                json!("Batch response had no multipart boundary")
            );
            calls.len()
        ]);
    };
    decode(&raw, &boundary, calls.len())
}
pub(super) fn all(client: &Client, calls: &[Call], chunk: usize) -> Result<Vec<Reply>> {
    let mut replies = vec![Reply::new(0, Value::Null); calls.len()];
    for start in (0..calls.len()).step_by(chunk) {
        let mut pending = (start..(start + chunk).min(calls.len())).collect::<Vec<_>>();
        for attempt in 0..=5 {
            let selected = pending.iter().map(|i| &calls[*i]).collect::<Vec<_>>();
            let results = send(client, &selected)?;
            for (i, r) in pending.iter().zip(results) {
                replies[*i] = r
            }
            pending.retain(|i| replies[*i].retry());
            if pending.is_empty() || attempt == 5 {
                break;
            }
            let half = 500u64 << attempt;
            let jitter = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos() as u64
                % half;
            std::thread::sleep(Duration::from_millis(half + jitter));
        }
    }
    Ok(replies)
}

#[test]
fn nested_batch_responses_preserve_metadata_or_stop_planning() {
    let nested = |n| {
        format!(
            r#"{{"extra":{}0{},"parents":["old"]}}"#,
            "[".repeat(n),
            "]".repeat(n)
        )
    };
    let entry = |body: &str| {
        format!("--b\nContent-ID: <response-item-0>\n\nHTTP/1.1 200 OK\n\n{body}\n--b--\n")
    };
    let accepted = decode(&entry(&nested(511)), "b", 1).unwrap();
    assert_eq!(accepted[0].1["parents"], json!(["old"]));
    let error = decode(&entry(&nested(512)), "b", 1).unwrap_err();
    assert_eq!(error.0, "API_ERROR");
    assert_eq!(reply(403, "Denied").unwrap().message(), "403: Denied");
}
