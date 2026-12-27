use crate::services::fields::{
    Fields,
    Shape::{Keep, Length, Object, Output, Rows},
};
use crate::{cli::*, google::text, profiles, services::encode_component};
use serde_json::{Value, json};

mod client;
mod emphasis;
mod links;
mod markdown;
mod output;
use client::Client;

// JavaScript reports a string's UTF-16 length but iterates its code points.
// Missing collections default to [] in the Notes client.
fn collection_length(rows: &Value) -> Option<Value> {
    match rows {
        Value::Null => Some(0.into()),
        Value::Array(values) => Some(values.len().into()),
        Value::String(s) => Some(s.encode_utf16().count().into()),
        _ => rows.get("length").cloned(),
    }
}

pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let base = setup::answer_or_ask(
        &json!({"label":"Notes server URL","kind":"url","help":"For example https://mac-mini.example.ts.net"}),
        a.get("url"),
    )?;
    let key = setup::answer_or_ask(
        &json!({"label":"API key","kind":"secret"}),
        a.get("api-key"),
    )?;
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
    match client.request("GET", "/v1/folders", Value::Null, &[("folders", Length)]) {
        Ok(data) => {
            let count = collection_length(&data["folders"]);
            let suffix = if count.as_ref().and_then(Value::as_f64) == Some(1.) {
                ""
            } else {
                "s"
            };
            let n = count
                .as_ref()
                .map(js_label)
                .unwrap_or_else(|| "undefined".into());
            info.push_str(&format!(", {n} folder{suffix}"))
        }
        Err(e) if e.0 == "AUTH_FAILED" => return Err(e),
        Err(e) => {
            let reason = e.message();
            eprintln!("Warning: the API key works, but Notes.app did not answer: {reason}");
            eprintln!(
                "Check the Mac (Automation permission for Notes, or a busy Notes.app), then run: agentio notes folders"
            );
        }
    }
    Ok(profiles::SetupResult::new(
        default,
        credentials,
        Some(&info),
    ))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let key = js_field(c, "apiKey");
    let client = Client::probe(c, &key)?;
    client.request("GET", "/v1/folders", Value::Null, &[])?;
    Ok(client.base.into())
}

fn body(a: &Args) -> Result<Option<String>> {
    let mut inferred = "markdown";
    let content = match (a.get("body"), a.get("file")) {
        (Some(_), Some(_)) => return Err(invalid("Pass either --body or --file, not both")),
        (Some(b), None) => b.to_owned(),
        (None, Some("-")) => read_stdin()?.ok_or_else(|| {
            invalid("--file - reads the body from stdin, but nothing was piped in")
        })?,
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
    if op == "search" && a.arg(0)?.trim_matches(js_space).is_empty() {
        return Err(invalid("The search text is empty"));
    }
    if let Some(raw) = a.get("limit") {
        let n = raw
            .trim_matches(js_space)
            .parse::<usize>()
            .ok()
            .filter(|n| {
                raw.trim_matches(js_space)
                    .bytes()
                    .all(|c| c.is_ascii_digit())
                    && (1..=1000).contains(n)
            })
            .ok_or_else(|| {
                invalid(format!(
                    "--limit must be a whole number from 1 to 1000, not \"{raw}\""
                ))
            })?;
        a.flags.insert("limit".into(), vec![n.to_string()]);
    }
    for key in ["title", "folder"] {
        if a.get(key)
            .is_some_and(|s| s.trim_matches(js_space).is_empty())
        {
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
                } else if key == "body" && op == "create" {
                    payload[field] = "".into();
                }
            }
            if op == "create" {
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
        let id = a.arg(0)?.trim_matches(js_space);
        if matches!(id, "" | "." | "..") {
            return Err(invalid(
                "A note id is required\nSuggestion: Note ids look like x-coredata://…; see: agentio notes list",
            ));
        }
        path.push('/');
        path.push_str(&encode_component(id))
    }
    const SUMMARY: Fields = &[
        ("id", Keep),
        ("name", Keep),
        ("folder", Keep),
        ("created", Keep),
        ("modified", Keep),
    ];
    let fields: Fields = match op {
        "delete" => &[("id", Keep)],
        "create" | "update" => &[("note", Object(SUMMARY))],
        "folders" if a.has("json") => &[("folders", Output)],
        "folders" => &[(
            "folders",
            Rows(&[("id", Keep), ("name", Keep), ("account", Keep)]),
        )],
        "list" | "search" if a.has("json") => &[("notes", Output)],
        "list" | "search" => &[("notes", Rows(SUMMARY))],
        "get" if a.has("json") => &[("note", Output)],
        "get" => &[(
            "note",
            Object(&[
                ("id", Keep),
                ("name", Keep),
                ("folder", Keep),
                ("created", Keep),
                ("modified", Keep),
                ("body", Keep),
                ("bodyHtml", Keep),
                ("bodyMarkdown", Keep),
            ]),
        )],
        _ => unreachable!(),
    };
    output::print(a, op, client.request(method, &path, payload, fields)?)
}
