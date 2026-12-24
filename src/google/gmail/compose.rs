use super::*;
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
    let mime = match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "html" => "text/html",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    };
    let disp = if let Some(cid) = inline {
        if !mime.starts_with("image/") || cid.is_empty() || cid.contains(['<', '>']) {
            return Err(invalid(
                "Inline attachments require a content ID and PNG, JPEG or GIF image",
            ));
        }
        format!(
            "Content-ID: <{}>\r\nContent-Disposition: inline",
            clean(cid)?
        )
    } else {
        "Content-Disposition: attachment".into()
    };
    let raw = STANDARD.encode(fs::read(path)?);
    let wrapped = raw
        .as_bytes()
        .chunks(76)
        .map(|s| std::str::from_utf8(s).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n");
    Ok(format!(
        "Content-Type: {mime}; name=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n{disp}; filename=\"{name}\"\r\n\r\n{wrapped}"
    ))
}
fn web_id(s: &str) -> String {
    let alphabet = b"BCDFGHJKLMNPQRSTVWXZbcdfghjklmnpqrstvwxz";
    let mut digits = vec![0usize];
    for c in STANDARD.encode(s).trim_end_matches('=').bytes() {
        let mut carry = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            .iter()
            .position(|v| *v == c)
            .unwrap();
        for n in &mut digits {
            let value = *n * 64 + carry;
            *n = value % alphabet.len();
            carry = value / alphabet.len();
        }
        while carry > 0 {
            digits.push(carry % alphabet.len());
            carry /= alphabet.len();
        }
    }
    digits.iter().rev().map(|d| alphabet[*d] as char).collect()
}
fn field(a: &Args, spec: &Value, key: &str) -> Result<String> {
    if let Some(path) = a.get(&format!("{key}-file")) {
        if a.has(key) {
            return Err(invalid(format!("Pass either --{key} or --{key}-file")));
        }
        let s = fs::read_to_string(path)?;
        return Ok(if key == "subject" {
            s.trim_end().into()
        } else {
            s
        });
    }
    Ok(a.get(key).unwrap_or_else(|| text(spec, key)).into())
}
pub(super) fn run(client: &Client, a: &Args, op: &str) -> Result<()> {
    let spec = if let Some(path) = a.get("spec") {
        serde_json::from_slice::<Value>(&fs::read(path)?)
            .map_err(|_| invalid("Invalid compose specification"))?
    } else {
        json!({})
    };
    let values = |key: &str| -> Result<Vec<String>> {
        if let Some(v) = a.flags.get(key) {
            return Ok(v.clone());
        }
        let field = &spec[if key == "attachment" {
            "attachments"
        } else {
            key
        }];
        if field.is_null() {
            return Ok(vec![]);
        }
        field
            .as_array()
            .ok_or_else(|| invalid(format!("Expected {key} array")))?
            .iter()
            .map(|s| {
                s.as_str()
                    .map(String::from)
                    .ok_or_else(|| invalid("Expected string"))
            })
            .collect()
    };
    let mut to = values("to")?;
    let cc = values("cc")?;
    let bcc = values("bcc")?;
    let mut subject = field(a, &spec, "subject")?;
    if subject.chars().count() > 500
        || subject.contains("<<")
        || subject.split_whitespace().any(|w| w == "EOF")
        || subject.to_lowercase().contains("agentio gmail")
    {
        return Err(invalid("Invalid subject"));
    }
    clean(&subject)?;
    let mut body = field(a, &spec, "body")?;
    if (body.is_empty() || body == "-") && !a.has("body-file") && !std::io::stdin().is_terminal() {
        body = std::io::read_to_string(std::io::stdin())?.trim().into();
    }
    if body.is_empty() {
        return Err(invalid(
            "Body is required. Use --body, --body-file, --spec, or pipe via stdin.",
        ));
    }
    let mut extra = vec![];
    let mut thread = a
        .get("reply-to")
        .or_else(|| spec["replyTo"].as_str())
        .unwrap_or_default()
        .to_owned();
    let draft = a.pos.first();
    if !thread.is_empty() {
        let t = client.get(&format!("/threads/{}?format=metadata", enc(&thread)))?;
        let last = items(&t, "messages")
            .iter()
            .rev()
            .find(|m| !items(m, "labelIds").iter().any(|l| l == "DRAFT"))
            .ok_or_else(|| invalid("No messages to reply to"))?;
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
            subject = if s.starts_with("Re:") {
                s.into()
            } else {
                format!("Re: {s}")
            };
        }
        let id = header(last, "message-id");
        if !id.is_empty() {
            extra.push(format!("In-Reply-To: {}", clean(id)?));
            extra.push(format!(
                "References: {}",
                format!("{} {id}", clean(header(last, "references"))?).trim()
            ));
        }
    } else if let Some(id) = draft {
        let d = client.get(&format!("/drafts/{}?format=metadata", enc(id)))?;
        thread = text(&d["message"], "threadId").into();
        for name in ["In-Reply-To", "References"] {
            let v = header(&d["message"], name);
            if !v.is_empty() {
                extra.push(format!("{name}: {}", clean(v)?));
            }
        }
    }
    if to.is_empty() || to.iter().any(|v| v.trim().is_empty()) || subject.is_empty() {
        return Err(invalid(
            "Recipient and subject are required unless replying",
        ));
    }
    let profile = client.get("/profile")?;
    let from = clean(text(&profile, "emailAddress"))?;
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
    let kind = if a.has("html") || spec["html"] == true {
        "html"
    } else {
        "plain"
    };
    let mut content = format!("Content-Type: text/{kind}; charset=utf-8\r\n\r\n{body}");
    for (subtype, files) in [
        ("related", values("inline")?),
        ("mixed", values("attachment")?),
    ] {
        if files.is_empty() {
            continue;
        }
        let boundary = crate::crypto::random_key();
        let mut parts = vec![content];
        for file in files {
            let part = if subtype == "related" {
                let (cid, path) = file
                    .split_once(':')
                    .ok_or_else(|| invalid("Expected cid:path"))?;
                mime_file(path, Some(cid))?
            } else {
                mime_file(&file, None)?
            };
            parts.push(part);
        }
        let sep = format!("\r\n--{boundary}\r\n");
        content = format!(
            "Content-Type: multipart/{subtype}; boundary=\"{boundary}\"\r\n{sep}{}\r\n--{boundary}--",
            parts.join(&sep)
        );
    }
    headers.push("MIME-Version: 1.0".into());
    headers.push(content);
    let mut msg = json!({"raw":URL64.encode(headers.join("\r\n"))});
    if !thread.is_empty() {
        msg["threadId"] = thread.into();
    }
    if op == "send" {
        let res = client.call("POST", "/messages/send", msg)?;
        println!(
            "Message sent\nID: {}\nThread: {}",
            text(&res, "id"),
            text(&res, "threadId")
        );
    } else {
        let res = if let Some(id) = draft {
            client.call(
                "PUT",
                &format!("/drafts/{}", enc(id)),
                json!({"message":msg}),
            )?
        } else {
            client.call("POST", "/drafts", json!({"message":msg}))?
        };
        let id = text(&res, "id");
        let mid = text(&res["message"], "id");
        let tid = text(&res["message"], "threadId");
        println!(
            "Draft {}\nDraft ID: {id}\nMessage ID: {mid}\nThread ID: {tid}",
            if draft.is_some() {
                "updated"
            } else {
                "created"
            }
        );
        if let Ok(number) = u64::from_str_radix(tid, 16) {
            let base = format!(
                "https://mail.google.com/mail/u/?authuser={}#drafts",
                enc(from)
            );
            if a.has("reply-to") || spec["replyTo"].is_string() {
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
