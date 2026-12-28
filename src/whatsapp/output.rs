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
    String::from_utf16_lossy(&cleaned.encode_utf16().take(200).collect::<Vec<_>>())
}
fn timestamp(t: &Value) -> Result<String> {
    let ms = provider_number(t) * 1000.;
    if ms.abs() <= dates::DATE_LIMIT_MS as f64
        && let Some(iso) = dates::iso_millis(ms as i64)
    {
        return Ok(iso);
    }
    Err(Error("UNKNOWN_ERROR", "Invalid Date".into()))
}

fn when(t: &Value) -> Result<String> {
    if !js_truthy(t) {
        return Ok("unknown".into());
    }
    Ok(timestamp(t)?.replace(".000Z", "Z"))
}

pub fn filename(v: &Value) -> String {
    media_name(v, &stamp(v).unwrap_or_else(|_| "unknown".into()))
}

fn stamp(v: &Value) -> Result<String> {
    let at = v
        .get("at")
        .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))?;
    Ok(timestamp(at)?[..19].replace('T', "_").replace(':', "-"))
}

fn media_name(v: &Value, stamp: &str) -> String {
    let m = &v["media"];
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
            .split('/')
            .nth(1)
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
fn size(bytes: &Value) -> String {
    let mut n = provider_number(bytes);
    if n.is_nan() || n < 1024. {
        return format!("{} B", js_label(bytes));
    }
    let mut i = 0;
    while n >= 1024. && i < 3 {
        n /= 1024.;
        i += 1
    }
    let value = if n >= 1e21 {
        decimal_string(n)
    } else {
        format!("{:.1}", (n * 10.).round() / 10.)
    };
    format!("{value} {}", ["B", "KB", "MB", "GB"][i])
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
            size(&bytes.into())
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
    let header = |k: &str| crate::services::response_header(r.headers(), k);
    let name = header("content-disposition")
        .as_deref()
        .and_then(suggested)
        .unwrap_or_default();
    let mime = header("content-type").unwrap_or_else(|| "application/octet-stream".into());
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
        if x.is_null() {
            return Err(js_missing_object(Some(x), "message.media"));
        }
        if !x["media"].is_object() {
            continue;
        }
        let id = text(x, "id");
        if !text(&x["media"], "mimetype").is_empty() {
            let expected = root.join(media_name(x, &stamp(x)?));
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

fn handle(v: &Value, fallback: &str) -> String {
    if v["phone"].is_null() {
        js_field(v, fallback)
    } else {
        js_label(&v["phone"])
    }
}
fn named(name: &Value, id: String) -> String {
    if js_truthy(name) {
        format!("{} ({id})", js_label(name))
    } else {
        id
    }
}
fn who(v: &Value) -> String {
    let mut name = named(&v["name"], handle(v, "id"));
    if js_truthy(&v["isGroup"]) {
        name.push_str(" [group]")
    }
    name
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Array(rows) => rows.is_empty(),
        Value::String(s) => s.is_empty(),
        _ => value["length"].as_f64() == Some(0.),
    }
}

fn length(value: &Value) -> String {
    match value {
        Value::Array(rows) => rows.len().to_string(),
        Value::String(s) => s.encode_utf16().count().to_string(),
        _ => js_field(value, "length"),
    }
}

fn rows(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| js_not_iterable(value))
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
    match op {
        "contacts" => {
            if empty(v) {
                if let Some(q) = a.pos.first().filter(|s| !s.is_empty()) {
                    println!("No known name matches \"{q}\"")
                } else {
                    println!("No names known yet")
                }
                return Ok(());
            }
            println!("Known names ({})\n", length(v));
            if let Some(s) = v.as_str() {
                // A JS string iterates by code point, even though its length
                // counts UTF-16 units. Each element lacks contact fields.
                for _ in s.chars() {
                    println!("undefined  undefined  undefined");
                }
                return Ok(());
            }
            for x in rows(v)? {
                if x.is_null() {
                    return Err(js_missing_object(Some(x), "contact.name"));
                }
                println!(
                    "{}  {}  {}",
                    js_field(x, "name"),
                    handle(x, "jid"),
                    js_field(x, "source")
                );
            }
        }
        "conversations" => {
            if empty(v) {
                println!("No conversations found");
                return Ok(());
            }
            println!("Conversations ({})\n", length(v));
            let chats = v.as_array().ok_or_else(|| Error("UNKNOWN_ERROR", r#"chats.forEach is not a function. (In 'chats.forEach((chat, i) => {
    console.log(`[${i + 1}] ${who(chat)}${chat.isGroup ? " [group]" : ""}${chat.unread ? ` - ${chat.unread} unread` : ""}`);
    console.log(`    ID: ${chat.id}`);
    if (chat.lastMessage !== void 0)
      console.log(`    > ${chat.lastMessage}`);
    console.log(`    Date: ${when(chat.lastMessageAt)}`);
    console.log("");
  })', 'chats.forEach' is undefined)"#.into()))?;
            for (i, x) in chats.iter().enumerate() {
                if x.is_null() {
                    return Err(js_missing_object(Some(x), "item.phone"));
                }
                let unread = if js_truthy(&x["unread"]) {
                    format!(" - {} unread", js_label(&x["unread"]))
                } else {
                    String::new()
                };
                println!(
                    "[{}] {}{unread}\n    ID: {}",
                    i + 1,
                    who(x),
                    js_field(x, "id")
                );
                if let Some(msg) = x.get("lastMessage") {
                    println!("    > {}", js_label(msg))
                }
                println!("    Date: {}\n", when(&x["lastMessageAt"])?)
            }
        }
        "send" => {
            println!("ID: {}", js_field(v, "id"));
            println!("To: {}", named(&v["toName"], js_field(v, "to")));
            println!("Date: {}", when(&v["timestamp"])?);
        }
        "read" => {
            // With downloads, the client visits all media before it prints
            // the chat. Without them, the chat precedes message validation.
            let dir = a.get("download-media");
            let chat = v.get("chat").filter(|c| !c.is_null()).ok_or_else(|| {
                js_missing_object(
                    v.get("chat"),
                    if dir.is_some() {
                        "result.chat.id"
                    } else {
                        "item.phone"
                    },
                )
            })?;
            let messages = |expression| {
                v.get("messages")
                    .filter(|m| !m.is_null())
                    .ok_or_else(|| js_missing_object(v.get("messages"), expression))
            };
            let outcomes = if let Some(dir) = dir {
                let list = messages("message of messages")?;
                let media = if list.is_string() {
                    &[][..]
                } else {
                    rows(list)?
                };
                save_chat_media(c, p, text(chat, "id"), media, dir)?
            } else {
                HashMap::new()
            };
            println!("Chat: {}\nID: {}", who(chat), js_field(chat, "id"));
            let msgs = messages("result.messages.length")?;
            if empty(msgs) {
                println!("\nNo messages stored for this chat");
                return Ok(());
            }
            println!("Messages ({}), oldest first\n", length(msgs));
            // A string element inherits String.at, which is not a timestamp.
            if msgs.is_string() {
                return Err(Error("UNKNOWN_ERROR", "Invalid Date".into()));
            }
            let failed = outcomes.values().filter(|r| r.is_err()).count();
            let total = outcomes.len();
            for x in rows(msgs)? {
                if x.is_null() {
                    return Err(js_missing_object(Some(x), "message.fromMe"));
                }
                let id = text(x, "id");
                let from = if js_truthy(&x["fromMe"]) {
                    "me".into()
                } else {
                    named(&x["senderName"], js_field(x, "sender"))
                };
                println!(
                    "[{}] {from}: {}\n    ID: {}",
                    when(&x["at"])?,
                    js_field(x, "text"),
                    js_field(x, "id")
                );
                let m = &x["media"];
                if js_truthy(m) {
                    let mut parts = ["type", "fileName", "mimetype"]
                        .iter()
                        .filter(|k| js_truthy(&m[**k]))
                        .map(|k| js_label(&m[*k]))
                        .collect::<Vec<_>>();
                    if let Some(n) = m.get("size") {
                        parts.push(size(n))
                    }
                    println!("    Media: {}", parts.join(", "));
                }
                match outcomes.get(id) {
                    Some(Ok(MediaOutcome::Existing(path))) => {
                        println!("    Saved: {} (already there)", path.display())
                    }
                    Some(Ok(MediaOutcome::Saved { path, bytes, .. })) => {
                        println!("    Saved: {} ({})", path.display(), size(&(*bytes).into()))
                    }
                    Some(Err(e)) => println!("    Not saved: {}", e.message()),
                    None => {}
                }
            }
            if provider_number(&v["receiptsSent"]) > 0. {
                eprintln!(
                    "\nMarked {} message(s) as read",
                    js_label(&v["receiptsSent"])
                )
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
          ["image","image/png/extra"],["document","application/pdf/extra","report"],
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
    assert_eq!(cases.len(), 20);
    for (record, expected) in cases {
        assert_eq!(filename(&record), expected, "{record}")
    }
}
