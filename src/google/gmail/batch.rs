use super::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn retry(client: &Client, method: &str, path: &str, body: &Value, retries: u32) -> Result<Value> {
    let mut attempt = 0;
    loop {
        let (status, error) = match client.request_with_codes(method, path, body.clone()) {
            Ok(data) => return Ok(data),
            Err((_, code, error)) => (code, error),
        };
        if attempt >= retries {
            return Err(error);
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let reason = error.1.to_ascii_lowercase();
        let delay = match status {
            403 if reason.contains("ratelimitexceeded") || reason.contains("quotaexceeded") => {
                60250 - (now.as_millis() % 60000) as u64
            }
            429 | 500..=599 => {
                let base = 500u64 << attempt.min(16);
                base * 3 / 4 + u64::from(now.subsec_nanos()) % (base / 2 + 1)
            }
            _ => return Err(error),
        };
        std::thread::sleep(Duration::from_millis(delay));
        attempt += 1;
    }
}

fn expand(client: &Client, ids: &[String], retries: u32) -> Result<Vec<Value>> {
    let mut messages = vec![];
    let queue = std::sync::Mutex::new(ids.iter());
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..ids.len().min(8) {
            let tx = tx.clone();
            let queue = &queue;
            scope.spawn(move || {
                loop {
                    let Some(id) = queue.lock().unwrap().next() else {
                        break;
                    };
                    let path = format!("/threads/{}?format=minimal", enc(id));
                    let thread = match retry(client, "GET", &path, &Value::Null, retries) {
                        Err(Error("NOT_FOUND", _)) => continue,
                        other => other,
                    };
                    let result = thread
                        .and_then(|thread| {
                            let mut ids = Vec::new();
                            for row in message_rows(&thread)? {
                                response::present(row, "m.id")?;
                                if js_truthy(&row["id"]) {
                                    ids.push(row["id"].clone());
                                }
                            }
                            Ok(ids)
                        })
                        .map_err(|Error(_, msg)| {
                            Error("API_ERROR", format!("Failed to expand thread {id}: {msg}"))
                        });
                    let failed = result.is_err();
                    if tx.send(result).is_err() || failed {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for response in rx {
            messages.extend(response?);
        }
        Ok(messages)
    })
}

pub(super) fn run(client: Option<&Client>, a: &Args, op: &str) -> Result<()> {
    let ids = &a.pos;
    let chunk = a
        .get("chunk-size")
        .map(decimal_number)
        .filter(|n| !n.is_nan() && *n != 0.)
        .unwrap_or(1000.)
        .clamp(1., 1000.) as usize;
    let retries = a.get("max-retries").map_or(5, |s| decimal_number(s) as u32);
    let add = labels::flags(a, "apply");
    let inbox = ["INBOX".to_string()];
    let remove = if op == "archive" {
        &inbox[..]
    } else {
        labels::flags(a, "remove")
    };
    let Some(client) = client else {
        if a.has("thread") {
            eprintln!(
                "would expand {} thread(s) to messages; chunk count below assumes 1 message/thread",
                ids.len()
            );
        }
        println!(
            "[dry-run] {op}\n  ids: {}\n  chunk size: {chunk}\n  chunks: {}",
            ids.len(),
            ids.len().div_ceil(chunk)
        );
        if !add.is_empty() {
            println!("  add labels: {}", add.join(", "));
        }
        if !remove.is_empty() {
            println!("  remove labels: {}", remove.join(", "));
        }
        println!("  no API calls made");
        return Ok(());
    };
    let mut req = if op == "archive" {
        json!({"removeLabelIds":["INBOX"]})
    } else {
        labels::actions(client, a)?
    };
    let ids: Vec<Value> = if a.has("thread") {
        let messages = expand(client, ids, retries)?;
        eprintln!(
            "expanded {} thread(s) to {} message(s)",
            ids.len(),
            messages.len()
        );
        messages
    } else {
        ids.iter().cloned().map(Value::String).collect()
    };
    if ids.is_empty() {
        println!("label: 0 message(s) to modify");
        return Ok(());
    }
    if ids.len() == 1 {
        let id = js_label(&ids[0]);
        let action = if op == "archive" {
            "Failed to archive"
        } else {
            "Failed to modify labels"
        };
        client
            .request("POST", &format!("/messages/{}/modify", enc(&id)), req)
            .map_err(|e| mail_error(e, Some(&id), action))?;
        if op == "archive" {
            println!("Archived: {}", id);
        } else {
            let mut changes = vec![];
            if !add.is_empty() {
                changes.push(format!("applied [{}]", add.join(", ")));
            }
            if !remove.is_empty() {
                changes.push(format!("removed [{}]", remove.join(", ")));
            }
            println!("message {}: {}", id, changes.join("; "));
        }
        return Ok(());
    }
    let count = ids.len().div_ceil(chunk);
    let mut ok = 0;
    let mut failed = vec![];
    for (index, slice) in ids.chunks(chunk).enumerate() {
        req["ids"] = json!(slice);
        let tag = format!("[{op}] chunk {}/{count} ({} ids)", index + 1, slice.len());
        let start = Instant::now();
        let result = retry(client, "POST", "/messages/batchModify", &req, retries);
        let ms = start.elapsed().as_millis();
        match result {
            Ok(_) => {
                ok += slice.len();
                eprintln!("{tag} ok in {ms}ms");
            }
            Err(Error(_, msg)) => {
                eprintln!("{tag} FAILED in {ms}ms: {msg}");
                failed.push((slice, msg));
            }
        }
    }
    println!("{op}: {ok}/{} succeeded across {count} chunk(s)", ids.len());
    if !failed.is_empty() {
        println!("Failed chunks: {}", failed.len());
        for (slice, msg) in failed {
            let range = if slice.len() > 4 {
                format!(
                    "{}..{} ({} ids)",
                    js_label(&slice[0]),
                    js_label(&slice[slice.len() - 1]),
                    slice.len()
                )
            } else {
                js_join(slice, ", ")
            };
            println!("  - {range}: {msg}");
        }
        return Err(Error("MAIL_PARTIAL_FAILURE", String::new()));
    }
    Ok(())
}
