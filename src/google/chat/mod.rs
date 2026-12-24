use super::*;
use std::{fs, io::IsTerminal, path::Path};
mod attachments;
mod directory;
const SPACE_HINT: &str = "Check that the space ID is valid and OAuth token is not expired";
fn api_error((status, Error(_, msg)): (u16, Error), op: &str, hint: &str) -> Error {
    let (code, message) = match status {
        401 => ("AUTH_FAILED", "OAuth token expired or invalid"),
        403 => (
            "PERMISSION_DENIED",
            "Bot lacks permission for this operation",
        ),
        404 => ("NOT_FOUND", "Space or message not found"),
        429 => (
            "RATE_LIMITED",
            "Rate limit exceeded, please try again later",
        ),
        _ => ("API_ERROR", msg.as_str()),
    };
    Error(
        code,
        format!("Failed to {op}: {message}\nSuggestion: {hint}"),
    )
}
fn pages(
    api: &Client,
    path: &str,
    key: &str,
    mut params: Vec<(&str, String)>,
    limit: usize,
    maximum: usize,
) -> Result<(Vec<Value>, bool)> {
    let mut rows = vec![];
    let mut token = String::new();
    let mut seen = std::collections::HashSet::new();
    let len = params.len();
    while rows.len() < limit {
        params.truncate(len);
        params.push(("pageSize", (limit - rows.len()).min(maximum).to_string()));
        if !token.is_empty() {
            params.push(("pageToken", token.clone()))
        }
        let (op, hint) = match key {
            "spaces" => (
                "list spaces",
                "Check that OAuth token is valid and has Chat scope",
            ),
            "memberships" => ("list members", SPACE_HINT),
            _ => ("list messages", SPACE_HINT),
        };
        let v = api
            .request_with_status("GET", &query(path, &params), Value::Null)
            .map_err(|e| api_error(e, op, hint))?;
        rows.extend_from_slice(items(&v, key));
        token = text(&v, "nextPageToken").to_owned();
        if token.is_empty() {
            break;
        }
        if !seen.insert(token.clone()) {
            return Err(config("Repeated page token"));
        }
    }
    rows.truncate(limit);
    Ok((rows, !token.is_empty()))
}
fn space(api: &Client, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let name = if let Some(value) = trimmed.strip_prefix("spaces/") {
        let id = value.trim_end_matches('/');
        if id.is_empty() || id.contains('/') {
            return Err(invalid(format!(
                "Invalid space: \"{raw}\"\nSuggestion: Pass a space ID (\"AAAA1234\"), its resource name (\"spaces/AAAA1234\") or a display name"
            )));
        }
        id
    } else {
        trimmed
    };
    if !matches!(name, "." | "..")
        && api
            .request("GET", &format!("/spaces/{}", enc(name)), Value::Null)
            .is_ok_and(|v| !text(&v, "name").is_empty())
    {
        return Ok(name.to_owned());
    }
    let (list, _) = pages(api, "/spaces", "spaces", vec![], usize::MAX, 100)?;
    list.iter().find(|v|directory::display(v).to_lowercase()==name.to_lowercase())
        .and_then(|v|text(v,"name").strip_prefix("spaces/")).map(String::from)
        .ok_or_else(||Error("NOT_FOUND",format!("Space not found: \"{name}\"\nSuggestion: Use \"agentio gchat spaces\" to list available spaces")))
}
fn child(space: &str, collection: &str, raw: &str) -> Result<String> {
    let (label, title) = if collection == "messages" {
        ("message", "Message")
    } else {
        ("thread", "Thread")
    };
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(invalid(format!("Empty {label} ID")));
    }
    let pieces = trimmed.split('/').collect::<Vec<_>>();
    let bad = || {
        invalid(format!(
            "Invalid {label} ID: \"{raw}\"\nSuggestion: Pass a {label} ID (\"abcDEF\") or its resource name (\"spaces/AAAA1234/{collection}/abcDEF\")"
        ))
    };
    let id = match pieces.as_slice() {
        [id] => *id,
        ["spaces", parent, kind, id] if *kind == collection && !parent.is_empty() => {
            if *parent != space {
                return Err(invalid(format!(
                    "{title} \"{raw}\" belongs to space {parent}, not {space}\nSuggestion: Use --space {parent}"
                )));
            }
            *id
        }
        _ => return Err(bad()),
    };
    if matches!(id, "." | "..") || id.contains(['"', '\n', '\r']) {
        return Err(bad());
    }
    Ok(format!("spaces/{space}/{collection}/{id}"))
}
fn stdin() -> Result<String> {
    if std::io::stdin().is_terminal() {
        return Ok(String::new());
    }
    Ok(std::io::read_to_string(std::io::stdin())?.trim().to_owned())
}
fn date(raw: &str) -> Option<String> {
    let s = if raw.len() == 10 {
        format!("{raw}T00:00:00Z")
    } else {
        raw.to_owned()
    };
    chrono::DateTime::parse_from_rfc3339(&s).ok().map(|t| {
        t.to_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    })
}
pub fn prepare(a: &mut Args) -> Result<()> {
    if let Some(fmt) = a.get("format")
        && !matches!(fmt, "text" | "json")
    {
        return Err(invalid(format!(
            "Unknown format: {fmt}\nSuggestion: Use --format text or --format json"
        )));
    }
    if a.path == ["gchat", "attachments"] {
        for k in ["since", "until"] {
            if let Some(raw) = a.get(k).filter(|s| !s.is_empty())
                && date(raw).is_none()
            {
                return Err(invalid(format!(
                    "Invalid --{k} date: {raw}\nSuggestion: Use YYYY-MM-DD or an ISO 8601 timestamp"
                )));
            }
        }
    }
    if a.path != ["gchat", "send"] {
        return Ok(());
    }
    let msg = a.pos.first().filter(|s| !s.is_empty());
    if let Some(source) = a.get("json") {
        if msg.is_some() {
            return Err(invalid(
                "Cannot use both text message and --json option\nSuggestion: Use either: agentio gchat send \"text\" OR agentio gchat send --json file.json",
            ));
        }
        let raw = if source == "true" {
            let s = stdin()?;
            if s.is_empty() {
                return Err(invalid(
                    "No JSON provided via stdin\nSuggestion: Pipe JSON content: cat message.json | agentio gchat send --json",
                ));
            }
            s
        } else {
            fs::read_to_string(source).map_err(|_|invalid(format!("Failed to read JSON file: {source}\nSuggestion: Check that the file exists and is readable")))?
        };
        serde_json::from_str::<Value>(&raw).map_err(|e| {
            invalid(format!(
                "Invalid JSON: {e}\nSuggestion: Check that the JSON is valid"
            ))
        })?;
        a.flags.insert("json".into(), vec![raw]);
    } else if msg.is_none() {
        let text = stdin()?;
        if text.is_empty() && !a.has("attachment") {
            return Err(invalid(
                "Message or --attachment is required. Provide as argument, pipe via stdin, or attach a file.",
            ));
        }
        a.pos = vec![text];
    }
    Ok(())
}
fn send(ctx: &Context, api: Option<&Client>) -> Result<()> {
    ctx.writable("send message")?;
    let a = ctx.args;
    let mut body = if let Some(source) = a.get("json") {
        serde_json::from_str::<Value>(source).map_err(|_| invalid("Invalid JSON payload"))?
    } else if let Some(msg) = a.pos.first().filter(|s| !s.is_empty()) {
        json!({"text":msg.replace("\\!","!")})
    } else {
        json!({})
    };
    let (result, sid) = if let Some(api) = api {
        let sid = space(
            api,
            a.get("space").filter(|s|!s.is_empty()).ok_or_else(||invalid("spaceId is required for OAuth profiles\nSuggestion: Specify with --space or configure default in profile"))?,
        )?;
        if !body.is_object() {
            return Err(invalid("Expected a JSON message object"));
        }
        let mut path = format!("/spaces/{}/messages", enc(&sid));
        if let Some(thread) = a.get("thread") {
            body["thread"] = json!({"name":child(&sid,"threads",thread)?});
            path.push_str("?messageReplyOption=REPLY_MESSAGE_OR_FAIL")
        }
        if let Some(files) = a.flags.get("attachment") {
            let mut list = items(&body, "attachment").to_vec();
            list.extend(attachments::upload_all(api, &sid, files)?);
            body["attachment"] = Value::Array(list)
        }
        (
            api.request_with_status("POST", &path, body)
                .map_err(|e| api_error(e, "send message", SPACE_HINT))?,
            Some(sid),
        )
    } else {
        if a.has("attachment") {
            return Err(Error("PERMISSION_DENIED","File attachments are not supported for webhook profiles\nSuggestion: Use an OAuth profile to send attachments".into()));
        }
        if a.has("thread") {
            return Err(Error("PERMISSION_DENIED","Replying in a thread is not supported for webhook profiles\nSuggestion: Use an OAuth profile to reply in a thread".into()));
        }
        let url = text(ctx.credentials, "webhookUrl");
        if !url.starts_with("https://chat.googleapis.com/") {
            return Err(invalid("Invalid Google Chat webhook URL"));
        }
        let mut reply=services::request_raw("POST",url,None,body).map_err(|_|Error("NETWORK_ERROR","Webhook request failed\nSuggestion: Verify the webhook URL is correct and accessible".into()))?;
        if !reply.status().is_success() {
            let status = reply.status().as_u16();
            let detail = reply
                .body_mut()
                .with_config()
                .limit(65536)
                .read_to_string()
                .unwrap_or_default();
            let detail =
                if detail.contains(url) || detail.contains("token=") || detail.contains("key=") {
                    ""
                } else {
                    &detail
                };
            return Err(Error(
                "API_ERROR",
                format!(
                    "Failed to send message via webhook: {status} {detail}\nSuggestion: Check that the webhook URL is valid and the bot has permission to post"
                ),
            ));
        }
        (
            reply.body_mut().read_json::<Value>().unwrap_or_default(),
            None,
        )
    };
    println!(
        "Message sent\nID: {}",
        result["name"]
            .as_str()
            .and_then(|s| s.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
    );
    if let Some(s) = sid {
        println!("Space: {s}")
    }
    if a.has("json") {
        println!("Type: JSON payload")
    }
    Ok(())
}
fn nonempty<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty())
}
fn map_message(m: &Value, users: &Value) -> Value {
    let created = nonempty(m, "createTime")
        .map(str::to_owned)
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let mut v = json!({"name":text(m,"name"),"createTime":created,"updateTime":nonempty(m,"lastUpdateTime").unwrap_or(&created)});
    if let Some(msg) = nonempty(m, "text") {
        v["text"] = msg.into();
    }
    if let Some(name) = nonempty(&m["sender"], "name") {
        let u = &users[name];
        let display = nonempty(u, "displayName")
            .or_else(|| nonempty(&m["sender"], "displayName"))
            .unwrap_or(name);
        v["sender"] = json!({"name":name,"displayName":display});
        if let Some(email) = nonempty(u, "email") {
            v["sender"]["email"] = email.into();
        }
    }
    if let Some(name) = nonempty(&m["thread"], "name") {
        v["thread"] = json!({"name":name});
    }
    let mut files = vec![];
    for a in items(m, "attachment") {
        let mut f = json!({"name":text(a,"name")});
        for key in ["contentName", "contentType", "source"] {
            if let Some(val) = nonempty(a, key) {
                f[key] = val.into();
            }
        }
        for (k, key) in [
            ("attachmentDataRef", "resourceName"),
            ("driveDataRef", "driveFileId"),
        ] {
            if let Some(val) = nonempty(&a[k], key) {
                f[k] = json!({(key):val});
            }
        }
        for key in ["thumbnailUri", "downloadUri"] {
            if let Some(val) = nonempty(a, key) {
                f[key] = val.into();
            }
        }
        files.push(f);
    }
    if !files.is_empty() {
        v["attachment"] = files.into();
    }
    for key in ["cardsV2", "annotations", "attachedGifs"] {
        if !items(m, key).is_empty() {
            v[key] = m[key].clone();
        }
    }
    v
}
fn markers(m: &Value) -> Vec<String> {
    let mut result = vec![];
    for f in items(m, "attachment") {
        let label = nonempty(f, "contentName")
            .or_else(|| text(f, "name").rsplit('/').next().filter(|s| !s.is_empty()))
            .unwrap_or("file");
        let mut meta = vec![];
        if let Some(ty) = nonempty(f, "contentType") {
            meta.push(ty);
        }
        if f["driveDataRef"].is_object() {
            meta.push("drive");
        }
        let detail = if meta.is_empty() {
            String::new()
        } else {
            format!(" ({})", meta.join(", "))
        };
        result.push(format!("[attachment: {label}{detail}]"));
    }
    for (key, label) in [("cardsV2", "cards"), ("attachedGifs", "gif")] {
        let n = items(m, key).len();
        if n > 0 {
            result.push(format!("[{label}: {n}]"));
        }
    }
    result
}
fn print_message(m: &Value, index: Option<usize>) {
    let pad = if let Some(i) = index {
        println!("[{}] {}", i + 1, text(m, "name"));
        "    "
    } else {
        println!("ID: {}", text(m, "name"));
        ""
    };
    if m["sender"].is_object() {
        let s = &m["sender"];
        println!(
            "{pad}From: {}{}",
            s["displayName"].as_str().unwrap_or("Unknown"),
            s["email"]
                .as_str()
                .map(|s| format!(" <{s}>"))
                .unwrap_or_default()
        )
    }
    let msg = text(m, "text");
    let markers = markers(m);
    if index.is_none() {
        println!("Date: {}", text(m, "createTime"));
        opt(&m["thread"], "name", "Thread");
        if !msg.is_empty() || !markers.is_empty() {
            println!("---")
        }
        if !msg.is_empty() {
            println!("{msg}")
        }
    } else if !msg.is_empty() {
        let units = msg.encode_utf16().take(101).collect::<Vec<_>>();
        let snippet = if units.len() > 100 {
            format!("{}...", String::from_utf16_lossy(&units[..100]))
        } else {
            msg.to_owned()
        };
        println!("    > {snippet}");
    }
    for marker in markers {
        println!("{pad}{marker}");
    }
    if index.is_none() {
        for f in items(m, "attachment") {
            println!("Attachment: {}", text(f, "name"));
            if f["driveDataRef"].is_object() || f["attachmentDataRef"].is_object() {
                println!("  Download: agentio gchat download {}", text(f, "name"))
            }
            opt(&f["driveDataRef"], "driveFileId", "  Drive file");
        }
    }
    if index.is_some() {
        println!("    Date: {}\n", text(m, "createTime"))
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    if ctx.credentials["type"] == "webhook" {
        return webhook(ctx);
    }
    execute(
        ctx,
        &Client::new(ctx, "https://chat.googleapis.com/v1")?,
        &Client::new(ctx, "https://people.googleapis.com/v1")?,
        &Client::new(ctx, "https://www.googleapis.com/drive/v3")?,
    )
}
pub(super) fn webhook(ctx: &Context) -> Result<()> {
    let label = match ctx.op().as_str() {
        "send" => return send(ctx, None),
        "list" => "Listing messages",
        "get" => "Getting messages",
        "members" => "Listing members",
        "spaces" if ctx.args.has("with") => "Finding direct message",
        "spaces" => "Listing spaces",
        "user" => "Getting user info",
        "directory refresh" => "Refreshing directory",
        _ => "Downloading attachments",
    };
    Err(Error(
        "PERMISSION_DENIED",
        format!("{label} is not supported for webhook profiles\nSuggestion: Use an OAuth profile"),
    ))
}
pub(super) fn execute(ctx: &Context, api: &Client, people: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "send" => return send(ctx, Some(api)),
        "download" => return attachments::one(ctx, api, drive),
        "spaces" | "members" | "directory refresh" | "user" => {
            return directory::run(ctx, api, people);
        }
        _ => (),
    }
    let as_json = a.get("format") == Some("json");
    let raw = a.get("space").unwrap_or_default();
    if raw.trim().is_empty() || (op == "get" && a.arg(0)?.trim().is_empty()) {
        return Err(invalid(match op.as_str() {
            "list" => {
                "spaceId is required for listing messages\nSuggestion: Specify with --space or configure default in profile"
            }
            "get" => {
                "Both spaceId and messageId are required\nSuggestion: Specify with --space and message ID"
            }
            _ => "spaceId is required\nSuggestion: Specify with --space",
        }));
    }
    let sid = space(api, raw)?;
    if op == "get" {
        let path = child(&sid, "messages", a.arg(0)?)?;
        let msg = api
            .request_with_status(
                "GET",
                &format!(
                    "/{}",
                    path.split('/').map(enc).collect::<Vec<_>>().join("/")
                ),
                Value::Null,
            )
            .map_err(|e| {
                api_error(
                    e,
                    "get message",
                    "Check that the space ID and message ID are valid",
                )
            })?;
        let users = directory::resolve(ctx, people, std::slice::from_ref(&msg), false);
        let v = map_message(&msg, &users);
        if as_json {
            println!("{v:#}");
        } else {
            print_message(&v, None);
        }
        return Ok(());
    }
    let export = op == "attachments";
    let limit = if export {
        usize::MAX
    } else {
        a.get("limit")
            .and_then(decimal)
            .filter(|n| *n > 0)
            .unwrap_or(10) as usize
    };
    let mut filters = vec![];
    if let Some(t) = a.get("thread").filter(|s| !s.is_empty()) {
        filters.push(format!("thread.name = \"{}\"", child(&sid, "threads", t)?));
    }
    for (k, cmp) in [("since", ">"), ("until", "<")] {
        if let Some(raw) = a.get(k).filter(|s| !s.is_empty()) {
            let t = date(raw).ok_or_else(|| {
                api_error((0, invalid("Invalid Date")), "list messages", SPACE_HINT)
            })?;
            filters.push(format!("createTime {cmp} \"{t}\""));
        }
    }
    let mut params = vec![(
        "orderBy",
        if export {
            "createTime asc"
        } else {
            "createTime desc"
        }
        .into(),
    )];
    if !filters.is_empty() {
        params.push(("filter", filters.join(" AND ")));
    }
    let path = format!("/spaces/{}/messages", enc(&sid));
    if export {
        let mut batch = attachments::Export::new(ctx, api, drive)?;
        let mut seen = std::collections::HashSet::new();
        params.push(("pageSize", "1000".into()));
        let len = params.len();
        loop {
            let response = api
                .request_with_status("GET", &query(&path, &params), Value::Null)
                .map_err(|e| api_error(e, "list messages", SPACE_HINT))?;
            let rows = items(&response, "messages");
            let users = directory::resolve(ctx, people, rows, true);
            batch.page(rows, &users);
            let Some(token) = nonempty(&response, "nextPageToken") else {
                break;
            };
            if !seen.insert(token.to_owned()) {
                return Err(config("Repeated page token"));
            }
            params.truncate(len);
            params.push(("pageToken", token.into()));
        }
        return batch.finish(as_json);
    }
    let (mut rows, truncated) = pages(api, &path, "messages", params, limit, 1000)?;
    let users = directory::resolve(ctx, people, &rows, false);
    for m in &mut rows {
        *m = map_message(m, &users);
    }
    if as_json {
        println!("{:#}", json!(rows));
    } else if rows.is_empty() {
        println!("No messages found");
    } else {
        println!("Messages ({})\n", rows.len());
        for (i, m) in rows.iter().enumerate() {
            print_message(m, Some(i));
        }
    }
    if truncated && let Some(last) = rows.last() {
        eprintln!(
            "Warning: reached --limit {limit}; more messages exist before {}. Raise --limit or narrow the window with --since/--until.",
            text(last, "createTime")
        );
    }
    Ok(())
}
