use crate::cli::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::{fs, io::Read, time::Duration};

fn encode(s: &str) -> String {
    utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()
}
pub fn input(file: &str) -> Result<String> {
    if file != "-" {
        return Ok(fs::read_to_string(file)?);
    }
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s)
}
pub fn request(method: &str, url: &str, token: Option<&str>, body: Value) -> Result<Value> {
    request_meta(method, url, token, body).map(|(_, _, v)| v)
}
pub fn request_meta(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<(u16, ureq::http::HeaderMap, Value)> {
    let mut res = request_raw(method, url, token, body)?;
    let status = res.status().as_u16();
    let raw = res
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| Error("API_ERROR", "Cannot read response".into()))?;
    if !(200..300).contains(&status) {
        let code = match status {
            401 => "AUTH_FAILED",
            403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            429 => "RATE_LIMITED",
            _ => "API_ERROR",
        };
        return Err(Error(code, format!("Service returned HTTP {status}")));
    }
    if raw.trim() == "ok" || raw.is_empty() {
        return Ok((status, res.headers().clone(), json!({"ok":true})));
    }
    serde_json::from_str(&raw)
        .map(|v| (status, res.headers().clone(), v))
        .map_err(|_| Error("API_ERROR", "Invalid JSON response".into()))
}

pub fn setup_notes(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let base = a
        .get("url")
        .ok_or_else(|| invalid("Missing --url"))?
        .trim_end_matches('/');
    let key = a
        .get("api-key")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid("Missing --api-key"))?;
    crate::keys::origin(base)?;
    let health = request("GET", &format!("{base}/health"), None, Value::Null)?;
    if health["platform"] != "darwin" {
        return Err(config("Notes requires a macOS server"));
    }
    let folders = request("GET", &format!("{base}/v1/folders"), Some(key), Value::Null);
    let uri = base
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid URL"))?;
    let host = uri.host().ok_or_else(|| invalid("Missing hostname"))?;
    let default = if host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else {
        host.split('.').next().unwrap_or(host)
    };
    let mut info = format!(
        "Connected to {} (apple-notes-api {})",
        uri.authority().unwrap(),
        health["version"].as_str().unwrap_or("undefined")
    );
    match folders {
        Ok(v) => {
            let n = crate::google::items(&v, "folders").len();
            info.push_str(&format!(", {n} folder{}", if n == 1 { "" } else { "s" }));
        }
        Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
        Err(e) => {
            eprintln!(
                "Warning: the API key works, but Notes.app did not answer: {}",
                e.1
            );
            eprintln!(
                "Check the Mac (Automation permission for Notes, or a busy Notes.app), then run: agentio notes folders"
            );
        }
    }
    crate::profiles::add(
        store,
        a,
        "notes",
        default,
        json!({"baseUrl":base,"apiKey":key}),
        Some(&info),
    )?;
    Ok(())
}
fn body(a: &Args) -> Result<Option<String>> {
    if a.has("body") && a.has("file") {
        return Err(invalid("Pass either --body or --file"));
    }
    let file = a.get("file");
    let text = if let Some(f) = file {
        input(f)?
    } else if let Some(b) = a.get("body") {
        b.into()
    } else if a.has("format") {
        return Err(invalid("--format needs a body"));
    } else {
        return Ok(None);
    };
    let ext = file
        .unwrap_or("")
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let inferred = match ext.as_str() {
        "txt" => "text",
        "html" | "htm" => "html",
        _ => "markdown",
    };
    Ok(Some(match a.get("format").unwrap_or(inferred) {
        "html" => text,
        "text" => text
            .replace("\r\n", "\n")
            .split('\n')
            .map(|s| {
                if s.is_empty() {
                    "<div><br></div>".to_owned()
                } else {
                    format!(
                        "<div>{}</div>",
                        s.replace('&', "&amp;")
                            .replace('<', "&lt;")
                            .replace('>', "&gt;")
                            .replace('"', "&quot;")
                    )
                }
            })
            .collect(),
        "markdown" => {
            let mut html = String::new();
            pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new(&text));
            html.trim().into()
        }
        _ => return Err(invalid("Invalid note format")),
    }))
}
fn summary(n: &Value) {
    println!(
        "{}\n  ID: {}",
        n["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(untitled)"),
        n["id"].as_str().unwrap_or_default()
    );
    for (field, label) in [("folder", "Folder"), ("modified", "Modified")] {
        if let Some(v) = n[field].as_str() {
            println!("  {label}: {v}");
        }
    }
}
fn notes(a: &Args, op: &str, c: &Value) -> Result<()> {
    let base = c["baseUrl"]
        .as_str()
        .ok_or_else(|| config("Missing Notes URL"))?
        .trim_end_matches('/');
    let key = c["apiKey"]
        .as_str()
        .ok_or_else(|| config("Missing Notes API key"))?;
    let mut path = format!("{base}/v1/notes");
    let mut payload = json!({});
    if matches!(op, "get" | "update" | "delete") {
        path.push_str(&format!("/{}", encode(a.arg(0)?.trim())));
    }
    if matches!(op, "list" | "search") {
        let mut query = vec![];
        if let Some(f) = a.get("folder") {
            query.push(format!("folder={}", encode(f)));
        }
        if op == "search" {
            query.push(format!("q={}", encode(a.arg(0)?)));
        }
        if let Some(limit) = a.get("limit") {
            let n = limit
                .parse::<usize>()
                .ok()
                .filter(|v| (1..=1000).contains(v))
                .ok_or_else(|| invalid("Invalid limit"))?;
            query.push(format!("limit={n}"));
        }
        if !query.is_empty() {
            path.push('?');
            path.push_str(&query.join("&"));
        }
    }
    if matches!(op, "create" | "update") {
        for (flag, k) in [("title", "name"), ("folder", "folder")] {
            if let Some(v) = a.get(flag) {
                if v.trim().is_empty() {
                    return Err(invalid("Empty title or folder"));
                }
                payload[k] = v.into();
            }
        }
        if let Some(html) = body(a)? {
            payload["body"] = html.into();
        } else if op == "create" {
            payload["body"] = "".into();
        }
        if payload == json!({}) {
            return Err(invalid("Nothing to update"));
        }
    }
    let method = match op {
        "folders" => {
            path = format!("{base}/v1/folders");
            "GET"
        }
        "get" | "list" | "search" => "GET",
        "create" => "POST",
        "update" => "PATCH",
        "delete" => "DELETE",
        _ => return Err(invalid("Unknown Notes operation")),
    };
    let mut out = request(method, &path, Some(key), payload)?;
    if op == "delete" {
        let id = out["id"].as_str().unwrap_or(a.arg(0)?);
        if a.has("json") {
            println!("{:#}", json!({"id":id,"deleted":true}));
        } else {
            println!("Moved to Recently Deleted: {id}");
        }
        return Ok(());
    }
    if matches!(op, "create" | "update" | "get") {
        out = out["note"].take();
        if !out.is_object() {
            return Err(Error("API_ERROR", "Missing note".into()));
        }
        if op != "get" {
            out.as_object_mut().unwrap().retain(|k, _| {
                matches!(
                    k.as_str(),
                    "id" | "name" | "folder" | "created" | "modified"
                )
            });
        }
    }
    if a.has("json") {
        println!("{out:#}");
        return Ok(());
    }
    match op {
        "folders" => {
            let folders = out["folders"]
                .as_array()
                .ok_or_else(|| config("Missing folders"))?;
            if folders.is_empty() {
                println!("No folders");
            } else {
                println!("Folders ({})\n", folders.len());
            }
            for f in folders {
                println!(
                    "{}{}\n  ID: {}",
                    f["name"].as_str().unwrap_or_default(),
                    f["account"]
                        .as_str()
                        .map(|v| format!(" ({v})"))
                        .unwrap_or_default(),
                    f["id"].as_str().unwrap_or_default()
                );
            }
        }
        "search" | "list" => {
            let notes = out["notes"]
                .as_array()
                .ok_or_else(|| config("Missing notes"))?;
            if notes.is_empty() {
                println!("No notes found");
            } else {
                println!("Notes ({})\n", notes.len());
            }
            for n in notes {
                summary(n);
                println!();
            }
        }
        "get" => {
            let field = match a.get("format").unwrap_or("markdown") {
                "html" => "bodyHtml",
                "text" => "body",
                "markdown" => "bodyMarkdown",
                _ => return Err(invalid("Invalid format")),
            };
            summary(&out);
            if let Some(v) = out["created"].as_str() {
                println!("  Created: {v}");
            }
            println!("---\n{}", out[field].as_str().unwrap_or_default());
        }
        _ => {
            println!(
                "{} note",
                if op == "create" { "Created" } else { "Updated" }
            );
            summary(&out);
        }
    }
    Ok(())
}

pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    let c = ctx.credentials;
    let svc = ctx.service;
    if svc == "notes" && matches!(op, "create" | "update" | "delete") {
        ctx.writable(&format!("{op} a note"))?;
    }
    match (svc, op) {
        ("notes", _) => notes(a, op, c),
        _ => Err(invalid("Unknown service operation")),
    }
}

pub fn validate(id: &str, c: &Value) -> Result<String> {
    let base = crate::google::text(c, "baseUrl").trim_end_matches('/');
    let (path, key) = if id == "memory" {
        ("healthcheck", "token")
    } else {
        ("v1/folders", "apiKey")
    };
    let v = request(
        "GET",
        &format!("{base}/{path}"),
        c[key].as_str(),
        Value::Null,
    )?;
    if id == "memory" && v["status"] != "healthy" {
        return Err(config("Invalid Graphiti health response"));
    }
    Ok(base.into())
}

pub(crate) fn request_raw(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<ureq::http::Response<ureq::Body>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    macro_rules! auth {
        ($req:expr) => {{
            let req = $req.header("Accept", "application/json");
            if let Some(token) = token {
                req.header("Authorization", format!("Bearer {token}"))
            } else {
                req
            }
        }};
    }
    match method {
        "GET" => auth!(agent.get(url)).call(),
        "PUT" => auth!(agent.put(url)).send_json(body),
        "POST" if body.is_null() => auth!(agent.post(url)).send_empty(),
        "POST" => auth!(agent.post(url)).send_json(body),
        "PATCH" if body.is_null() => auth!(agent.patch(url)).send_empty(),
        "PATCH" => auth!(agent.patch(url)).send_json(body),
        "DELETE" => auth!(agent.delete(url)).call(),
        _ => return Err(invalid("Unsupported HTTP method")),
    }
    .map_err(|_| Error("NETWORK_ERROR", "Service request failed".into()))
}
