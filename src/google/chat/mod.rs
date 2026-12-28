use super::*;
use std::{fs, path::Path};
mod attachments;
mod directory;
mod fields;
const SPACE_HINT: &str = "Check that the space ID is valid and OAuth token is not expired";
// Chat's directory, direct-message lookup and attachment downloads use
// fetch directly. They do not inherit Gaxios retries or JSON service codes.
fn fetch(api: &Client, route: &str) -> Result<ureq::http::Response<ureq::Body>> {
    services::request_following_redirects(
        "GET",
        &format!("{}{route}", api.base),
        Some(api.token()?),
        &Value::Null,
        "*/*",
        Duration::from_secs(120),
        services::FETCH_REDIRECT_LIMIT,
    )
}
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
enum Page {
    Spaces,
    Members,
    Messages { json: bool, limit: f64 },
}

fn pages(
    api: &Client,
    path: &str,
    page: Page,
    mut params: Vec<(&str, String)>,
) -> Result<(Vec<Value>, bool)> {
    let (key, fields, limit, maximum, op, hint) = match page {
        Page::Spaces => (
            "spaces",
            fields::SPACES,
            f64::INFINITY,
            100.,
            "list spaces",
            "Check that OAuth token is valid and has Chat scope",
        ),
        Page::Members => (
            "memberships",
            fields::MEMBERS,
            f64::INFINITY,
            100.,
            "list members",
            SPACE_HINT,
        ),
        Page::Messages { json, limit } => (
            "messages",
            fields::messages(json),
            limit,
            1000.,
            "list messages",
            SPACE_HINT,
        ),
    };
    let mut rows = vec![];
    let mut token = String::new();
    let mut progress = services::PageProgress::default();
    let len = params.len();
    loop {
        params.truncate(len);
        let size = (limit - rows.len() as f64).min(maximum);
        params.push(("pageSize", decimal_string(size)));
        if !token.is_empty() {
            params.push(("pageToken", token.clone()))
        }
        let mut v = api
            .request_with_service_status(
                "GET",
                &query(path, &params),
                Value::Null,
                SdkFields::Chat(fields),
            )
            .map_err(|e| api_error(e, op, hint))?;
        let failed = |e| api_error((0, e), op, hint);
        response::present(&v, &format!("response.data.{key}")).map_err(failed)?;
        let batch = v.get_mut(key).map(Value::take).unwrap_or_default();
        token = field_or(&v, "nextPageToken", "");
        let repeated = !token.is_empty() && !progress.advances(&params, &token, &batch);
        match batch {
            Value::Array(values) => {
                if key == "spaces" && values.iter().any(Value::is_null) {
                    return Err(failed(js_missing_object(
                        Some(&Value::Null),
                        "space.spaceType",
                    )));
                }
                rows.extend(values);
            }
            // Both for-of and spread iterate strings by Unicode code point.
            Value::String(s) => rows.extend(s.chars().map(|c| Value::String(c.to_string()))),
            value if !js_truthy(&value) => {}
            value if key == "spaces" => return Err(failed(js_not_iterable(&value))),
            _ => {
                return Err(failed(malformed(
                    "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
                )));
            }
        }
        if token.is_empty() || rows.len() as f64 >= limit {
            break;
        }
        if repeated {
            return Err(config("Repeated page token"));
        }
    }
    // Chat sends the first request even for negative limits. A provider
    // error takes precedence over JS rejecting the negative array length.
    if limit < 0. {
        return Err(list_error(malformed("Invalid array length")));
    }
    rows.truncate(limit as usize);
    Ok((rows, !token.is_empty()))
}
fn space(api: &Client, raw: &str) -> Result<String> {
    let trimmed = raw.trim_matches(js_space);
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
            .get_fields(&format!("/spaces/{}", enc(name)), &["name"])
            .is_ok_and(|v| js_truthy(&v["name"]))
    {
        return Ok(name.to_owned());
    }
    let (list, _) = pages(api, "/spaces", Page::Spaces, vec![])?;
    let target = name.to_lowercase();
    for row in list {
        if directory::lower_display(&row)? == target {
            let id = directory::space_id(&row, "match.name.replace")?;
            if !matches!(id.as_str(), "" | "." | "..") {
                return Ok(id);
            }
            break;
        }
    }
    Err(Error(
        "NOT_FOUND",
        format!(
            "Space not found: \"{name}\"\nSuggestion: Use \"agentio gchat spaces\" to list available spaces"
        ),
    ))
}
fn child(space: &str, collection: &str, raw: &str) -> Result<String> {
    let (label, title) = if collection == "messages" {
        ("message", "Message")
    } else {
        ("thread", "Thread")
    };
    let trimmed = raw.trim_matches(js_space).trim_end_matches('/');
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
            if let Some(raw) = a.get(k).filter(|s| !s.is_empty()) {
                dates::option(raw, &format!("--{k}"))?;
            }
        }
    }
    if a.path != ["gchat", "send"] {
        return Ok(());
    }
    let msg = a.pos.first().filter(|s| !s.is_empty());
    if let Some(source) = a.get("json") {
        let body = crate::webhook::read_payload(a, source)?;
        a.flags.insert("json".into(), vec![body]);
    } else if msg.is_none() {
        let text = read_stdin()?.unwrap_or_default();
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
    let (mut body, rich) = if let Some(source) = a.get("json") {
        crate::webhook::parse_payload(source)?
    } else if let Some(msg) = a.pos.first().filter(|s| !s.is_empty()) {
        (json!({"text":msg.replace("\\!","!")}), false)
    } else {
        (json!({}), false)
    };
    let (result, sid) = if let Some(api) = api {
        let sid = space(
            api,
            a.get("space").filter(|s|!s.is_empty()).ok_or_else(||invalid("spaceId is required for OAuth profiles\nSuggestion: Specify with --space or configure default in profile"))?,
        )?;
        if !body.is_object() {
            body = js_object_fields(&body).into_owned();
        }
        // Validate the target before starting any upload. Apply the thread
        // override after attachment refs to preserve the SDK's JSON order.
        let thread = a
            .get("thread")
            .filter(|s| !s.is_empty())
            .map(|id| child(&sid, "threads", id))
            .transpose()?;
        if let Some(files) = a.flags.get("attachment") {
            let mut list = items(&body, "attachment").to_vec();
            list.extend(attachments::upload_all(api, &sid, files)?);
            body["attachment"] = Value::Array(list)
        }
        let mut path = format!("/spaces/{}/messages", enc(&sid));
        if let Some(name) = thread {
            body["thread"] = json!({"name":name});
            path.push_str("?messageReplyOption=REPLY_MESSAGE_OR_FAIL")
        }
        let failed = |e| api_error(e, "send message", SPACE_HINT);
        let result = api
            .request_with_service_status("POST", &path, body, SdkFields::Object(&["name"]))
            .map_err(failed)?;
        // The SDK uses optional chaining on name, not on the response itself.
        // Webhooks instead tolerate any body on a successful HTTP status.
        const NAME: &str = r#"(await chat.spaces.messages.create({
          parent: `spaces/${options.spaceId}`,
          requestBody,
          messageReplyOption: threadName ? "REPLY_MESSAGE_OR_FAIL" : void 0
        })).data.name"#;
        response::present(&result, NAME).map_err(|e| failed((0, e)))?;
        if !result["name"].is_null() && !result["name"].is_string() {
            return Err(failed((
                0,
                response::invalid_method(&format!("{NAME}?.split"), r#""/""#),
            )));
        }
        (result, Some(sid))
    } else {
        if a.has("attachment") {
            return Err(Error("PERMISSION_DENIED","File attachments are not supported for webhook profiles\nSuggestion: Use an OAuth profile to send attachments".into()));
        }
        if a.get("thread").is_some_and(|id| !id.is_empty()) {
            return Err(Error("PERMISSION_DENIED","Replying in a thread is not supported for webhook profiles\nSuggestion: Use an OAuth profile to reply in a thread".into()));
        }
        let url = text(ctx.credentials, "webhookUrl");
        (crate::webhook::Webhook::Chat.send(url, body)?, None)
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
    if rich {
        println!("Type: JSON payload")
    }
    Ok(())
}
fn nonempty<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty())
}
fn malformed(message: &str) -> Error {
    Error("UNKNOWN_ERROR", message.into())
}
fn list_error(e: Error) -> Error {
    api_error((0, e), "list messages", SPACE_HINT)
}
// Chat tests .length before copying optional collections. Strings count
// UTF-16 code units, and objects can supply their own length property.
fn field_length(value: &Value) -> Option<Value> {
    match value {
        Value::Array(a) if !a.is_empty() => Some(a.len().into()),
        Value::String(s) if !s.is_empty() => Some(s.encode_utf16().count().into()),
        _ => value.get("length").filter(|v| js_truthy(v)).cloned(),
    }
}
fn has_attachments(m: &Value) -> bool {
    field_length(&m["attachment"]).is_some()
}
fn map_message(m: &Value, users: &Value) -> Result<Value> {
    if has_attachments(m) && !m["attachment"].is_array() {
        return Err(malformed(
            "msg.attachment.map is not a function. (In 'msg.attachment.map(mapAttachment)', 'msg.attachment.map' is undefined)",
        ));
    }
    let created = m
        .get("createTime")
        .filter(|v| js_truthy(v))
        .cloned()
        .unwrap_or_else(|| {
            chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                .into()
        });
    let updated = m
        .get("lastUpdateTime")
        .filter(|v| js_truthy(v))
        .unwrap_or(&created);
    let mut v = json!({"name":"","createTime":created,"updateTime":updated});
    for key in ["name", "text"] {
        if js_truthy(&m[key]) {
            v[key] = m[key].clone();
        }
    }
    let sender = &m["sender"];
    let name = &sender["name"];
    if js_truthy(name) {
        let cached = name
            .as_str()
            .and_then(|id| users.get(id))
            .unwrap_or(&Value::Null);
        let display = [&cached["displayName"], &sender["displayName"]]
            .into_iter()
            .find(|v| js_truthy(v))
            .unwrap_or(name);
        v["sender"] = json!({"name":name,"displayName":display});
        if let Some(email) = cached.get("email") {
            v["sender"]["email"] = email.clone();
        }
    }
    if js_truthy(&m["thread"]["name"]) {
        v["thread"] = json!({"name":m["thread"]["name"]});
    }
    let mut files = vec![];
    for a in items(m, "attachment") {
        if a.is_null() {
            return Err(malformed("null is not an object (evaluating 'a.name')"));
        }
        let mut f = json!({"name":""});
        if js_truthy(&a["name"]) {
            f["name"] = a["name"].clone();
        }
        for key in ["contentName", "contentType", "source"] {
            if js_truthy(&a[key]) {
                f[key] = a[key].clone();
            }
        }
        for (k, key) in [
            ("attachmentDataRef", "resourceName"),
            ("driveDataRef", "driveFileId"),
        ] {
            if js_truthy(&a[k][key]) {
                f[k] = json!({(key):a[k][key]});
            }
        }
        for key in ["thumbnailUri", "downloadUri"] {
            if js_truthy(&a[key]) {
                f[key] = a[key].clone();
            }
        }
        files.push(f);
    }
    if !files.is_empty() {
        v["attachment"] = files.into();
    }
    for key in ["cardsV2", "annotations", "attachedGifs"] {
        if field_length(&m[key]).is_some() {
            v[key] = m[key].clone();
        }
    }
    Ok(v)
}
fn attachment_tail(f: &Value) -> Result<Option<&str>> {
    let name=f["name"].as_str().ok_or_else(||malformed(r#"a.name.split is not a function. (In 'a.name.split("/")', 'a.name.split' is undefined)"#))?;
    Ok(name.rsplit('/').next().filter(|s| !s.is_empty()))
}
fn markers(m: &Value) -> Result<Vec<String>> {
    let mut result = vec![];
    for f in items(m, "attachment") {
        let label = if let Some(name) = f.get("contentName") {
            check_interpolation(name)?;
            js_label(name)
        } else {
            attachment_tail(f)?.unwrap_or("file").to_owned()
        };
        let mut meta = vec![];
        if js_truthy(&f["contentType"]) {
            check_interpolation(&f["contentType"])?;
            meta.push(js_label(&f["contentType"]));
        }
        if f["driveDataRef"].is_object() {
            meta.push("drive".into());
        }
        let meta = meta.join(", ");
        let detail = if meta.is_empty() {
            String::new()
        } else {
            format!(" ({meta})")
        };
        result.push(format!("[attachment: {label}{detail}]"));
    }
    for (key, label) in [("cardsV2", "cards"), ("attachedGifs", "gif")] {
        if let Some(n) = field_length(&m[key]) {
            result.push(format!("[{label}: {}]", js_label(&n)));
        }
    }
    Ok(result)
}
fn snippet(value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        let units = text.encode_utf16().take(101).collect::<Vec<_>>();
        return Ok(if units.len() > 100 {
            format!("{}...", String::from_utf16_lossy(&units[..100]))
        } else {
            text.to_owned()
        });
    }
    if field_length(value)
        .as_ref()
        .and_then(numeric_value)
        .is_some_and(|n| n > 100.)
    {
        let err = response::invalid_method("msg.text.substring", "0, 100");
        return Err(malformed(&err.1));
    }
    Ok(js_label(value))
}
fn print_message(m: &Value, index: Option<usize>) -> Result<()> {
    let pad = if let Some(i) = index {
        println!("[{}] {}", i + 1, js_field(m, "name"));
        "    "
    } else {
        println!("ID: {}", js_field(m, "name"));
        ""
    };
    if m["sender"].is_object() {
        let sender = &m["sender"];
        let mut from = field_or(sender, "displayName", "Unknown");
        if js_truthy(&sender["email"]) {
            from.push_str(&format!(" <{}>", js_field(sender, "email")));
        }
        println!("{pad}From: {from}");
    }
    let msg = &m["text"];
    if index.is_none() {
        println!("Date: {}", js_field(m, "createTime"));
        optional_field(&m["thread"], "name", "Thread");
    } else if js_truthy(msg) {
        println!("    > {}", snippet(msg)?);
    }
    let markers = markers(m)?;
    if index.is_none() && (js_truthy(msg) || !markers.is_empty()) {
        println!("---");
        if js_truthy(msg) {
            println!("{}", response::console(msg));
        }
    }
    for marker in markers {
        println!("{pad}{marker}");
    }
    if index.is_none() {
        for f in items(m, "attachment") {
            println!("Attachment: {}", js_field(f, "name"));
            if f["driveDataRef"].is_object() || f["attachmentDataRef"].is_object() {
                println!("  Download: agentio gchat download {}", js_field(f, "name"))
            }
            if let Some(id) = f["driveDataRef"].get("driveFileId") {
                println!("  Drive file: {}", js_label(id));
            }
        }
    }
    if index.is_some() {
        println!("    Date: {}\n", js_field(m, "createTime"))
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    if ctx.credentials["type"] == "webhook" {
        return webhook(ctx);
    }
    // Direct People lookups and media transfers also use these base URLs.
    let chat = "https://chat.googleapis.com/v1";
    let people = "https://people.googleapis.com/v1";
    let drive = "https://www.googleapis.com/drive/v3";
    #[cfg(test)]
    let (chat, people, drive) = (
        &oauth_endpoint(chat),
        &oauth_endpoint(people),
        &oauth_endpoint(drive),
    );
    execute(
        ctx,
        &Client::new(ctx, chat),
        &Client::new(ctx, people),
        &Client::new(ctx, drive),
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
    if raw.trim_matches(js_space).is_empty()
        || (op == "get" && a.arg(0)?.trim_matches(js_space).is_empty())
    {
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
    let mut users = json!({});
    if op == "get" {
        let path = child(&sid, "messages", a.arg(0)?)?;
        let get_error = |e| {
            api_error(
                e,
                "get message",
                "Check that the space ID and message ID are valid",
            )
        };
        let msg = api
            .request_with_service_status(
                "GET",
                &format!(
                    "/{}",
                    path.split('/').map(enc).collect::<Vec<_>>().join("/")
                ),
                Value::Null,
                SdkFields::Chat(fields::message_fields(as_json)),
            )
            .map_err(get_error)?;
        if !js_truthy(&msg) {
            return Err(get_error((0, malformed("Message not found"))));
        }
        directory::resolve(ctx, people, std::slice::from_ref(&msg), false, &mut users);
        let v = map_message(&msg, &users).map_err(|e| get_error((0, e)))?;
        if as_json {
            println!("{}", js_json(&v, true));
        } else {
            print_message(&v, None)?;
        }
        return Ok(());
    }
    let export = op == "attachments";
    let mut filters = vec![];
    if let Some(t) = a.get("thread").filter(|s| !s.is_empty()) {
        filters.push(format!("thread.name = \"{}\"", child(&sid, "threads", t)?));
    }
    for (k, cmp) in [("since", ">"), ("until", "<")] {
        if let Some(raw) = a.get(k).filter(|s| !s.is_empty()) {
            let t = dates::date_millis(raw)
                .and_then(dates::iso_millis)
                .ok_or_else(|| {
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
        let files = attachments::Files::new(ctx, api, drive)?;
        return std::thread::scope(|scope| {
            let mut batch = files.start(scope)?;
            let mut progress = services::PageProgress::default();
            params.push(("pageSize", "1000".into()));
            let len = params.len();
            loop {
                let response = api
                    .request_with_service_status(
                        "GET",
                        &query(&path, &params),
                        Value::Null,
                        SdkFields::Chat(fields::EXPORT_PAGE),
                    )
                    .map_err(|e| api_error(e, "list messages", SPACE_HINT))?;
                response::present(&response, "response.data.messages").map_err(list_error)?;
                if js_truthy(&response["messages"]) && !response["messages"].is_array() {
                    return Err(malformed(
                        "page.filter is not a function. (In 'page.filter((m) => m.attachment?.length)', 'page.filter' is undefined)",
                    ));
                }
                let rows = items(&response, "messages");
                if rows.iter().any(Value::is_null) {
                    return Err(malformed(
                        "null is not an object (evaluating 'm.attachment')",
                    ));
                }
                let token = field_or(&response, "nextPageToken", "");
                if !token.is_empty() && !progress.advances(&params, &token, &response["messages"]) {
                    return Err(config("Repeated page token"));
                }
                directory::resolve(ctx, people, rows, true, &mut users);
                batch.page(rows, &users)?;
                if token.is_empty() {
                    break;
                }
                params.truncate(len);
                params.push(("pageToken", token));
            }
            batch.finish(as_json)
        });
    }
    // The client defaults falsy limits to ten, but the CLI warning prints
    // the original parseInt result, including zero and NaN.
    let requested = a.get("limit").map(decimal_number).unwrap_or(10.);
    let limit = if requested.is_nan() || requested == 0. {
        10.
    } else {
        requested
    };
    let (mut rows, truncated) = pages(
        api,
        &path,
        Page::Messages {
            json: as_json,
            limit,
        },
        params,
    )?;
    if rows.iter().any(Value::is_null) {
        return Err(list_error(malformed(
            "null is not an object (evaluating 'm.sender')",
        )));
    }
    directory::resolve(ctx, people, &rows, false, &mut users);
    for m in &mut rows {
        *m = map_message(m, &users).map_err(list_error)?;
    }
    let last_time = rows.last().map(|m| js_field(m, "createTime"));
    if as_json {
        println!("{}", js_json(&Value::Array(rows), true));
    } else if rows.is_empty() {
        println!("No messages found");
    } else {
        println!("Messages ({})\n", rows.len());
        for (i, m) in rows.iter().enumerate() {
            print_message(m, Some(i))?;
        }
    }
    if truncated && let Some(last) = last_time {
        eprintln!(
            "Warning: reached --limit {}; more messages exist before {}. Raise --limit or narrow the window with --since/--until.",
            decimal_string(requested),
            last
        );
    }
    Ok(())
}
