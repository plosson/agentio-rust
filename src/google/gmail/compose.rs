use super::*;
use base64::write::EncoderWriter;
use num_bigint::BigUint;
use std::io::{self, Write};

fn clean(s: &str) -> Result<&str> {
    if s.contains(['\n', '\r', '\0']) {
        return Err(invalid("Invalid mail header"));
    }
    Ok(s)
}
// Gmail may return long References fields folded over multiple lines.
// A continuation must begin with a space or tab, never a new header.
fn threading_value(value: &str) -> Result<&str> {
    for (i, line) in value.split("\r\n").enumerate() {
        if i > 0 && !line.starts_with([' ', '\t']) {
            return Err(invalid("Invalid mail header"));
        }
        clean(line)?;
    }
    Ok(value)
}

fn mime_file(out: &mut impl Write, path: &str, inline: Option<&str>) -> Result<()> {
    let failure = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::IsADirectory | io::ErrorKind::NotADirectory => {
            Error("NOT_FOUND", format!("Attachment not found: {path}"))
        }
        _ => Error(
            "API_ERROR",
            format!("Failed to read attachment {path}: {e}"),
        ),
    };
    let mut file = fs::File::open(path).map_err(failure)?;
    if file.metadata().map_err(failure)?.is_dir() {
        return Err(failure(io::ErrorKind::IsADirectory.into()));
    }
    let name = clean(
        Path::new(path)
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| invalid("Invalid attachment name"))?,
    )?
    .replace(['"', '\\'], "_");
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "txt" => "text/plain",
        "html" => "text/html",
        "css" => "text/css",
        "js" => "application/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "tar" => "application/x-tar",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "wav" => "audio/wav",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    };
    let disp = if let Some(cid) = inline {
        if cid.contains(['<', '>']) {
            return Err(invalid("Invalid inline content ID"));
        }
        format!(
            "Content-ID: <{}>\r\nContent-Disposition: inline",
            clean(cid)?
        )
    } else {
        "Content-Disposition: attachment".into()
    };
    write!(
        out,
        "Content-Type: {mime}; name=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n{disp}; filename=\"{name}\"\r\n\r\n"
    )?;
    // Buffer the inner encoder's blocks so partial writes by the outer
    // encoder cannot surface as a zero-byte write during io::copy.
    let mut encoded = EncoderWriter::new(io::BufWriter::new(out), &STANDARD);
    io::copy(&mut file, &mut encoded).map_err(failure)?;
    encoded.finish()?.flush()?;
    Ok(())
}

// Encode each part directly into the Gmail API's base64url message.
// File data needs standard base64 inside MIME, including final padding.
fn encode_message(a: &Args, headers: &[String], body: &str) -> Result<String> {
    let mut regular: Vec<_> = labels::flags(a, "attachment")
        .iter()
        .map(|path| (path.as_str(), None))
        .collect();
    let mut inline = Vec::new();
    for spec in labels::flags(a, "inline") {
        let (cid, path) = spec
            .split_once(':')
            .ok_or_else(|| invalid("Expected cid:path"))?;
        if cid.is_empty() {
            regular.push((path, None));
        } else {
            inline.push((path, Some(cid)));
        }
    }

    let mut out = EncoderWriter::new(Vec::new(), &URL64);
    for header in headers {
        write!(out, "{header}\r\n")?;
    }
    if !regular.is_empty() || !inline.is_empty() {
        out.write_all(b"MIME-Version: 1.0\r\n")?;
    }
    let mut layers = Vec::new();
    for (subtype, files) in [("mixed", regular), ("related", inline)] {
        if !files.is_empty() {
            let boundary = crate::crypto::random_key();
            write!(
                out,
                "Content-Type: multipart/{subtype}; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n"
            )?;
            layers.push((boundary, files));
        }
    }
    let kind = if a.has("html") { "html" } else { "plain" };
    write!(
        out,
        "Content-Type: text/{kind}; charset=utf-8\r\n\r\n{body}"
    )?;
    for (boundary, files) in layers.into_iter().rev() {
        for (path, cid) in files {
            write!(out, "\r\n--{boundary}\r\n")?;
            mime_file(&mut out, path, cid)?;
        }
        write!(out, "\r\n--{boundary}--")?;
    }
    Ok(String::from_utf8(out.finish()?).expect("base64url is ASCII"))
}

fn web_id(s: &str) -> String {
    let alphabet = b"BCDFGHJKLMNPQRSTVWXZbcdfghjklmnpqrstvwxz";
    // Gmail converts unpadded base64 digits to base 40. Retain the zero
    // bits in the last base64 digit when the input ends in a partial group.
    let padding = (6 - (s.len() * 8) % 6) % 6;
    let value = BigUint::from_bytes_be(s.as_bytes()) << padding;
    value
        .to_radix_be(40)
        .into_iter()
        .map(|d| alphabet[d as usize] as char)
        .collect()
}
fn draft_error(id: &str, action: &str, Error(_, msg): Error) -> Error {
    if msg.contains("404") || msg.to_ascii_lowercase().contains("not found") {
        Error(
            "NOT_FOUND",
            format!(
                "Draft not found: {id}\nSuggestion: Check the draft ID (use the ID returned when the draft was created)."
            ),
        )
    } else {
        Error("API_ERROR", format!("Failed to {action} draft: {msg}"))
    }
}
// Reply context is resolved before Gmail's send/create error wrapper.
fn context_error(Error(_, message): Error) -> Error {
    Error("UNKNOWN_ERROR", message)
}

// These SDK reads are outside Bun's send and draft error handlers.
// Keep local credential errors distinct from errors returned by Gmail.
fn lookup_error(error: Error) -> Error {
    match error.0 {
        "NETWORK_ERROR" | "API_ERROR" | "NOT_FOUND" => context_error(error),
        _ => error,
    }
}

fn is_mail(m: &Value) -> Result<bool> {
    if m.is_null() {
        return Err(js_missing_object(Some(m), "m.labelIds"));
    }
    match &m["labelIds"] {
        Value::Null => Ok(true),
        Value::String(s) => Ok(!s.contains("DRAFT")),
        Value::Array(labels) => Ok(!labels.iter().any(|label| label == "DRAFT")),
        _ => Err(context_error(response::invalid_method(
            "m.labelIds?.includes",
            r#""DRAFT""#,
        ))),
    }
}

// After a draft update the link only needs to know whether any real
// message exists. Unlike reply selection, this stops at the first match.
fn thread_has_mail(t: &Value) -> Result<bool> {
    const MESSAGES: &str = r#"(await this.gmail.users.threads.get({ userId: "me", id: threadId, format: "minimal" })).data.messages"#;
    if t.is_null() {
        return Err(js_missing_object(Some(t), MESSAGES));
    }
    if !js_truthy(&t["messages"]) {
        return Ok(false);
    }
    let rows = t["messages"].as_array().ok_or_else(|| {
        context_error(response::invalid_method(
            &format!("({MESSAGES} || []).some"),
            r#"(m) => !m.labelIds?.includes("DRAFT")"#,
        ))
    })?;
    for m in rows {
        if is_mail(m)? {
            return Ok(true);
        }
    }
    Ok(false)
}

// The SDK expands the thread parameter as a URI template before the
// output formatter converts the same value to a JavaScript string.
fn thread_path(id: &Value) -> String {
    match id {
        Value::Array(values) => values
            .iter()
            .filter(|v| !v.is_null())
            .map(|v| enc(&js_label(v)))
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, v)| !v.is_null())
            .flat_map(|(k, v)| [enc(k), enc(&js_label(v))])
            .collect::<Vec<_>>()
            .join(","),
        _ => enc(&js_label(id)),
    }
}

fn reply_message<'a>(t: &'a Value, thread: &str) -> Result<&'a Value> {
    if t.is_null() {
        return Err(js_missing_object(
            Some(t),
            r#"(await this.gmail.users.threads.get({
      userId: "me",
      id: threadId
    })).data.messages"#,
        ));
    }
    let messages = &t["messages"];
    if !js_truthy(messages)
        || messages.as_array().is_some_and(Vec::is_empty)
        || messages["length"] == 0
    {
        return Err(Error("NOT_FOUND", format!("Thread not found: {thread}")));
    }
    let rows = messages.as_array().ok_or_else(|| {
        context_error(response::invalid_method(
            "messages.filter",
            r#"(m) => !m.labelIds?.includes("DRAFT")"#,
        ))
    })?;
    // Array.filter inspects every row, even when the last one is valid.
    let mut last = None;
    for m in rows {
        if is_mail(m)? {
            last = Some(m)
        }
    }
    let last=last.ok_or_else(|| invalid(format!("Thread {thread} holds only drafts; there is no message to reply to\nSuggestion: Pass --reply-to with the thread ID of a sent or received message.")))?;
    validate_headers(last).map_err(context_error)?;
    if header_value(last, "subject").is_some_and(|v| !v.is_string()) {
        return Err(context_error(response::invalid_method(
            "headers.subject?.startsWith",
            r#""Re:""#,
        )));
    }
    Ok(last)
}
pub(super) fn run(client: &Client, a: &Args, op: &str) -> Result<()> {
    let mut to = labels::flags(a, "to").to_vec();
    let cc = labels::flags(a, "cc").to_vec();
    let bcc = labels::flags(a, "bcc").to_vec();
    let mut subject = a.get("subject").unwrap_or_default().to_owned();
    let body = a
        .get("body")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("Body is required"))?;
    let mut extra = vec![];
    let thread = a.get("reply-to").unwrap_or_default();
    let mut thread_id = Value::String(thread.to_owned());
    let reply = !thread.is_empty();
    let draft = a.pos.first();
    if let Some(id) = draft {
        let d = View::Draft
            .get(client, &format!("/drafts/{}?format=metadata", enc(id)))
            .map_err(|e| draft_error(id, "read", e))?;
        const MESSAGE: &str = r#"(await this.gmail.users.drafts.get({
        userId: "me",
        id: draftId,
        format: "metadata"
      })).data.message"#;
        response::present(&d, MESSAGE).map_err(|e| draft_error(id, "read", e))?;
        if !reply {
            validate_headers(&d["message"]).map_err(context_error)?;
            if js_truthy(&d["message"]["threadId"]) {
                thread_id = d["message"]["threadId"].clone();
            }
            for name in ["In-Reply-To", "References"] {
                if header_value(&d["message"], name).is_some_and(|v| !v.is_string()) {
                    return Err(context_error(response::invalid_method(
                        "parsed[key]?.replace",
                        r#"/[\r\n]+/g, " ""#,
                    )));
                }
                let value = header(&d["message"], name)
                    .split(['\r', '\n'])
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let value = value.trim_matches(js_space);
                if !value.is_empty() {
                    extra.push(format!("{name}: {}", clean(value)?));
                }
            }
        }
    }
    // Bun fetches the sender before entering the send/draft API error
    // handler. A failed lookup must stop composition before any write.
    let profile = client
        .get_fields("/profile", &["emailAddress"])
        .map_err(lookup_error)?;
    if profile.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating 'profile.data.emailAddress')".into(),
        ));
    }
    if reply {
        let t = View::Reply
            .get(client, &format!("/threads/{}", enc(thread)))
            .map_err(lookup_error)?;
        let last = reply_message(&t, thread)?;
        if to.is_empty() {
            let target = header_value(last, "reply-to").or_else(|| header_value(last, "from"));
            to.push(target.map(js_label).unwrap_or_default());
        }
        if subject.is_empty() {
            let s = header(last, "subject");
            subject = if s.is_empty() {
                "Re: (no subject)".into()
            } else if s.starts_with("Re:") {
                s.into()
            } else {
                format!("Re: {s}")
            };
        }
        if let Some(message_id) = header_value(last, "message-id") {
            let id = js_label(message_id);
            extra.push(format!("In-Reply-To: {}", threading_value(&id)?));
            let references = match header_value(last, "references") {
                Some(prior) => format!("{} {id}", js_label(prior)),
                None => id,
            };
            extra.push(format!("References: {}", threading_value(&references)?));
        }
    }
    let sender = if js_truthy(&profile["emailAddress"]) {
        interpolate_field(&profile, "emailAddress")?
    } else {
        "me".into()
    };
    let from = clean(&sender)?;
    let mut headers = vec![format!("From: {from}")];
    for (name, list) in [("To", to), ("Cc", cc), ("Bcc", bcc)] {
        if !list.is_empty() {
            headers.push(format!("{name}: {}", clean(&list.join(", "))?));
        }
    }
    clean(&subject)?;
    if !subject.is_ascii() {
        subject = format!("=?UTF-8?B?{}?=", STANDARD.encode(subject));
    }
    headers.push(format!("Subject: {subject}"));
    headers.extend(extra);
    let mut msg = json!({});
    msg["raw"] = encode_message(a, &headers, body)?.into();
    if js_truthy(&thread_id) {
        msg["threadId"] = thread_id.clone();
    }
    if op == "send" {
        let res = client
            .request_decoded(
                "POST",
                "/messages/send",
                msg,
                SdkFields::Object(&["id", "threadId"]),
            )
            .map_err(|(_, _, e)| mail_error(e, None, "Failed to send email"))?;
        response::present(&res, "response.data.id")
            .and_then(|_| message_ids(&res))
            .map_err(|e| mail_error(e, None, "Failed to send email"))?;
        println!("Message sent");
        println!("ID: {}", interpolate_field(&res, "id")?);
        println!("Thread: {}", interpolate_field(&res, "threadId")?);
    } else {
        let (method, path) = match draft {
            Some(id) => ("PUT", format!("/drafts/{}", enc(id))),
            None => ("POST", "/drafts".into()),
        };
        let failed = |e| match draft {
            Some(id) => draft_error(id, "update", e),
            None => mail_error(e, None, "Failed to create draft"),
        };
        let mut payload = json!({});
        payload["message"] = msg;
        let res = client
            .request_decoded(method, &path, payload, SdkFields::Gmail(View::DraftReceipt))
            .map_err(|(_, _, e)| failed(e))?;
        response::present(&res, "response.data.id")
            .and_then(|_| require_id(&res))
            .map_err(failed)?;
        let message = &res["message"];
        let tid = if js_truthy(&message["threadId"]) {
            &message["threadId"]
        } else {
            &thread_id
        };
        let in_conversation = if draft.is_some() && !reply && js_truthy(tid) {
            let t = View::ThreadLabels
                .get(client, &format!("/threads/{}?format=minimal", thread_path(tid)))
                .map_err(lookup_error)?;
            thread_has_mail(&t)?
        } else {
            reply
        };
        // Emit each receipt line before converting the next field. A
        // malformed link must not hide an already confirmed draft ID.
        println!("Draft {}", if draft.is_some() { "updated" } else { "created" });
        let id = interpolate_field(&res, "id")?;
        println!("Draft ID: {id}");
        let mid = if js_truthy(&message["id"]) {
            interpolate_field(message, "id")?
        } else {
            "".into()
        };
        println!("Message ID: {mid}");
        check_interpolation(tid)?;
        let has_thread = js_truthy(tid);
        let tid = js_label(tid);
        println!("Thread ID: {tid}");
        if has_thread {
            let number = tid
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
                .then(|| BigUint::parse_bytes(tid.as_bytes(), 16))
                .flatten()
                .ok_or_else(|| Error("UNKNOWN_ERROR", format!("Not a Gmail thread ID: {tid}")))?;
            let base = format!(
                "https://mail.google.com/mail/u/?authuser={}#drafts",
                enc(from)
            );
            if in_conversation {
                println!("Link: {base}/{}", web_id(&format!("f:{number}")));
            } else {
                println!(
                    "Link: {base}?compose={}",
                    web_id(&format!("f:{number}+msg-a:{id}"))
                );
            }
        }
        if draft.is_some() {
            println!(
                "Note: Gmail does not refresh open tabs. Close any compose window open on this draft (it can save its older content back) and reload Gmail."
            );
        }
    }
    Ok(())
}

#[test]
fn threading_headers_only_allow_folded_continuations() {
    let value = "<first>\r\n <second>\r\n\t<third>";
    assert_eq!(threading_value(value).unwrap(), value);
    for invalid in [
        "<first>\n next",
        "<first>\r next",
        "<first>\r\n",
        "<first>\r\nBcc: other@example.org",
        "<first>\r\n \0",
    ] {
        assert!(threading_value(invalid).is_err());
    }
}
