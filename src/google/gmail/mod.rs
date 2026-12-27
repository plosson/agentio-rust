use super::*;
use crate::attachment::{safe, unique};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL64},
};
use std::collections::HashSet;
use std::{fs, path::Path};
mod batch;
mod compose;
mod decode;
pub(super) use decode::View;
mod input;
mod labels;
mod mime;
mod pdf;
const BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

fn header_value<'a>(message: &'a Value, name: &str) -> Option<&'a Value> {
    items(&message["payload"], "headers")
        .iter()
        .rev()
        .find(|h| text(h, "name").eq_ignore_ascii_case(name) && js_truthy(&h["value"]))
        .map(|h| &h["value"])
}

fn header<'a>(message: &'a Value, name: &str) -> &'a str {
    header_value(message, name)
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn validate_headers(m: &Value) -> Result<()> {
    let headers = &m["payload"]["headers"];
    if js_truthy(headers) && !headers.is_array() && !headers.is_string() {
        return Err(js_not_iterable(headers));
    }
    for h in items(&m["payload"], "headers") {
        response::present(h, "header.name")?;
        if !js_truthy(&h["name"]) || !js_truthy(&h["value"]) {
            continue;
        }
        if !h["name"].is_string() {
            return Err(response::invalid_method("header.name.toLowerCase", ""));
        }
    }
    Ok(())
}

fn validate_message(m: &Value) -> Result<()> {
    response::present(m, "message.payload")?;
    validate_headers(m)?;
    message_ids(m)?;
    if ["to", "cc"]
        .iter()
        .any(|key| header_value(m, key).is_some_and(|v| !v.is_string()))
    {
        return Err(response::invalid_method("value.split", r#"",""#));
    }
    Ok(())
}
fn display_header(m: &Value, key: &str) -> String {
    match header_value(m, key) {
        Some(value) => js_label(value),
        None if key == "Subject" => "(no subject)".into(),
        None => String::new(),
    }
}

fn print_labels(m: &Value, prefix: &str) -> Result<()> {
    match &m["labelIds"] {
        Value::Array(labels) if !labels.is_empty() => {
            println!("{prefix}Labels: {}", js_join(labels, ", "))
        }
        Value::String(s) if !s.is_empty() => {
            return Err(Error(
                "UNKNOWN_ERROR",
                response::invalid_method("msg.labels.join", r#"", ""#).1,
            ));
        }
        _ => {}
    }
    Ok(())
}
fn addresses(m: &Value, k: &str) -> String {
    header(m, k)
        .split(',')
        .map(|s| s.trim_matches(js_space))
        .collect::<Vec<_>>()
        .join(", ")
}

fn mail_error(Error(code, msg): Error, id: Option<&str>, operation: &str) -> Error {
    if code == "NOT_FOUND"
        && let Some(id) = id
    {
        return Error("NOT_FOUND", format!("Message not found: {id}"));
    }
    Error("API_ERROR", format!("{operation}: {msg}"))
}
fn message_ids(message: &Value) -> Result<()> {
    require_id(message)?;
    require_field(&message["threadId"], "thread ID")
}

fn fetch(client: &Client, path: &str, id: Option<&str>) -> Result<Value> {
    client
        .request("GET", path, Value::Null)
        .map_err(|e| mail_error(e, id, "Gmail API error"))
}

// Both thread expansion and search iterate the SDK response. Validate each
// entry as it is consumed, since a search may stop partway through a page.
fn message_rows(data: &Value) -> Result<&[Value]> {
    response::present(data, "response.data.messages")?;
    let rows = &data["messages"];
    if js_truthy(rows) && !rows.is_array() && !rows.is_string() {
        return Err(js_not_iterable(rows));
    }
    Ok(items(data, "messages"))
}

fn list(client: &Client, a: &Args) -> Result<()> {
    let limit = a
        .get("limit")
        .map_or(10, |v| (decimal_number(v) as usize).min(10000));
    let mut q = a.get("query").unwrap_or("").to_string();
    for label in a.flags.get("label").into_iter().flatten() {
        q.push_str(&format!(" label:{label}"));
    }
    let query_text = q.trim_matches(js_space);
    let mut page = String::new();
    let mut seen = HashSet::new();
    let mut rows = vec![];
    let mut total = Value::Null;
    while rows.len() < limit {
        let size = (limit - rows.len()).min(500);
        let mut params = vec![("maxResults", size.to_string())];
        if !query_text.is_empty() {
            params.push(("q", query_text.into()));
        }
        if !page.is_empty() {
            // A smaller maxResults changes the request even if the cursor is reused.
            if !seen.insert((page.clone(), size)) {
                break;
            }
            params.push(("pageToken", page.clone()));
        }
        let data = View::Search
            .get(client, &query("/messages", &params))
            .map_err(|e| mail_error(e, None, "Gmail API error"))?;
        let failed = |e| mail_error(e, None, "Gmail API error");
        if !js_truthy(&total) {
            response::present(&data, "response.data.resultSizeEstimate").map_err(failed)?;
            total = data["resultSizeEstimate"].clone();
        }
        for row in message_rows(&data).map_err(failed)? {
            response::present(row, "m.id").map_err(failed)?;
            if js_truthy(&row["id"]) && js_truthy(&row["threadId"]) {
                rows.push(row.clone());
                if rows.len() == limit {
                    break;
                }
            }
        }
        if !js_truthy(&data["nextPageToken"]) {
            break;
        }
        page = js_field(&data, "nextPageToken");
    }
    if limit <= 100 {
        for m in &mut rows {
            let path = format!(
                "/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Cc&metadataHeaders=Subject&metadataHeaders=Date",
                enc(&js_field(m, "id"))
            );
            *m = View::Metadata
                .get(client, &path)
                .map_err(|e| mail_error(e, None, "Gmail API error"))?;
            validate_message(m).map_err(|e| mail_error(e, None, "Gmail API error"))?;
        }
    }
    if a.has("ids-only") {
        for m in rows {
            println!("{}", js_field(&m, "id"));
        }
        return Ok(());
    }
    let total = if js_truthy(&total) {
        js_label(&total)
    } else {
        rows.len().to_string()
    };
    println!("Messages ({} of ~{total})\n", rows.len());
    for (i, m) in rows.into_iter().enumerate() {
        println!(
            "[{}] {} | thread:{}",
            i + 1,
            js_field(&m, "id"),
            js_field(&m, "threadId")
        );
        if limit > 100 {
            println!();
            continue;
        }
        for k in ["From", "To", "Date", "Subject"] {
            if k == "To" {
                if !header(&m, k).is_empty() {
                    println!("    To: {}", addresses(&m, k))
                }
            } else if k == "Subject" || header_value(&m, k).is_some() {
                println!("    {k}: {}", display_header(&m, k));
            }
        }
        print_labels(&m, "    ")?;
        if js_truthy(&m["snippet"]) {
            println!("    > {}", js_label(&m["snippet"]))
        }
        println!();
    }
    Ok(())
}
fn download(client: &Client, a: &Args, parts: &[&Value]) -> Result<()> {
    let id = a.arg(0)?;
    let wanted = a.get("name").filter(|s| !s.is_empty());
    use std::io::{Read, Seek, Write};
    // Keep one private spool for the batch, independent of the number of files.
    let mut batch = tempfile::spooled_tempfile(1024 * 1024);
    let mut selected = Vec::new();
    let mut any = false;
    // Finish fetching the whole batch before creating output files.
    for p in parts {
        let path = format!(
            "/messages/{}/attachments/{}",
            enc(id),
            enc(&js_label(&p["body"]["attachmentId"]))
        );
        let data = View::Attachment
            .get(client, &path)
            .map_err(|e| mail_error(e, Some(id), "Gmail API error"))?;
        response::present(&data, "response.data.data").map_err(mime::api_error)?;
        if !js_truthy(&data["data"]) {
            continue;
        }
        let bytes = mime::buffer(&data["data"]).map_err(mime::api_error)?;
        any = true;
        let file = &p["filename"];
        if wanted.is_none_or(|name| file == name) {
            batch.write_all(&bytes)?;
            selected.push((file, bytes.len() as u64));
        }
    }
    if !any {
        println!("No attachments found");
        return Ok(());
    }
    if selected.is_empty() {
        return Err(Error(
            "NOT_FOUND",
            format!("Attachment not found: {}", wanted.unwrap_or_default()),
        ));
    }
    let dir = paths::resolve(a.get("output").unwrap_or("."))?;
    let multiple = selected.len() > 1;
    if multiple {
        println!("Downloading {} attachment(s)...\n", selected.len());
    }
    let mut used = HashSet::new();
    // Resolve every sender-supplied filename before writing the first file.
    let planned = selected
        .into_iter()
        .map(|(name, size)| {
            let file = crate::attachment::filename(name)?;
            let dest = dir.join(unique(&safe(file, false), &mut used));
            Ok((file, size, dest))
        })
        .collect::<Result<Vec<_>>>()?;
    batch.rewind()?;
    for (file, size, dest) in planned {
        crate::attachment::save(&dest, (&mut batch).take(size))?;
        println!(
            "Downloaded: {file}\n  Path: {}\n  Size: {}",
            dest.display(),
            format_bytes(size as f64)
        );
        if multiple {
            println!();
        }
    }
    Ok(())
}
fn get(client: &Client, a: &Args, op: &str) -> Result<()> {
    let format = if op == "export" {
        "html"
    } else {
        a.get("format").unwrap_or("text")
    };
    let raw = format == "raw";
    let id = a.arg(0)?;
    let path = format!(
        "/messages/{}?format={}",
        enc(id),
        if raw { "raw" } else { "full" }
    );
    let view = if op == "attachment" {
        View::Attachments
    } else if raw {
        View::Raw
    } else {
        View::Full
    };
    let m = view
        .get(client, &path)
        .map_err(|e| mail_error(e, Some(id), "Gmail API error"))?;
    if op == "attachment" {
        response::present(&m, "message.data.payload").map_err(mime::api_error)?;
    } else {
        validate_message(&m).map_err(mime::api_error)?;
    }
    let parts = mime::attachments(&m["payload"]).map_err(mime::api_error)?;
    if op == "attachment" {
        return download(client, a, &parts);
    }
    let bytes = mime::body(&m, format).map_err(mime::api_error)?;
    let body = String::from_utf8_lossy(&bytes);
    if op == "export" {
        return pdf::export(&m, &body, a.get("output").unwrap_or("message.pdf"));
    }
    if !a.has("body-only") {
        println!(
            "ID: {}\nThread: {}\nFrom: {}",
            js_field(&m, "id"),
            js_field(&m, "threadId"),
            display_header(&m, "From")
        );
        for k in ["To", "CC"] {
            let v = header(&m, k);
            if !v.is_empty() {
                println!("{k}: {}", addresses(&m, k));
            }
        }
        println!(
            "Date: {}\nSubject: {}",
            display_header(&m, "Date"),
            display_header(&m, "Subject")
        );
        print_labels(&m, "")?;
        if !parts.is_empty() {
            println!("Attachments: {}", parts.len());
            for p in parts {
                println!(
                    "  - {} ({}) [{}]",
                    js_label(&p["filename"]),
                    mime::size(&p["body"]["size"]),
                    js_label(&p["body"]["attachmentId"])
                );
            }
        }
        println!("---");
    }
    println!("{body}");
    Ok(())
}
pub fn prepare(a: &mut Args) -> Result<()> {
    if a.path == ["gmail", "send"] || a.path == ["gmail", "draft"] {
        return input::prepare(a);
    }
    if a.path == ["gmail", "filters", "create"] {
        labels::criteria(a)?;
    }
    if a.path == ["gmail", "archive"] || a.path == ["gmail", "label"] {
        let archive = a.path[1] == "archive";
        if !archive && !a.has("apply") && !a.has("remove") {
            return Err(invalid("Specify at least one --apply or --remove"));
        }
        if a.pos.is_empty()
            && let Some(ids) = read_stdin()?
        {
            a.pos = ids
                .split(js_space)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if a.pos.is_empty() {
            let what = if archive { "message IDs" } else { "IDs" };
            return Err(invalid(format!(
                "No {what} provided\nSuggestion: Pass IDs as args or pipe via stdin"
            )));
        }
    }
    if a.path == ["gmail", "mark"] {
        match (a.has("read"), a.has("unread")) {
            (true, true) => return Err(invalid("Cannot specify both --read and --unread")),
            (false, false) => return Err(invalid("Specify --read or --unread")),
            _ => (),
        }
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(ctx, BASE);
    execute(ctx, &client)
}
pub(super) fn execute(ctx: &Context, client: &Client) -> Result<()> {
    let op = ctx.op();
    let a = ctx.args;
    if !matches!(
        op.as_str(),
        "get"
            | "list"
            | "search"
            | "export"
            | "attachment"
            | "labels list"
            | "filters list"
            | "filters get"
    ) {
        ctx.writable(match op.as_str() {
            "send" => "send email",
            "draft" if !a.pos.is_empty() => "update draft",
            "draft" => "create draft",
            "draft delete" => "delete draft",
            "mark" => "mark email",
            "archive" => "archive email",
            "label" => "modify labels",
            "labels create" => "create label",
            "labels rename" => "rename label",
            "labels delete" => "delete label",
            "filters create" => "create filter",
            "filters delete" => "delete filter",
            other => other,
        })?;
    }
    match op.as_str() {
        "get" | "attachment" | "export" => get(client, a, &op),
        "list" | "search" => list(client, a),
        "mark" => {
            let key = if a.has("read") {
                "removeLabelIds"
            } else {
                "addLabelIds"
            };
            for id in &a.pos {
                client
                    .request(
                        "POST",
                        &format!("/messages/{}/modify", enc(id)),
                        json!({(key):["UNREAD"]}),
                    )
                    .map_err(|e| mail_error(e, Some(id), "Failed to update message"))?;
                println!(
                    "Marked {id} as {}",
                    if a.has("read") { "read" } else { "unread" }
                );
            }
            Ok(())
        }
        "send" | "draft" => compose::run(client, a, &op),
        _ => labels::run(client, a, &op),
    }
}
pub fn dry_run(a: &Args) -> Result<()> {
    batch::run(None, a, &a.path[1])
}
