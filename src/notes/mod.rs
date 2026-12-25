use crate::{
    cli::*,
    google::{items, text},
    profiles,
    services::encode_component,
};
use serde_json::{Value, json};
use std::io::IsTerminal;

mod client;
mod markdown;
mod output;
use client::Client;

pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let raw = match a.get("url") {
        Some(v) => v.to_owned(),
        None => {
            eprintln!("For example https://mac-mini.example.ts.net");
            prompt("? Notes server URL", false)?
        }
    };
    let base = server_answer("Notes server URL", &raw)?;
    let key = match a.get("api-key") {
        Some(v) => v.trim().to_owned(),
        None => prompt("? API key", true)?,
    };
    if key.is_empty() {
        return Err(invalid("API key is required"));
    }
    let credentials = json!({"baseUrl":base,"apiKey":key});
    let client = Client::new(&credentials)?;
    let version = client.health()?;
    let uri = url::Url::parse(&base).map_err(|_| invalid("Invalid URL"))?;
    let host = uri.host_str().ok_or_else(|| invalid("Missing hostname"))?;
    let default = if host.contains(':') || host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else {
        host.split('.').next().unwrap_or(host)
    };
    let authority = &uri[url::Position::BeforeHost..url::Position::AfterPort];
    let mut info = format!("Connected to {authority} (apple-notes-api {version})");
    match client.request("GET", "/v1/folders", Value::Null) {
        Ok(data) => {
            let n = items(&data, "folders").len();
            info.push_str(&format!(", {n} folder{}", if n == 1 { "" } else { "s" }))
        }
        Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
        Err(e) => {
            let reason = e.1.split("\nSuggestion: ").next().unwrap_or_default();
            eprintln!("Warning: the API key works, but Notes.app did not answer: {reason}");
            eprintln!(
                "Check the Mac (Automation permission for Notes, or a busy Notes.app), then run: agentio notes folders"
            );
        }
    }
    profiles::add(store, a, "notes", default, credentials, Some(&info))?;
    Ok(())
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let client = Client::new(c)?;
    client.request("GET", "/v1/folders", Value::Null)?;
    Ok(client.base.into())
}

fn body(a: &Args) -> Result<Option<String>> {
    let mut inferred = "markdown";
    let content = match (a.get("body"), a.get("file")) {
        (Some(_), Some(_)) => return Err(invalid("Pass either --body or --file, not both")),
        (Some(b), None) => b.to_owned(),
        (None, Some("-")) => {
            let mut input = Vec::new();
            if !std::io::stdin().is_terminal() {
                use std::io::Read;
                std::io::stdin().read_to_end(&mut input)?;
            }
            if input.is_empty() {
                return Err(invalid(
                    "--file - reads the body from stdin, but nothing was piped in",
                ));
            }
            String::from_utf8_lossy(&input).trim().to_owned()
        }
        (None, Some(path)) => {
            let info =
                std::fs::metadata(path).map_err(|_| invalid(format!("File not found: {path}")))?;
            if info.is_dir() {
                return Err(invalid(format!("{path} is a directory, not a file")));
            }
            let data = std::fs::read(path).map_err(|_| invalid(format!("Cannot read {path}")))?;
            inferred = match std::path::Path::new(path)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "txt" => "text",
                "html" | "htm" => "html",
                _ => "markdown",
            };
            String::from_utf8_lossy(&data).into_owned()
        }
        (None, None) if a.has("format") => {
            return Err(invalid(
                "--format needs a body\nSuggestion: Pass --body or --file",
            ));
        }
        _ => return Ok(None),
    };
    let html = match a.get("format").unwrap_or(inferred) {
        "html" => content,
        "text" => content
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
        "markdown" => markdown::render(&content),
        fmt => {
            return Err(invalid(format!(
                "--format must be markdown, html or text, not \"{fmt}\""
            )));
        }
    };
    Ok(Some(html))
}

// Read the body once, before profile resolution, including explicit stdin input.
pub fn prepare(a: &mut Args) -> Result<()> {
    let Some(op) = a.path.get(1).map(String::as_str) else {
        return Ok(());
    };
    if op == "search" && a.arg(0)?.trim().is_empty() {
        return Err(invalid("The search text is empty"));
    }
    if let Some(raw) = a.get("limit") {
        let n = raw
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| raw.trim().bytes().all(|c| c.is_ascii_digit()) && (1..=1000).contains(n))
            .ok_or_else(|| {
                invalid(format!(
                    "--limit must be a whole number from 1 to 1000, not \"{raw}\""
                ))
            })?;
        a.flags.insert("limit".into(), vec![n.to_string()]);
    }
    for key in ["title", "folder"] {
        if a.get(key).is_some_and(|s| s.trim().is_empty()) {
            return Err(invalid(format!("--{key} cannot be empty")));
        }
    }
    if op == "get"
        && let Some(fmt) = a.get("format")
        && !matches!(fmt, "html" | "text" | "markdown")
    {
        return Err(invalid(format!(
            "--format must be markdown, text or html, not \"{fmt}\""
        )));
    }
    if matches!(op, "create" | "update")
        && let Some(html) = body(a)?
    {
        a.flags.insert("body".into(), vec![html]);
    }
    Ok(())
}

pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    if matches!(op, "create" | "update" | "delete") {
        ctx.writable(&format!("{op} a note"))?
    }
    let client = Client::new(ctx.credentials)?;
    let mut path = "/v1/notes".to_owned();
    let mut payload = Value::Null;
    let method = match op {
        "folders" => {
            path = "/v1/folders".into();
            "GET"
        }
        "list" | "search" => {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            if let Some(folder) = a.get("folder") {
                query.append_pair("folder", folder);
            }
            if op == "search" {
                query.append_pair("q", a.arg(0)?);
            }
            if let Some(n) = a.get("limit") {
                query.append_pair("limit", n);
            }
            let qs = query.finish();
            if !qs.is_empty() {
                path.push('?');
                path.push_str(&qs);
            }
            "GET"
        }
        "create" | "update" => {
            payload = json!({});
            for (key, field) in [("title", "name"), ("body", "body"), ("folder", "folder")] {
                if let Some(s) = a.get(key) {
                    payload[field] = s.into();
                }
            }
            if op == "create" {
                if !a.has("body") {
                    payload["body"] = "".into()
                }
                "POST"
            } else {
                if payload == json!({}) {
                    return Err(invalid(
                        "Nothing to update\nSuggestion: Pass --title, --body, --file or --folder",
                    ));
                }
                "PATCH"
            }
        }
        "get" => "GET",
        "delete" => "DELETE",
        _ => return Err(invalid("Unknown Notes operation")),
    };
    if matches!(op, "get" | "update" | "delete") {
        let id = a.arg(0)?.trim();
        if matches!(id, "" | "." | "..") {
            return Err(invalid(
                "A note id is required\nSuggestion: Note ids look like x-coredata://…; see: agentio notes list",
            ));
        }
        path.push('/');
        path.push_str(&encode_component(id))
    }
    output::print(a, op, client.request(method, &path, payload)?)
}
