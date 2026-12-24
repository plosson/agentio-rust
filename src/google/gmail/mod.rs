use super::*;
use crate::attachment::{safe, unique};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as URL64},
};
use std::collections::HashSet;
use std::{fs, io::IsTerminal, path::Path};
mod batch;
mod compose;
mod labels;
const BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

fn header<'a>(message: &'a Value, name: &str) -> &'a str {
    items(&message["payload"], "headers")
        .iter()
        .rev()
        .find(|h| text(h, "name").eq_ignore_ascii_case(name) && !text(h, "value").is_empty())
        .map(|h| text(h, "value"))
        .unwrap_or("")
}
fn decode(s: &str) -> Result<Vec<u8>> {
    URL64
        .decode(s.trim_end_matches('='))
        .or_else(|_| STANDARD.decode(s))
        .map_err(|_| Error("API_ERROR", "Invalid encoded message data".into()))
}
fn part<'a>(p: &'a Value, mime: &str) -> Option<&'a str> {
    if p["mimeType"] == mime
        && let Some(s) = p["body"]["data"].as_str().filter(|s| !s.is_empty())
    {
        return Some(s);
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
fn fetch(client: &Client, path: &str, id: Option<&str>) -> Result<Value> {
    client
        .request("GET", path, Value::Null)
        .map_err(|e| mail_error(e, id, "Gmail API error"))
}

fn list(client: &Client, a: &Args) -> Result<()> {
    let limit = a.get("limit").map_or(10, |v| {
        decimal(v).unwrap_or_default().clamp(0, 10000) as usize
    });
    let mut q = a.get("query").unwrap_or("").to_string();
    for label in a.flags.get("label").into_iter().flatten() {
        q.push_str(&format!(" label:{label}"));
    }
    let mut page = String::new();
    let mut seen = HashSet::new();
    let mut rows = vec![];
    let mut total = 0;
    while rows.len() < limit {
        let mut params = vec![("maxResults", (limit - rows.len()).min(500).to_string())];
        if !q.trim().is_empty() {
            params.push(("q", q.trim().into()));
        }
        if !page.is_empty() {
            params.push(("pageToken", page.clone()));
        }
        let data = fetch(client, &query("/messages", &params), None)?;
        if total == 0 {
            total = data["resultSizeEstimate"].as_u64().unwrap_or_default();
        }
        rows.extend(
            items(&data, "messages")
                .iter()
                .filter(|v| !text(v, "id").is_empty() && !text(v, "threadId").is_empty())
                .take(limit - rows.len())
                .cloned(),
        );
        let next = text(&data, "nextPageToken");
        if next.is_empty() || !seen.insert(next.to_owned()) {
            break;
        }
        page = next.into();
    }
    if limit <= 100 {
        for m in &mut rows {
            let path = format!(
                "/messages/{}?format=metadata&metadataHeaders=From&metadataHeaders=To&metadataHeaders=Cc&metadataHeaders=Subject&metadataHeaders=Date",
                enc(text(m, "id"))
            );
            *m = fetch(client, &path, None)?;
        }
    }
    if a.has("ids-only") {
        for m in rows {
            println!("{}", text(&m, "id"));
        }
        return Ok(());
    }
    if total == 0 {
        total = rows.len() as u64;
    }
    println!("Messages ({} of ~{total})\n", rows.len());
    for (i, m) in rows.into_iter().enumerate() {
        println!(
            "[{}] {} | thread:{}",
            i + 1,
            text(&m, "id"),
            text(&m, "threadId")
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
            selected.push((file, decode(encoded)?));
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
    let dir = std::path::absolute(a.get("output").unwrap_or("."))?;
    let multiple = selected.len() > 1;
    if multiple {
        println!("Downloading {} attachment(s)...\n", selected.len());
    }
    let mut used = HashSet::new();
    for (file, bytes) in selected {
        let dest = dir.join(unique(&safe(file, false), &mut used));
        crate::store::private(&dest, &bytes, false)?;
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
fn export(m: &Value, body: &str, a: &Args) -> Result<()> {
    let output = a.get("output").unwrap_or("message.pdf");
    let dest = std::env::current_dir()?.join(output);
    let tmp = tempfile::tempdir()?;
    let html = tmp.path().join("message.html");
    let mut page = String::from(
        "<!DOCTYPE html><meta charset=utf-8><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; img-src data:\">",
    );
    for k in ["Subject", "From", "To", "Date"] {
        page.push_str(&format!(
            "<div><b>{k}:</b> {}</div>",
            header(m, k)
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        ));
    }
    page.push_str("<hr>");
    page.push_str(body);
    fs::write(&html, page)?;
    for binary in [
        "google-chrome",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
    ] {
        let result = std::process::Command::new(binary)
            .args(["--headless=new", "--disable-gpu", "--no-pdf-header-footer"])
            .arg(format!("--user-data-dir={}", tmp.path().display()))
            .arg(format!("--print-to-pdf={}", dest.display()))
            .arg(&html)
            .output();
        match result {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(out) if out.status.success() && dest.exists() => {
                println!("Exported to {output}");
                return Ok(());
            }
            _ => return Err(Error("API_ERROR", "Chrome PDF export failed".into())),
        }
    }
    Err(Error(
        "NOT_FOUND",
        "Chrome/Chromium not found\nSuggestion: Install Google Chrome, Chromium, or Microsoft Edge"
            .into(),
    ))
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
    let (main, fallback) = if format == "html" {
        ("text/html", "text/plain")
    } else {
        ("text/plain", "text/html")
    };
    let encoded = if raw {
        text(&m, "raw")
    } else {
        part(&m["payload"], main)
            .or_else(|| part(&m["payload"], fallback))
            .unwrap_or("")
    };
    let bytes = decode(encoded)?;
    let body = String::from_utf8_lossy(&bytes);
    if op == "export" {
        return export(&m, &body, a);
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
    if a.path == ["gmail", "filters", "create"] {
        labels::criteria(a)?;
    }
    if a.path == ["gmail", "archive"] || a.path == ["gmail", "label"] {
        let archive = a.path[1] == "archive";
        if !archive && !a.has("apply") && !a.has("remove") {
            return Err(invalid("Specify at least one --apply or --remove"));
        }
        if a.pos.is_empty() && !std::io::stdin().is_terminal() {
            a.pos = std::io::read_to_string(std::io::stdin())?
                .split_whitespace()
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
    let client = Client::new(ctx, BASE)?;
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
