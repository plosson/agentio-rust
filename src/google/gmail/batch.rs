use super::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn retry(client: &Client, method: &str, path: &str, body: &Value, retries: u32) -> Result<Value> {
    let mut attempt = 0;
    loop {
        let (status, error) = match client.request_with_status(method, path, body.clone()) {
            Ok(data) => return Ok(data),
            Err(e) => e,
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

fn expand(client: &Client, ids: &[String], retries: u32) -> Result<Vec<String>> {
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
                    let result = match retry(client, "GET", &path, &Value::Null, retries) {
                        Ok(thread) => Ok(thread),
                        Err(Error("NOT_FOUND", _)) => continue,
                        Err(Error(_, msg)) => Err(Error(
                            "API_ERROR",
                            format!("Failed to expand thread {id}: {msg}"),
                        )),
                    };
                    if tx.send(result).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for response in rx {
            for m in items(&response?, "messages") {
                if let Some(id) = m["id"].as_str().filter(|s| !s.is_empty()) {
                    messages.push(id.to_owned());
                }
            }
        }
        Ok(messages)
    })
}

pub(super) fn run(client: Option<&Client>, a: &Args, op: &str) -> Result<()> {
    let mut ids = a.pos.clone();
    let chunk = a
        .get("chunk-size")
        .and_then(decimal)
        .filter(|n| *n != 0)
        .unwrap_or(1000)
        .clamp(1, 1000) as usize;
    let retries = a.get("max-retries").map_or(5, |s| {
        decimal(s).unwrap_or_default().clamp(0, u32::MAX as i64) as u32
    });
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
    if a.has("thread") {
        let threads = ids.len();
        ids = expand(client, &ids, retries)?;
        eprintln!("expanded {threads} thread(s) to {} message(s)", ids.len());
    }
    if ids.is_empty() {
        println!("label: 0 message(s) to modify");
        return Ok(());
    }
    if ids.len() == 1 {
        let action = if op == "archive" {
            "Failed to archive"
        } else {
            "Failed to modify labels"
        };
        client
            .request("POST", &format!("/messages/{}/modify", enc(&ids[0])), req)
            .map_err(|e| mail_error(e, Some(&ids[0]), action))?;
        if op == "archive" {
            println!("Archived: {}", ids[0]);
        } else {
            let mut changes = vec![];
            if !add.is_empty() {
                changes.push(format!("applied [{}]", add.join(", ")));
            }
            if !remove.is_empty() {
                changes.push(format!("removed [{}]", remove.join(", ")));
            }
            println!("message {}: {}", ids[0], changes.join("; "));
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
                    slice[0],
                    slice[slice.len() - 1],
                    slice.len()
                )
            } else {
                slice.join(", ")
            };
            println!("  - {range}: {msg}");
        }
        return Err(Error("MAIL_PARTIAL_FAILURE", String::new()));
    }
    Ok(())
}
