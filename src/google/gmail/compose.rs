use super::*;
use num_bigint::BigUint;

fn clean(s: &str) -> Result<&str> {
    if s.contains(['\n', '\r', '\0']) {
        return Err(invalid("Invalid mail header"));
    }
    Ok(s)
}
fn mime_file(path: &str, inline: Option<&str>) -> Result<String> {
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
    let data = fs::read(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error("NOT_FOUND", format!("Attachment not found: {path}"))
        } else {
            Error(
                "API_ERROR",
                format!("Failed to read attachment {path}: {e}"),
            )
        }
    })?;
    let encoded = STANDARD.encode(data);
    Ok(format!(
        "Content-Type: {mime}; name=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n{disp}; filename=\"{name}\"\r\n\r\n{encoded}"
    ))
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
    let mut thread = a.get("reply-to").unwrap_or_default().to_owned();
    let reply = !thread.is_empty();
    let draft = a.pos.first();
    if let Some(id) = draft {
        let d = client
            .request(
                "GET",
                &format!("/drafts/{}?format=metadata", enc(id)),
                Value::Null,
            )
            .map_err(|e| draft_error(id, "read", e))?;
        if !reply {
            validate_headers(&d["message"]).map_err(context_error)?;
            thread = text(&d["message"], "threadId").into();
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
                if !value.trim().is_empty() {
                    extra.push(format!("{name}: {}", clean(value.trim())?));
                }
            }
        }
    }
    let profile = client.request("GET", "/profile", Value::Null)?;
    let from = clean(
        profile["emailAddress"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("me"),
    )?;
    if reply {
        let t = client.request("GET", &format!("/threads/{}", enc(&thread)), Value::Null)?;
        let last = reply_message(&t, &thread)?;
        if to.is_empty() {
            let target = header(last, "reply-to");
            to.push(
                if target.is_empty() {
                    header(last, "from")
                } else {
                    target
                }
                .into(),
            );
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
        let id = header(last, "message-id");
        if !id.is_empty() {
            extra.push(format!("In-Reply-To: {}", clean(id)?));
            let references = clean(header(last, "references"))?;
            extra.push(if references.is_empty() {
                format!("References: {id}")
            } else {
                format!("References: {references} {id}")
            });
        }
    }
    if to.is_empty() || to.iter().any(|v| v.trim().is_empty()) || subject.is_empty() {
        return Err(invalid(
            "Recipient and subject are required unless replying",
        ));
    }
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
    let kind = if a.has("html") { "html" } else { "plain" };
    let mut content = format!("Content-Type: text/{kind}; charset=utf-8\r\n\r\n{body}");
    let mut regular: Vec<_> = labels::flags(a, "attachment")
        .iter()
        .map(|path| (path.as_str(), None))
        .collect();
    let mut inline = Vec::new();
    for spec in labels::flags(a, "inline") {
        let (cid, path) = spec
            .split_once(':')
            .ok_or_else(|| invalid("Expected cid:path"))?;
        // Bun groups attachments by the presence of a nonempty content ID.
        if cid.is_empty() {
            regular.push((path, None));
        } else {
            inline.push((path, Some(cid)));
        }
    }
    for (subtype, files) in [("related", inline), ("mixed", regular)] {
        if files.is_empty() {
            continue;
        }
        let boundary = crate::crypto::random_key();
        let mut parts = vec![content];
        for (path, cid) in files {
            parts.push(mime_file(path, cid)?);
        }
        let sep = format!("\r\n--{boundary}\r\n");
        content = format!(
            "Content-Type: multipart/{subtype}; boundary=\"{boundary}\"\r\n{sep}{}\r\n--{boundary}--",
            parts.join(&sep)
        );
    }
    if content.starts_with("Content-Type: multipart/") {
        headers.push("MIME-Version: 1.0".into());
    }
    headers.push(content);
    let mut msg = json!({"raw":URL64.encode(headers.join("\r\n"))});
    if !thread.is_empty() {
        msg["threadId"] = thread.as_str().into();
    }
    if op == "send" {
        let res = client
            .request("POST", "/messages/send", msg)
            .map_err(|e| mail_error(e, None, "Failed to send email"))?;
        message_ids(&res).map_err(|e| mail_error(e, None, "Failed to send email"))?;
        println!(
            "Message sent\nID: {}\nThread: {}",
            text(&res, "id"),
            text(&res, "threadId")
        );
    } else {
        let res = if let Some(id) = draft {
            client
                .request(
                    "PUT",
                    &format!("/drafts/{}", enc(id)),
                    json!({"message":msg}),
                )
                .map_err(|e| draft_error(id, "update", e))?
        } else {
            client
                .request("POST", "/drafts", json!({"message":msg}))
                .map_err(|e| mail_error(e, None, "Failed to create draft"))?
        };
        require_id(&res).map_err(|e| match draft {
            Some(id) => draft_error(id, "update", e),
            None => mail_error(e, None, "Failed to create draft"),
        })?;
        let id = text(&res, "id");
        let mid = text(&res["message"], "id");
        let tid = res["message"]["threadId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&thread);
        let in_conversation = if draft.is_some() && !reply && !tid.is_empty() {
            let t = client.request(
                "GET",
                &format!("/threads/{}?format=minimal", enc(tid)),
                Value::Null,
            )?;
            thread_has_mail(&t)?
        } else {
            reply
        };
        println!(
            "Draft {}\nDraft ID: {id}\nMessage ID: {mid}\nThread ID: {tid}",
            if draft.is_some() {
                "updated"
            } else {
                "created"
            }
        );
        if tid.bytes().all(|b| b.is_ascii_hexdigit())
            && let Some(number) = BigUint::parse_bytes(tid.as_bytes(), 16)
        {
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
