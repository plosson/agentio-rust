use super::*;
use std::collections::HashSet;
use ureq::http::Response;

pub fn prepare(a: &mut Args) -> Result<()> {
    let file = a.get("file").filter(|p| !p.is_empty());
    match a.path.get(1).map(String::as_str) {
        Some(op @ ("create" | "update")) => {
            let create = op == "create";
            let inline = a.get("content");
            if inline.is_some() && file.is_some() {
                return Err(invalid("--content and --file are mutually exclusive"));
            }
            let content = if let Some(path) = file {
                Some(fs::read_to_string(path)?)
            } else if let Some(value) = inline.filter(|v| !create || !v.is_empty()) {
                Some(value.to_string())
            } else if !io::stdin().is_terminal() {
                let piped = io::read_to_string(io::stdin())?;
                (!piped.is_empty()).then(|| piped.trim().to_owned())
            } else {
                None
            };
            // Missing input must never be treated as an explicit empty replacement.
            let Some(value) = content.filter(|s| !create || !s.is_empty()) else {
                let hint = if create {
                    "Provide --content or pipe markdown via stdin"
                } else {
                    "Provide --content, --file, or pipe markdown via stdin"
                };
                return Err(invalid(format!("No content provided\nSuggestion: {hint}")));
            };
            a.flags.insert("content".into(), vec![value]);
        }
        Some("structure") if a.get("tab").is_some_and(|s| !s.is_empty()) && a.has("all-tabs") => {
            return Err(invalid("--tab and --all-tabs are mutually exclusive"));
        }
        Some("batch") => {
            let source = match (a.get("requests-json").filter(|v| !v.is_empty()), file) {
                (None, None) => return Err(invalid("Provide --requests-json or --file")),
                (Some(_), Some(_)) => {
                    return Err(invalid("--requests-json and --file are mutually exclusive"));
                }
                (Some(json), None) => json.to_owned(),
                (None, Some(path)) => fs::read_to_string(path)?,
            };
            if !parse(&source)?.is_array() {
                return Err(invalid("Input must be a JSON array of Request objects"));
            }
            a.flags.insert("requests-json".into(), vec![source]);
        }
        _ => (),
    }
    Ok(())
}

type Reply = Response<ureq::Body>;
fn checked(mut reply: Reply, op: &str, token: &str) -> Result<Reply> {
    let status = reply.status().as_u16();
    if (200..300).contains(&status) {
        return Ok(reply);
    }
    let error = reply
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json::<Value>()
        .unwrap_or_default();
    if op == "check write access to document" {
        let refusal = match error["error"]["errors"][0]["reason"].as_str() {
            Some("appNotAuthorizedToFile") => Some(concat!(
                "agentio may not write this document: the profile was signed in with the older drive.file scope",
                "\nSuggestion: Run: agentio profile reauth gdocs <profile>"
            )),
            Some("insufficientFilePermissions") => {
                Some("You do not have edit access to this document")
            }
            _ => None,
        };
        if let Some(message) = refusal {
            return Err(Error("PERMISSION_DENIED", message.into()));
        }
    }
    let (code, message) = match status {
        401 => ("AUTH_FAILED", "OAuth token expired or invalid"),
        403 => (
            "PERMISSION_DENIED",
            "Insufficient permissions to access this document",
        ),
        404 => ("NOT_FOUND", "Document not found"),
        429 => (
            "RATE_LIMITED",
            "Rate limit exceeded, please try again later",
        ),
        _ => (
            "API_ERROR",
            error["error"]["message"]
                .as_str()
                .filter(|s| !s.is_empty() && !s.contains(token))
                .unwrap_or("Google API error"),
        ),
    };
    Err(Error(code, format!("Failed to {op}: {message}")))
}
fn request(client: &Client, method: &str, path: &str, payload: Value, op: &str) -> Result<Value> {
    let reply = services::request_raw(
        method,
        &format!("{}{path}", client.base),
        Some(client.token),
        payload,
    )?;
    checked(reply, op, client.token)?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_json()
        .map_err(|_| config("Invalid Google response"))
}

fn flatten<'a>(tabs: &'a [Value], depth: usize, out: &mut Vec<(usize, &'a Value)>) {
    for tab in tabs {
        out.push((depth, tab));
        flatten(items(tab, "childTabs"), depth + 1, out)
    }
}
fn suggestions<'a>(v: &'a Value, ids: &mut HashSet<&'a str>) {
    match v {
        Value::Array(a) => {
            for item in a {
                suggestions(item, ids)
            }
        }
        Value::Object(o) => {
            for (k, v) in o {
                if k.starts_with("suggested") {
                    match v {
                        Value::Object(map) => ids.extend(map.keys().map(String::as_str)),
                        Value::Array(values) => ids.extend(values.iter().filter_map(Value::as_str)),
                        _ => (),
                    }
                }
                suggestions(v, ids);
            }
        }
        _ => (),
    }
}
fn check_replace(api: &Client, drive: &Client, file: &str, force: bool) -> Result<()> {
    // Drive can apply media even on a failed upload. Always probe with metadata alone.
    request(
        drive,
        "PATCH",
        &format!("/files/{file}?fields=id"),
        json!({}),
        "check write access to document",
    )?;
    if force {
        return Ok(());
    }
    let inspect = "inspect document before update";
    let doc = request(
        api,
        "GET",
        &format!("/{file}?includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE"),
        Value::Null,
        inspect,
    )?;
    let mut tabs = vec![];
    flatten(items(&doc, "tabs"), 0, &mut tabs);
    let mut losses = vec![];
    if tabs.len() > 1 {
        losses.push(format!("{} tabs (all but one are deleted)", tabs.len()));
    }
    let mut ids = HashSet::new();
    suggestions(&doc, &mut ids);
    if !ids.is_empty() {
        losses.push(format!(
            "{} pending suggestion{} (discarded; 'get' exports them as plain text)",
            ids.len(),
            if ids.len() == 1 { "" } else { "s" }
        ));
    }
    let mut open = 0;
    let mut pages = HashSet::new();
    let mut params = vec![
        ("pageSize", "100".into()),
        ("fields", "nextPageToken,comments(resolved)".into()),
    ];
    loop {
        let v = request(
            drive,
            "GET",
            &query(&format!("/files/{file}/comments"), &params),
            Value::Null,
            inspect,
        )?;
        open += items(&v, "comments")
            .iter()
            .filter(|c| c["resolved"] != true)
            .count();
        let next = text(&v, "nextPageToken");
        if next.is_empty() {
            break;
        }
        if !pages.insert(next.to_owned()) {
            return Err(config("Repeated comment page token"));
        }
        params.truncate(2);
        params.push(("pageToken", next.into()));
    }
    if open > 0 {
        losses.push(format!(
            "{open} open comment{} (may be detached from their text)",
            if open == 1 { "" } else { "s" }
        ));
    }
    if !losses.is_empty() {
        return Err(invalid(format!(
            "Replacing the whole document would affect {}\nSuggestion: Edit with 'gdocs batch' instead, or pass --force to replace the document anyway",
            losses.join(", ")
        )));
    }
    Ok(())
}

fn link(file: &Value) -> String {
    file["webViewLink"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| format!("https://docs.google.com/document/d/{}", text(file, "id")))
}
fn list_docs(a: &Args, drive: &Client) -> Result<()> {
    let mut q = "mimeType='application/vnd.google-apps.document' and trashed=false".to_owned();
    if let Some(filter) = a.get("query").filter(|s| !s.is_empty()) {
        q.push_str(&format!(" and {filter}"));
    }
    let path = query(
        "/files",
        &[
            ("q", q),
            ("pageSize", limit(a, 10, 100)),
            (
                "fields",
                "files(id,name,owners,createdTime,modifiedTime,webViewLink)".into(),
            ),
            ("orderBy", "modifiedTime desc".into()),
        ],
    );
    let data = request(drive, "GET", &path, Value::Null, "list documents")?;
    let docs = items(&data, "files");
    if docs.is_empty() {
        println!("No documents found");
        return Ok(());
    }
    println!("Documents ({})\n", docs.len());
    for (i, f) in docs.iter().enumerate() {
        let name = f["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled");
        println!("[{}] {name}\n    ID: {}", i + 1, text(f, "id"));
        let owner = &f["owners"][0];
        opt(
            owner,
            if text(owner, "displayName").is_empty() {
                "emailAddress"
            } else {
                "displayName"
            },
            "    Owner",
        );
        opt(f, "modifiedTime", "    Modified");
        println!("    Link: {}\n", link(f));
    }
    Ok(())
}
fn write_doc(a: &Args, api: &Client, drive: &Client, file: &str) -> Result<()> {
    let create = file.is_empty();
    let content = a
        .get("content")
        .ok_or_else(|| invalid("No content provided"))?;
    if !create {
        if content.trim().is_empty() && !a.has("force") {
            return Err(invalid(
                "Markdown content is empty: this would erase the document\nSuggestion: Pass --force to clear the document on purpose",
            ));
        }
        check_replace(api, drive, file, a.has("force"))?;
    }
    let title = a.get("title").unwrap_or_default();
    let mut meta = json!({});
    if create || !title.is_empty() {
        meta["name"] = title.into();
    }
    if create {
        meta["mimeType"] = "application/vnd.google-apps.document".into();
        if let Some(p) = a.get("folder").filter(|p| !p.is_empty()) {
            meta["parents"] = json!([id(p)?]);
        }
    }
    let base = drive.base.replace("/drive/v3", "/upload/drive/v3");
    let path = if create {
        "/files".into()
    } else {
        format!("/files/{file}")
    };
    let (upload_type, content_type, body) = if meta.as_object().unwrap().is_empty() {
        ("media", "text/markdown".into(), content.as_bytes().to_vec())
    } else {
        let (ty, bytes) = multipart_body(&meta, "text/markdown", content.as_bytes())?;
        ("multipart", ty, bytes)
    };
    let url = format!("{base}{path}?uploadType={upload_type}&fields=id,name,webViewLink");
    let agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let req = if create {
        agent.post(&url)
    } else {
        agent.patch(&url)
    };
    let reply = req
        .header("Authorization", format!("Bearer {}", drive.token))
        .header("Content-Type", content_type)
        .send(body.as_slice())
        .map_err(|_| Error("API_ERROR", "Google upload failed".into()))?;
    let op = if create { "create" } else { "update" };
    let data: Value = checked(reply, &format!("{op} document"), drive.token)?
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid Google response"))?;
    let name = data["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(if create { title } else { "" });
    println!(
        "Document {op}d\nID: {}\nTitle: {name}\nLink: {}",
        text(&data, "id"),
        link(&data)
    );
    Ok(())
}

pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "list" {
        return list_docs(a, drive);
    }
    match op.as_str() {
        "create" | "update" => ctx.writable(&format!("{op} document"))?,
        "batch" => ctx.writable("execute batch update")?,
        _ => (),
    }
    let file = if op == "create" { "" } else { id(a.arg(0)?)? };
    match op.as_str() {
        "create" | "update" => write_doc(a, api, drive, file)?,
        "batch" => {
            let requests = parse(a.get("requests-json").unwrap_or_default())?;
            if requests.as_array().is_none_or(Vec::is_empty) {
                return Err(invalid("requests must be a non-empty array"));
            }
            let data = request(
                api,
                "POST",
                &format!("/{file}:batchUpdate"),
                json!({"requests":requests}),
                "execute batch update",
            )?;
            let replies = items(&data, "replies");
            eprintln!("Batch update applied to {file} ({} replies)", replies.len());
            println!("{:#}", json!({"documentId":file,"replies":replies}));
        }
        "get" => {
            let format = a.get("format").unwrap_or("markdown").to_ascii_lowercase();
            let output = a.get("output").filter(|s| !s.is_empty());
            if !matches!(format.as_str(), "markdown" | "docx") {
                return Err(invalid(format!(
                    "Unknown format: {format}\nSuggestion: Use --format markdown or --format docx"
                )));
            }
            if format == "docx" && output.is_none() {
                return Err(invalid(
                    "Output file required for docx format\nSuggestion: Use --output <file.docx>",
                ));
            }
            let url = query(
                &format!("{}/files/{file}/export", drive.base),
                &[("mimeType", mime(&format)?.into())],
            );
            let reply = services::request_raw("GET", &url, Some(drive.token), Value::Null)?;
            let mut response =
                checked(reply, &format!("export document as {format}"), drive.token)?;
            let mut reader = response.body_mut().as_reader();
            if let Some(path) = output {
                save_download(&mut reader, path)?;
                println!("Exported to {path}");
            } else {
                io::copy(&mut reader, &mut io::stdout())?;
                println!();
            }
        }
        "structure" | "tabs" => {
            let tab_id = a.get("tab").filter(|s| !s.is_empty());
            let include = op == "tabs" || tab_id.is_some() || a.has("all-tabs");
            let action = if op == "tabs" {
                "list document tabs"
            } else {
                "get document structure"
            };
            let doc = request(
                api,
                "GET",
                &format!("/{file}?includeTabsContent={include}"),
                Value::Null,
                action,
            )?;
            let mut tabs = vec![];
            flatten(items(&doc, "tabs"), 0, &mut tabs);
            if op == "tabs" {
                if tabs.is_empty() {
                    println!("No tabs found (document has a single untitled tab)");
                } else {
                    println!("Tabs ({})\n", tabs.len());
                }
                for (depth, tab) in tabs {
                    let p = &tab["tabProperties"];
                    println!(
                        "{}{}\t{}",
                        "  ".repeat(depth),
                        text(p, "tabId"),
                        text(p, "title")
                    );
                }
            } else if let Some(t) = tab_id {
                let tab = tabs
                    .iter()
                    .find(|(_, v)| v["tabProperties"]["tabId"] == t)
                    .ok_or_else(|| {
                        let hint = if tabs.is_empty() {
                            "Run: agentio gdocs tabs <doc-id-or-url>".into()
                        } else {
                            let names = tabs
                                .iter()
                                .map(|(_, v)| {
                                    let p = &v["tabProperties"];
                                    format!("{} ({})", text(p, "tabId"), text(p, "title"))
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("Available tabs: {names}")
                        };
                        Error(
                            "NOT_FOUND",
                            format!("Tab not found: {t}\nSuggestion: {hint}"),
                        )
                    })?;
                println!("{:#}", tab.1["documentTab"]);
            } else {
                println!("{doc:#}");
            }
        }
        _ => return Err(invalid("Unknown Docs command")),
    }
    Ok(())
}
