use super::*;
use std::io::Read;
use unicode_normalization::UnicodeNormalization;
fn clean(s: &str) -> String {
    let s = s
        .nfc()
        .map(|c| {
            if c <= '\u{1f}' || c == '\u{7f}' || "/\\:*?\"<>|".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let cleaned = s.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        return "file".into();
    }
    let mut left = 200;
    cleaned
        .chars()
        .take_while(|c| {
            left -= c.len_utf16() as i32;
            left >= 0
        })
        .collect()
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
    let mime = text(m, "mimetype")
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let ext = match mime.as_str() {
        "video/3gpp" => "3gp",
        "video/quicktime" => "mov",
        "text/plain" => "txt",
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
        if name.rsplit_once('.').is_some_and(|(_, e)| {
            !e.is_empty() && e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric())
        }) {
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
        format!(
            "{:.1} {}",
            (n * 10.).round() / 10.,
            ["B", "KB", "MB", "GB"][i]
        )
    }
}
// RFC 5987 takes precedence even when a plain fallback is listed first.
fn suggested(header: &str) -> Option<String> {
    let mut plain = None;
    for param in header.split(';') {
        let Some((key, value)) = param.trim().split_once('=') else {
            continue;
        };
        if key.eq_ignore_ascii_case("filename*")
            && value
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("UTF-8''"))
        {
            let value = value[7..].trim();
            let valid = value.split('%').skip(1).all(|s| {
                s.as_bytes()
                    .get(..2)
                    .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
            });
            if valid
                && !value.is_empty()
                && let Ok(decoded) = percent_encoding::percent_decode_str(value).decode_utf8()
            {
                return Some(decoded.into_owned());
            }
        } else if key.eq_ignore_ascii_case("filename") && plain.is_none() {
            plain = Some(value.trim_matches('"').to_owned());
        }
    }
    plain
}
fn absolute(path: &str) -> Result<std::path::PathBuf> {
    let mut dest = std::path::PathBuf::new();
    for component in std::env::current_dir()?.join(path).components() {
        if component == std::path::Component::ParentDir {
            dest.pop();
        } else {
            dest.push(component)
        }
    }
    Ok(dest)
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
    let name = suggested(header("content-disposition")).unwrap_or_else(|| id.into());
    let mime = match header("content-type") {
        "" => "application/octet-stream",
        s => s,
    }
    .to_owned();
    let mut dest = absolute(out.unwrap_or("."))?;
    if bulk || dest.is_dir() || out.is_some_and(|s| s.ends_with('/')) {
        let base = name
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        dest.push(clean(base))
    }
    if bulk && dest.exists() {
        println!("    Saved: {} (already there)", dest.display());
        return Ok(());
    }
    let dir = dest
        .parent()
        .ok_or_else(|| invalid("Invalid destination"))?;
    std::fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    let bytes = std::io::copy(&mut r.body_mut().as_reader().take(104857601), &mut f)?;
    if bytes > 104857600 {
        return Err(invalid("Media exceeds 100 MiB"));
    }
    f.persist_noclobber(&dest).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            invalid(format!(
                "{} already exists\nSuggestion: Choose another path with --out, or remove the file",
                dest.display()
            ))
        } else {
            Error::from(err.error)
        }
    })?;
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
        .filter(|s| !s.is_empty())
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
                if let Some(q) = a.pos.first().filter(|s| !s.is_empty()) {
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
                    .filter(|s| !s.is_empty())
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
            let mut total = 0;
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
                        .filter_map(|k| m[k].as_str().filter(|s| !s.is_empty()).map(String::from))
                        .collect::<Vec<_>>();
                    if let Some(n) = m["size"].as_u64() {
                        parts.push(size(n))
                    }
                    println!("    Media: {}", parts.join(", "));
                    if let Some(dir) = a.get("download-media") {
                        total += 1;
                        let dest = absolute(dir)?.join(filename(x));
                        if !text(m, "mimetype").is_empty() && dest.exists() {
                            println!("    Saved: {} (already there)", dest.display())
                        } else if let Err(e) = download(c, p, chat, id, Some(dir), true) {
                            println!(
                                "    Not saved: {}",
                                e.1.split("\nSuggestion: ").next().unwrap_or_default()
                            );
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
                    format!(
                        "{failed} of {total} media file(s) could not be saved\nSuggestion: See \"Not saved\" above for each one"
                    ),
                ));
            }
        }
        _ => return Err(invalid("Unknown operation")),
    }
    Ok(())
}

#[test]
#[ignore = "uses the pinned Bun source in the Docker development image"]
fn compare_bun_media_names() {
    let output=std::process::Command::new("bun").args(["-e",r#"
        import {mediaFileName} from "../src/plugins/whatsapp/records";
        const cases=[
          ["video","VIDEO/QuickTime; codecs=abc"],["video","video/3gpp"],
          ["image","image/jpeg"],["audio","audio/mp4"],["sticker","image/webp"],
          ["document","text/plain","..cafe\u0301 note"],["document","application/pdf","invoice.2026-03-01"],
          ["document","application/pdf","../invoice.pdf"],["document","application/zip","a:b*?"],
          ["document","application/octet-stream","...."],["audio","audio/ogg; codecs=opus"],
          ["image",undefined],["document","text/plain","hello.TXT"]
        ];
        console.log(JSON.stringify(cases.map(([kind,mimetype,fileName])=>{
            const media={type:kind,mimetype,fileName};
            const record={id:"a/b",at:1720000123,media};
            return [record,mediaFileName(record,{kind,mimetype,fileName})];
        })));
    "#]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<(Value, String)> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), 13);
    for (record, expected) in cases {
        assert_eq!(filename(&record), expected, "{record}")
    }
}
