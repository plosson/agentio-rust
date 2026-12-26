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
mod input;
mod labels;
mod pdf;
const BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

fn header<'a>(message: &'a Value, name: &str) -> &'a str {
    items(&message["payload"], "headers")
        .iter()
        .rev()
        .find(|h| text(h, "name").eq_ignore_ascii_case(name) && !text(h, "value").is_empty())
        .map(|h| text(h, "value"))
        .unwrap_or("")
}
// Gmail uses Buffer.from(data, "base64") for both MIME parts and
// attachments. Accept wrapped lines, either alphabet and omitted padding.
fn decode(s: &str) -> Vec<u8> {
    if let Ok(bytes) = URL64.decode(s.trim_end_matches('=')) {
        return bytes;
    }
    use base64::{
        alphabet,
        engine::general_purpose::{GeneralPurpose, NO_PAD},
    };
    const RELAXED: GeneralPurpose = GeneralPurpose::new(
        &alphabet::URL_SAFE,
        NO_PAD.with_decode_allow_trailing_bits(true),
    );
    let mut clean: Vec<_> = s
        .bytes()
        .take_while(|b| *b != b'=')
        .filter_map(|b| match b {
            b'+' => Some(b'-'),
            b'/' => Some(b'_'),
            b'-' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => Some(b),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    RELAXED.decode(clean).unwrap_or_default()
}
fn part(p: &Value, mime: &str) -> Option<Vec<u8>> {
    if p["mimeType"] == mime
        && let Some(s) = p["body"]["data"].as_str().filter(|s| !s.is_empty())
    {
        let bytes = decode(s);
        return (!bytes.is_empty()).then_some(bytes);
    }
    items(p, "parts").iter().find_map(|child| part(child, mime))
}
fn attachments<'a>(p: &'a Value, out: &mut Vec<&'a Value>) {
    if !text(p, "filename").is_empty() && !text(&p["body"], "attachmentId").is_empty() {
        out.push(p);
    }
    for child in items(p, "parts") {
        attachments(child, out);
    }
}
fn size(n: usize) -> String {
    let mut value = n as f64;
    let mut unit = "B";
    for u in ["KB", "MB", "GB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = u;
    }
    format!("{} {unit}", (value * 10.).round() / 10.)
}
fn labels(m: &Value) -> String {
    items(m, "labelIds")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}
fn addresses(m: &Value, k: &str) -> String {
    header(m, k)
        .split(',')
        .map(str::trim)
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
        return Err(Error("API_ERROR", format!("{rows} is not iterable")));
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
        let mut params = vec![("maxResults", (limit - rows.len()).min(500).to_string())];
        if !query_text.is_empty() {
            params.push(("q", query_text.into()));
        }
        if !page.is_empty() {
            params.push(("pageToken", page.clone()));
        }
        let data = fetch(client, &query("/messages", &params), None)?;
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
        if !seen.insert(page.clone()) {
            break;
        }
    }
    if limit <= 100 {
        for m in &mut rows {
            let path = format!(
                "/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Cc&metadataHeaders=Subject&metadataHeaders=Date",
                enc(&js_field(m, "id"))
            );
            *m = fetch(client, &path, None)?;
            message_ids(m).map_err(|e| mail_error(e, None, "Gmail API error"))?;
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
            let v = header(&m, k);
            if !v.is_empty() {
                println!(
                    "    {k}: {}",
                    if k == "To" {
                        addresses(&m, k)
                    } else {
                        v.into()
                    }
                );
            } else if k == "Subject" && limit <= 100 {
                println!("    Subject: (no subject)");
            }
        }
        let ls = labels(&m);
        if !ls.is_empty() {
            println!("    Labels: {ls}");
        }
        if let Some(s) = m["snippet"].as_str().filter(|s| !s.is_empty()) {
            println!("    > {s}");
        }
        println!();
    }
    Ok(())
}
fn download(client: &Client, a: &Args, parts: &[&Value]) -> Result<()> {
    let id = a.arg(0)?;
    let wanted = a.get("name").filter(|s| !s.is_empty());
    let mut selected = Vec::new();
    let mut any = false;
    // Finish fetching the whole batch before creating output files.
    for p in parts {
        let path = format!(
            "/messages/{}/attachments/{}",
            enc(id),
            enc(text(&p["body"], "attachmentId"))
        );
        let data = fetch(client, &path, Some(id))?;
        let encoded = text(&data, "data");
        if encoded.is_empty() {
            continue;
        }
        any = true;
        let file = text(p, "filename");
        if wanted.is_none_or(|name| name == file) {
            selected.push((file, decode(encoded)));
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
    for (file, bytes) in selected {
        let dest = dir.join(unique(&safe(file, false), &mut used));
        crate::attachment::save(&dest, bytes.as_slice())?;
        println!(
            "Downloaded: {file}\n  Path: {}\n  Size: {}",
            dest.display(),
            size(bytes.len())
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
    let m = fetch(
        client,
        &format!(
            "/messages/{}?format={}",
            enc(a.arg(0)?),
            if raw { "raw" } else { "full" }
        ),
        Some(a.arg(0)?),
    )?;
    let mut parts = vec![];
    attachments(&m["payload"], &mut parts);
    if op == "attachment" {
        return download(client, a, &parts);
    }
    message_ids(&m).map_err(|e| mail_error(e, None, "Gmail API error"))?;
    let (main, fallback) = if format == "html" {
        ("text/html", "text/plain")
    } else {
        ("text/plain", "text/html")
    };
    let bytes = if raw {
        decode(text(&m, "raw"))
    } else {
        part(&m["payload"], main)
            .or_else(|| part(&m["payload"], fallback))
            .unwrap_or_default()
    };
    let body = String::from_utf8_lossy(&bytes);
    if op == "export" {
        return pdf::export(&m, &body, a.get("output").unwrap_or("message.pdf"));
    }
    if !a.has("body-only") {
        println!(
            "ID: {}\nThread: {}\nFrom: {}",
            text(&m, "id"),
            text(&m, "threadId"),
            header(&m, "From")
        );
        for k in ["To", "CC"] {
            let v = header(&m, k);
            if !v.is_empty() {
                println!("{k}: {}", addresses(&m, k));
            }
        }
        let subject = header(&m, "Subject");
        println!(
            "Date: {}\nSubject: {}",
            header(&m, "Date"),
            if subject.is_empty() {
                "(no subject)"
            } else {
                subject
            }
        );
        let ls = labels(&m);
        if !ls.is_empty() {
            println!("Labels: {ls}");
        }
        if !parts.is_empty() {
            println!("Attachments: {}", parts.len());
            for p in parts {
                println!(
                    "  - {} ({}) [{}]",
                    text(p, "filename"),
                    size(p["body"]["size"].as_u64().unwrap_or_default() as usize),
                    text(&p["body"], "attachmentId")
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
