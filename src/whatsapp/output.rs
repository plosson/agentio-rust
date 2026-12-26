use super::*;
use crate::{
    attachment::{file_error, mkdir},
    cli::paths::resolve as absolute,
};
use std::{collections::HashMap, path::PathBuf};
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
    let cleaned = s.trim_matches(|c: char| c == '.' || js_space(c));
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
fn timestamp(t: &Value) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp_millis((t.as_f64()? * 1000.) as i64)
}

fn when(t: &Value) -> String {
    timestamp(t)
        .filter(|_| t.as_f64() != Some(0.))
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .unwrap_or_else(|| "unknown".into())
}

pub fn filename(v: &Value) -> String {
    let m = &v["media"];
    let stamp = timestamp(&v["at"])
        .map(|d| d.format("%Y-%m-%d_%H-%M-%S").to_string())
        .unwrap_or_else(|| "unknown".into());
    let mime = text(m, "mimetype")
        .split(';')
        .next()
        .unwrap_or_default()
        .trim_matches(js_space)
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
        && let Some(s) = m["fileName"].as_str().filter(|s| !s.is_empty())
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
    let lower = header.to_ascii_lowercase();
    let values = |prefix: &'static str| {
        lower
            .match_indices(prefix)
            .map(move |(i, _)| &header[i + prefix.len()..])
    };
    if let Some(value) = values("filename*=utf-8''")
        .filter_map(|s| s.split(';').next())
        .find(|s| !s.is_empty())
    {
        let value = value.trim_matches(js_space);
        let valid = value.split('%').skip(1).all(|s| {
            s.as_bytes()
                .get(..2)
                .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
        });
        if valid && let Ok(decoded) = percent_encoding::percent_decode_str(value).decode_utf8() {
            return Some(decoded.into_owned());
        }
    }
    values("filename=").find_map(|s| {
        s.strip_prefix('"')
            .unwrap_or(s)
            .split(['"', ';'])
            .next()
            .filter(|s| !s.is_empty())
            .map(String::from)
    })
}

enum MediaOutcome {
    Saved {
        path: PathBuf,
        bytes: u64,
        mime: String,
    },
    Existing(PathBuf),
}

pub(super) fn download(c: &Client, p: &str, chat: &str, id: &str, out: Option<&str>) -> Result<()> {
    if let MediaOutcome::Saved { path, bytes, mime } = save_media(c, p, chat, id, out, false)? {
        println!(
            "Saved: {}\nType: {mime}\nSize: {}",
            path.display(),
            size(bytes)
        )
    }
    Ok(())
}

fn save_media(
    c: &Client,
    p: &str,
    chat: &str,
    id: &str,
    out: Option<&str>,
    bulk: bool,
) -> Result<MediaOutcome> {
    let mut r = c.request("POST", &format!("{p}/media"), json!({"chat":chat,"id":id}))?;
    let header = |k: &str| r.headers().get(k).and_then(|v| v.to_str().ok());
    let name = header("content-disposition")
        .and_then(suggested)
        .unwrap_or_default();
    let mime = header("content-type")
        .unwrap_or("application/octet-stream")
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
    let dir = dest
        .parent()
        .ok_or_else(|| invalid("Invalid destination"))?;
    // The hub may suggest an existing name after a transfer has started.
    // Finish reading even in that case so a broken stream is never counted
    // as a successful cache hit. Avoid staging data we already have.
    let write =
        |e| crate::services::body_disconnect(&e).unwrap_or_else(|| file_error(&dest, "write", e));
    let mut body = r.body_mut().as_reader();
    if bulk && dest.exists() {
        std::io::copy(&mut body, &mut std::io::sink()).map_err(write)?;
        return Ok(MediaOutcome::Existing(dest));
    }
    // Stage on the destination filesystem without creating output directories
    // until the complete response is available. The remote worker sets its
    // own size policy. Stream the response without buffering it in memory.
    let staging = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);
    let (_staging, mut f) =
        crate::attachment::stage_media(staging).map_err(|e| file_error(&dest, "open", e))?;
    let bytes = std::io::copy(&mut body, &mut f).map_err(write)?;
    mkdir(dir)?;
    if bulk && dest.exists() {
        return Ok(MediaOutcome::Existing(dest));
    }
    f.persist_noclobber(&dest).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            invalid(format!(
                "{} already exists\nSuggestion: Choose another path with --out, or remove the file",
                dest.display()
            ))
        } else {
            file_error(&dest, "open", err.error)
        }
    })?;
    Ok(MediaOutcome::Saved {
        path: dest,
        bytes,
        mime,
    })
}

fn save_chat_media<'a>(
    c: &Client,
    p: &str,
    chat: &str,
    msgs: &'a [Value],
    dir: &str,
) -> Result<HashMap<&'a str, Result<MediaOutcome>>> {
    let mut outcomes = HashMap::new();
    let root = absolute(dir)?;
    for x in msgs {
        if !x["media"].is_object() {
            continue;
        }
        let id = text(x, "id");
        if !text(&x["media"], "mimetype").is_empty() {
            let expected = root.join(filename(x));
            if expected.exists() {
                outcomes.insert(id, Ok(MediaOutcome::Existing(expected)));
                continue;
            }
        }
        // A later occurrence can retry a failed download. All rows use the final result.
        outcomes.insert(id, save_media(c, p, chat, id, Some(dir), true));
    }
    Ok(outcomes)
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
    if op == "send" {
        println!("Message sent");
    }
    if v.is_null() {
        let field = match op {
            "send" => "result.id",
            "read" => "result.chat",
            "contacts" => "contacts.length",
            "conversations" => "chats.length",
            _ => return Err(invalid("Unknown operation")),
        };
        return Err(js_missing_object(Some(v), field));
    }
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
                "ID: {}\nTo: {}\nDate: {}",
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
            let outcomes = if let Some(dir) = a.get("download-media") {
                save_chat_media(c, p, chat, msgs, dir)?
            } else {
                HashMap::new()
            };
            println!("Chat: {}\nID: {chat}", who(&v["chat"]));
            if msgs.is_empty() {
                println!("\nNo messages stored for this chat");
                return Ok(());
            }
            println!("Messages ({}), oldest first\n", msgs.len());
            let failed = outcomes.values().filter(|r| r.is_err()).count();
            let total = outcomes.len();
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
                }
                match outcomes.get(id) {
                    Some(Ok(MediaOutcome::Existing(path))) => {
                        println!("    Saved: {} (already there)", path.display())
                    }
                    Some(Ok(MediaOutcome::Saved { path, bytes, .. })) => {
                        println!("    Saved: {} ({})", path.display(), size(*bytes))
                    }
                    Some(Err(e)) => println!("    Not saved: {}", e.message()),
                    None => {}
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
          ["document","application/pdf","",0],["image","image/png",undefined,10.9876],
          ["video","video/mp4",undefined,-0.75],
          ["video","VIDEO/QuickTime; codecs=abc"],["video","video/3gpp"],
          ["image","image/jpeg"],["audio","audio/mp4"],["sticker","image/webp"],
          ["document","text/plain","..cafe\u0301 note"],["document","application/pdf","invoice.2026-03-01"],
          ["document","application/pdf","../invoice.pdf"],["document","application/zip","a:b*?"],
          ["document","application/octet-stream","...."],["audio","audio/ogg; codecs=opus"],
          ["image",undefined],["document","text/plain","hello.TXT"],
          ["document","\ufeffapplication/pdf","\ufeffnotes\ufeff"],["document","text/plain","\u0085file\u0085"]
        ];
        console.log(JSON.stringify(cases.map(([kind,mimetype,fileName,at=1720000123])=>{
            const media={type:kind,mimetype,fileName};
            const record={id:"a/b",at,media};
            return [record,mediaFileName(record,{kind,mimetype,fileName})];
        })));
    "#]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<(Value, String)> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), 18);
    for (record, expected) in cases {
        assert_eq!(filename(&record), expected, "{record}")
    }
}
