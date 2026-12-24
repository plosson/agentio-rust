use super::*;
use std::io::Read;
fn clean(s: &str) -> String {
    let s = s
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .chars()
        .take(200)
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    if s.is_empty() { "file".into() } else { s }
}
fn when(t: &Value) -> String {
    t.as_i64()
        .filter(|&n| n > 0)
        .and_then(|n| chrono::DateTime::from_timestamp(n, 0))
        .map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "unknown".into())
}
pub fn filename(v: &Value) -> String {
    let m = &v["media"];
    let stamp = when(&v["at"])
        .trim_end_matches('Z')
        .replace('T', "_")
        .replace(':', "-");
    let ext = match text(m, "mimetype").split(';').next().unwrap_or_default() {
        "image/jpeg" => "jpg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        s => s
            .split_once('/')
            .map(|(_, x)| x)
            .filter(|s| {
                !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or(match text(m, "type") {
                "image" => "jpg",
                "video" => "mp4",
                "audio" => "ogg",
                "sticker" => "webp",
                _ => "bin",
            }),
    };
    if m["type"] == "document"
        && let Some(s) = m["fileName"].as_str()
    {
        let name = clean(s);
        if name.contains('.') {
            return format!("{stamp}_{name}");
        }
        return format!("{stamp}_{name}.{ext}");
    }
    format!("{stamp}_{}.{ext}", clean(text(v, "id")))
}
fn size(bytes: u64) -> String {
    let mut n = bytes as f64;
    let mut i = 0;
    while n >= 1024. && i < 3 {
        n /= 1024.;
        i += 1
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{n:.1} {}", ["B", "KB", "MB", "GB"][i])
    }
}
pub(super) fn download(
    c: &Client,
    p: &str,
    chat: &str,
    id: &str,
    out: Option<&str>,
    bulk: bool,
) -> Result<()> {
    let mut r = c.request("POST", &format!("{p}/media"), json!({"chat":chat,"id":id}))?;
    let header = |k: &str| {
        r.headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    let name = header("content-disposition")
        .split(';')
        .find_map(|x| {
            let x = x.trim();
            x.strip_prefix("filename*=UTF-8''")
                .map(|s| {
                    percent_encoding::percent_decode_str(s)
                        .decode_utf8_lossy()
                        .to_string()
                })
                .or_else(|| {
                    x.strip_prefix("filename=")
                        .map(|s| s.trim_matches('"').to_owned())
                })
        })
        .unwrap_or_else(|| id.into());
    let mime = header("content-type").to_owned();
    let mut dest = std::path::absolute(out.unwrap_or("."))?;
    if bulk || dest.is_dir() || out.is_some_and(|s| s.ends_with('/')) {
        dest.push(clean(&name))
    }
    if bulk && dest.exists() {
        println!("    Saved: {} (already there)", dest.display());
        return Ok(());
    }
    let dir = dest
        .parent()
        .ok_or_else(|| invalid("Invalid destination"))?;
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    let bytes = std::io::copy(&mut r.body_mut().as_reader().take(104857601), &mut f)?;
    if bytes > 104857600 {
        return Err(invalid("Media exceeds 100 MiB"));
    }
    f.persist_noclobber(&dest)
        .map_err(|_| invalid(format!("Cannot save new file {}", dest.display())))?;
    if bulk {
        println!("    Saved: {} ({})", dest.display(), size(bytes))
    } else {
        println!(
            "Saved: {}\nType: {mime}\nSize: {}",
            dest.display(),
            size(bytes)
        )
    }
    Ok(())
}
fn who(v: &Value) -> String {
    let handle = v["phone"].as_str().unwrap_or(text(v, "id"));
    let mut name = v["name"]
        .as_str()
        .map(|n| format!("{n} ({handle})"))
        .unwrap_or(handle.into());
    if v["isGroup"] == true {
        name.push_str(" [group]")
    }
    name
}
pub(super) fn render(c: &Client, p: &str, op: &str, a: &Args, v: &Value) -> Result<()> {
    let list = v.as_array().map(Vec::as_slice).unwrap_or_default();
    match op {
        "contacts" => {
            if list.is_empty() {
                if let Some(q) = a.pos.first() {
                    println!("No known name matches \"{q}\"")
                } else {
                    println!("No names known yet")
                }
            } else {
                println!("Known names ({})\n", list.len());
                for x in list {
                    println!(
                        "{}  {}  {}",
                        text(x, "name"),
                        x["phone"].as_str().unwrap_or(text(x, "jid")),
                        text(x, "source")
                    )
                }
            }
        }
        "conversations" => {
            if list.is_empty() {
                println!("No conversations found")
            } else {
                println!("Conversations ({})\n", list.len())
            }
            for (i, x) in list.iter().enumerate() {
                let n = x["unread"].as_u64().unwrap_or_default();
                println!(
                    "[{}] {}{}\n    ID: {}",
                    i + 1,
                    who(x),
                    if n == 0 {
                        String::new()
                    } else {
                        format!(" - {n} unread")
                    },
                    text(x, "id")
                );
                if let Some(msg) = x["lastMessage"].as_str() {
                    println!("    > {msg}")
                }
                println!("    Date: {}\n", when(&x["lastMessageAt"]))
            }
        }
        "send" => {
            let to = text(v, "to");
            println!(
                "Message sent\nID: {}\nTo: {}\nDate: {}",
                text(v, "id"),
                v["toName"]
                    .as_str()
                    .map(|n| format!("{n} ({to})"))
                    .unwrap_or(to.into()),
                when(&v["timestamp"])
            )
        }
        "read" => {
            let chat = text(&v["chat"], "id");
            let msgs = items(v, "messages");
            println!("Chat: {}\nID: {chat}", who(&v["chat"]));
            if msgs.is_empty() {
                println!("\nNo messages stored for this chat");
                return Ok(());
            }
            println!("Messages ({}), oldest first\n", msgs.len());
            let mut failed = 0;
            for x in msgs {
                let id = text(x, "id");
                let sender = text(x, "sender");
                let from = if x["fromMe"] == true {
                    "me".into()
                } else {
                    x["senderName"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(|n| format!("{n} ({sender})"))
                        .unwrap_or(sender.into())
                };
                println!(
                    "[{}] {from}: {}\n    ID: {id}",
                    when(&x["at"]),
                    text(x, "text")
                );
                let m = &x["media"];
                if m.is_object() {
                    let mut parts = ["type", "fileName", "mimetype"]
                        .iter()
                        .filter_map(|k| m[k].as_str().map(String::from))
                        .collect::<Vec<_>>();
                    if let Some(n) = m["size"].as_u64() {
                        parts.push(size(n))
                    }
                    println!("    Media: {}", parts.join(", "));
                    if let Some(dir) = a.get("download-media") {
                        let dest = std::path::absolute(dir)?.join(filename(x));
                        if dest.exists() {
                            println!("    Saved: {} (already there)", dest.display())
                        } else if let Err(e) = download(c, p, chat, id, Some(dir), true) {
                            println!("    Not saved: {}", e.1);
                            failed += 1
                        }
                    }
                }
            }
            if v["receiptsSent"].as_u64().unwrap_or_default() > 0 {
                eprintln!("\nMarked {} message(s) as read", v["receiptsSent"])
            }
            if failed != 0 {
                return Err(Error(
                    "API_ERROR",
                    format!("{failed} media downloads failed"),
                ));
            }
        }
        _ => return Err(invalid("Unknown operation")),
    }
    Ok(())
}
