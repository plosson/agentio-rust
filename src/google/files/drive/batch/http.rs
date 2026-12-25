use super::*;
use std::fmt::Write;

pub(super) struct Call(pub &'static str, pub String, pub Option<Value>);
#[derive(Clone, Debug)]
pub(super) struct Reply(u16, pub Value);
impl Reply {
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
        matches!(self.0, 0 | 429 | 500..=599)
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
                "Content-Type: application/json; charset=UTF-8\r\n\r\n{body}\r\n"
            )
            .unwrap()
        } else {
            out.push_str("\r\n")
        }
    }
    write!(out, "--{boundary}--\r\n").unwrap();
    out
}
fn reply(status: u16, body: &str) -> Reply {
    Reply(
        status,
        serde_json::from_str(body).unwrap_or_else(|_| body.into()),
    )
}
fn decode(raw: &str, boundary: &str, count: usize) -> Vec<Reply> {
    let mut replies = vec![Reply(0, json!("No response for this call in the batch")); count];
    let input = raw.replace("\r\n", "\n");
    for (index, segment) in input.split(&format!("--{boundary}")).skip(1).enumerate() {
        if segment.starts_with("--") {
            break;
        }
        let Some((headers, message)) = segment.trim_start_matches('\n').split_once("\n\n") else {
            continue;
        };
        let id = headers
            .lines()
            .filter_map(|s| s.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("content-id"))
            .and_then(|(_, v)| {
                v.trim()
                    .trim_matches(['<', '>'])
                    .strip_prefix("response-item-")?
                    .parse::<usize>()
                    .ok()
            })
            .unwrap_or(index);
        let Some((status, body)) = message.split_once("\n\n") else {
            continue;
        };
        if let Some(slot) = replies.get_mut(id)
            && status.starts_with("HTTP/")
            && let Some(code) = status
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
        {
            *slot = reply(code, body.trim());
        }
    }
    replies
}
fn send(client: &Client, calls: &[&Call]) -> Result<Vec<Reply>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    let base = client.base.strip_suffix("/drive/v3").unwrap_or(client.base);
    let boundary = format!("agentio_{}", crate::keys::random::<18>());
    let response = agent
        .post(format!("{base}/batch/drive/v3"))
        .header("Authorization", format!("Bearer {}", client.token()?))
        .header(
            "Content-Type",
            format!("multipart/mixed; boundary={boundary}"),
        )
        .send(encode(calls, &boundary));
    let Ok(mut response) = response else {
        return Ok(vec![
            Reply(
                0,
                json!("Network error: Drive batch request failed")
            );
            calls.len()
        ]);
    };
    let status = response.status().as_u16();
    if status == 401 {
        return Err(Error("AUTH_EXPIRED","Drive batch request was not authorized\nSuggestion: Run: agentio profile reauth gdrive <profile>".into()));
    }
    let boundary = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.split(';')
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.eq_ignore_ascii_case("boundary"))
        })
        .map(|(_, v)| v.trim_matches('"').to_owned())
        .filter(|b| !b.is_empty() && b.len() <= 128);
    let raw = response
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| config("Unable to read Drive batch response"))?;
    if !(200..300).contains(&status) {
        return Ok(vec![reply(status, &raw); calls.len()]);
    }
    let Some(boundary) = boundary else {
        return Ok(vec![
            Reply(
                0,
                json!("Batch response had no multipart boundary")
            );
            calls.len()
        ]);
    };
    Ok(decode(&raw, &boundary, calls.len()))
}
pub(super) fn all(client: &Client, calls: &[Call], chunk: usize) -> Result<Vec<Reply>> {
    let mut replies = vec![Reply(0, Value::Null); calls.len()];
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
