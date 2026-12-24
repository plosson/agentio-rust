use super::*;
use std::{
    fs,
    io::{IsTerminal, Read},
    path::Path,
};
mod attachments;
mod directory;
fn pages(
    api: &Client,
    path: &str,
    key: &str,
    mut params: Vec<(&str, String)>,
    limit: usize,
    maximum: usize,
) -> Result<Vec<Value>> {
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
        let v = api.get(&query(path, &params))?;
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
    Ok(rows)
}
fn space(api: &Client, raw: &str) -> Result<String> {
    let s = raw.trim().trim_end_matches('/');
    let name = s.strip_prefix("spaces/").unwrap_or(s);
    if name.is_empty() || name.contains('/') {
        return Err(invalid("Invalid space"));
    }
    if api.get(&format!("/spaces/{}", enc(name))).is_ok() {
        return Ok(name.to_owned());
    }
    let list = pages(api, "/spaces", "spaces", vec![], usize::MAX, 100)?;
    list.iter()
        .find(|v| text(v, "displayName").eq_ignore_ascii_case(name))
        .and_then(|v| text(v, "name").strip_prefix("spaces/"))
        .map(String::from)
        .ok_or_else(|| Error("NOT_FOUND", format!("Space not found: {name}")))
}
fn child(space: &str, collection: &str, raw: &str) -> Result<String> {
    let raw = raw.trim().trim_end_matches('/');
    let prefix = format!("spaces/{space}/{collection}/");
    let id = raw.strip_prefix(&prefix).unwrap_or(raw);
    if id.is_empty() || id.contains('/') || id.contains('"') {
        return Err(invalid(format!(
            "Invalid {collection} reference for this space"
        )));
    }
    Ok(format!("{prefix}{id}"))
}
fn send(ctx: &Context, api: Option<&Client>) -> Result<()> {
    ctx.writable("send message")?;
    let a = ctx.args;
    let mut body = if let Some(source) = a.get("json") {
        if !a.pos.is_empty() {
            return Err(invalid("Cannot use both text message and --json option"));
        }
        let raw = if source == "true" || source == "-" {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s)?;
            s
        } else {
            fs::read_to_string(source)?
        };
        serde_json::from_str::<Value>(&raw)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| invalid("Invalid JSON payload"))?
    } else {
        let mut msg = a.pos.first().cloned().unwrap_or_default();
        if msg.is_empty() && !std::io::stdin().is_terminal() {
            std::io::stdin().read_to_string(&mut msg)?;
            msg = msg.trim().into()
        }
        if msg.is_empty() && !a.has("attachment") {
            return Err(invalid("Message or --attachment is required"));
        }
        if msg.is_empty() {
            json!({})
        } else {
            json!({"text":msg.replace("\\!","!")})
        }
    };
    let (result, sid) = if let Some(api) = api {
        let sid = space(
            api,
            a.get("space").ok_or_else(|| invalid("Specify --space"))?,
        )?;
        let mut path = format!("/spaces/{}/messages", enc(&sid));
        if let Some(thread) = a.get("thread") {
            body["thread"] = json!({"name":child(&sid,"threads",thread)?});
            path.push_str("?messageReplyOption=REPLY_MESSAGE_OR_FAIL")
        }
        if let Some(files) = a.flags.get("attachment") {
            let mut list = items(&body, "attachment").to_vec();
            for name in files {
                let p = Path::new(name);
                let kind = files::mime(p.extension().and_then(|e| e.to_str()).unwrap_or(""))
                    .unwrap_or("application/octet-stream");
                let upload = format!(
                    "{}/spaces/{}/attachments:upload?uploadType=multipart",
                    api.base.replace("/v1", "/upload/v1"),
                    enc(&sid)
                );
                let v = files::multipart(
                    api,
                    &upload,
                    true,
                    json!({"filename":p.file_name().and_then(|s|s.to_str())}),
                    kind,
                    &fs::read(p)?,
                )?;
                if !v["attachmentDataRef"].is_object() {
                    return Err(config("Upload did not return an attachment reference"));
                }
                list.push(json!({"attachmentDataRef":v["attachmentDataRef"]}));
            }
            body["attachment"] = Value::Array(list)
        }
        (api.call("POST", &path, body)?, Some(sid))
    } else {
        if a.has("attachment") || a.has("thread") {
            return Err(invalid("Attachments and thread replies require OAuth"));
        }
        let url = text(ctx.credentials, "webhookUrl");
        if !url.starts_with("https://chat.googleapis.com/") {
            return Err(invalid("Invalid Google Chat webhook URL"));
        }
        (services::request("POST", url, None, body)?, None)
    };
    println!(
        "Message sent\nID: {}",
        result["name"]
            .as_str()
            .and_then(|s| s.rsplit('/').next())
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
fn map_message(m: &Value, users: &Value) -> Value {
    let mut v = json!({"name":m["name"],"createTime":m["createTime"],"updateTime":m.get("lastUpdateTime").unwrap_or(&m["createTime"])});
    for k in [
        "text",
        "sender",
        "thread",
        "attachment",
        "cardsV2",
        "annotations",
        "attachedGifs",
    ] {
        if let Some(value) = m.get(k) {
            v[k] = value.clone()
        }
    }
    if let Some(id) = m["sender"]["name"].as_str()
        && let Some(u) = users.get(id)
    {
        for k in ["email", "displayName"] {
            if let Some(s) = u.get(k) {
                v["sender"][k] = s.clone()
            }
        }
    }
    v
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
    if index.is_none() {
        println!("Date: {}", text(m, "createTime"));
        opt(&m["thread"], "name", "Thread");
        if !msg.is_empty() || !items(m, "attachment").is_empty() {
            println!("---")
        }
        if !msg.is_empty() {
            println!("{msg}")
        }
    } else if !msg.is_empty() {
        println!(
            "    > {}{}",
            msg.chars().take(100).collect::<String>(),
            if msg.chars().count() > 100 { "..." } else { "" }
        )
    }
    for f in items(m, "attachment") {
        println!(
            "{pad}[attachment: {}]",
            f["contentName"].as_str().unwrap_or_else(|| text(f, "name"))
        );
        if index.is_none() {
            println!("Attachment: {}", text(f, "name"));
            if f["driveDataRef"].is_object() || f["attachmentDataRef"].is_object() {
                println!("  Download: agentio gchat download {}", text(f, "name"))
            }
            opt(&f["driveDataRef"], "driveFileId", "  Drive file");
        }
    }
    for (key, label) in [("cardsV2", "card"), ("attachedGifs", "gif")] {
        for _ in items(m, key) {
            println!("{pad}[{label}]")
        }
    }
    if index.is_some() {
        println!("    Date: {}\n", text(m, "createTime"))
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    if ctx.credentials["type"] == "webhook" {
        if ctx.op() == "send" {
            return send(ctx, None);
        }
        return Err(invalid("This operation requires an OAuth profile"));
    }
    execute(ctx, &Client::new(ctx, "https://chat.googleapis.com/v1")?)
}
pub(super) fn execute(ctx: &Context, api: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "send" {
        return send(ctx, Some(api));
    }
    if op == "download" {
        return attachments::one(api, a);
    }
    if matches!(
        op.as_str(),
        "spaces" | "members" | "directory refresh" | "user"
    ) {
        return directory::run(ctx, api);
    }
    let as_json = match a.get("format").unwrap_or("text") {
        "json" => true,
        "text" => false,
        _ => return Err(invalid("Choose text or json")),
    };
    let sid = space(api, a.get("space").ok_or_else(|| invalid("Missing space"))?)?;
    let users = directory::cached(ctx);
    if op == "get" {
        let path = child(&sid, "messages", a.arg(0)?)?;
        let v = map_message(
            &api.get(&format!(
                "/{}",
                path.split('/').map(enc).collect::<Vec<_>>().join("/")
            ))?,
            &users,
        );
        if as_json {
            println!("{v:#}")
        } else {
            print_message(&v, None)
        }
        return Ok(());
    }
    let export = op == "attachments";
    let limit = if export {
        usize::MAX
    } else {
        a.get("limit")
            .unwrap_or("10")
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Invalid limit"))?
    };
    let mut filters = vec![];
    if let Some(t) = a.get("thread") {
        filters.push(format!("thread.name = \"{}\"", child(&sid, "threads", t)?))
    }
    for (k, cmp) in [("since", ">"), ("until", "<")] {
        if let Some(raw) = a.get(k) {
            let s = if raw.len() == 10 {
                format!("{raw}T00:00:00Z")
            } else {
                raw.into()
            };
            let t = chrono::DateTime::parse_from_rfc3339(&s)
                .map_err(|_| invalid("Invalid date"))?
                .to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            filters.push(format!("createTime {cmp} \"{t}\""))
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
        params.push(("filter", filters.join(" AND ")))
    }
    let rows = pages(
        api,
        &format!("/spaces/{}/messages", enc(&sid)),
        "messages",
        params,
        limit,
        1000,
    )?
    .iter()
    .map(|m| map_message(m, &users))
    .collect::<Vec<_>>();
    if export {
        return attachments::export(api, a, &rows, as_json);
    }
    if as_json {
        println!("{:#}", json!(rows))
    } else if rows.is_empty() {
        println!("No messages found")
    } else {
        println!("Messages ({})\n", rows.len());
        for (i, m) in rows.iter().enumerate() {
            print_message(m, Some(i))
        }
    }
    Ok(())
}
