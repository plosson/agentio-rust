use super::*;
use std::collections::HashSet;
use workspace::Kind::Document;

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
                Some(workspace::input_file(path)?)
            } else if let Some(value) = inline.filter(|v| !create || !v.is_empty()) {
                Some(value.to_string())
            } else if !io::stdin().is_terminal() {
                let mut piped = Vec::new();
                io::stdin().read_to_end(&mut piped)?;
                let piped = String::from_utf8_lossy(&piped);
                (!piped.is_empty()).then(|| piped.trim_matches(crate::cli::js_space).to_owned())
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
        _ => (),
    }
    Ok(())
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
const INSPECT: &str = "inspect document before update";

fn open_comments(drive: &Client, file: &str) -> Result<usize> {
    let mut open = 0;
    let mut pages = HashSet::new();
    let mut params = vec![
        ("pageSize", "100".into()),
        ("fields", "nextPageToken,comments(resolved)".into()),
    ];
    loop {
        let v = Document.request(
            drive,
            "GET",
            &query(&format!("/files/{file}/comments"), &params),
            Value::Null,
            INSPECT,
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
    Ok(open)
}

fn check_replace(api: &Client, drive: &Client, file: &str, force: bool) -> Result<()> {
    // Drive can apply media even on a failed upload. Always probe with metadata alone.
    let probe = || {
        Document
            .request(
                drive,
                "PATCH",
                &format!("/files/{file}?fields=id"),
                json!({}),
                "check write access to document",
            )
            .map(|_| ())
    };
    if force {
        return probe();
    }
    // The three checks are independent. Never send media until all have succeeded.
    let (doc, open) = std::thread::scope(|scope| -> Result<_> {
        let comments = scope.spawn(|| open_comments(drive, file));
        let document = scope.spawn(|| {
            Document.request(
                api,
                "GET",
                &format!("/{file}?includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE"),
                Value::Null,
                INSPECT,
            )
        });
        probe()?;
        let failed = |_| config("Document inspection failed");
        Ok((
            document.join().map_err(failed)??,
            comments.join().map_err(failed)??,
        ))
    })?;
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

fn write_doc(a: &Args, api: &Client, drive: &Client, file: &str) -> Result<()> {
    let create = file.is_empty();
    let content = a
        .get("content")
        .ok_or_else(|| invalid("No content provided"))?;
    if !create {
        if content.trim_matches(crate::cli::js_space).is_empty() && !a.has("force") {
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
    let agent = services::http_agent(Duration::from_secs(120));
    let req = if create {
        agent.post(&url)
    } else {
        agent.patch(&url)
    };
    let reply = req
        .header("Authorization", format!("Bearer {}", drive.token()?))
        .header("Content-Type", content_type)
        .send(body.as_slice())
        .map_err(|_| Error("API_ERROR", "Google upload failed".into()))?;
    let op = if create { "create" } else { "update" };
    let mut reply = Document.checked(reply, &format!("{op} document"), drive.token()?)?;
    let data = read_api_json(reply.body_mut(), 10 * 1024 * 1024)
        .map_err(|_| config("Invalid Google response"))?;
    let name = data["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(if create { title } else { "" });
    println!(
        "Document {op}d\nID: {}\nTitle: {name}\nLink: {}",
        text(&data, "id"),
        Document.link(&data)
    );
    Ok(())
}

pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "create" | "update" => ctx.writable(&format!("{op} document"))?,
        _ => (),
    }
    let file = if op == "create" { "" } else { id(a.arg(0)?)? };
    match op.as_str() {
        "create" | "update" => write_doc(a, api, drive, file)?,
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
            let reply = drive.media(&url)?;
            let mut response = Document.check_response(
                reply,
                &format!("export document as {format}"),
                drive.token()?,
                format == "docx",
            )?;
            if format == "markdown" {
                let bytes = response
                    .body_mut()
                    .with_config()
                    .limit(512 * 1024 * 1024)
                    .read_to_vec()
                    .map_err(|_| {
                        Error("API_ERROR", "Failed to export document as markdown".into())
                    })?;
                let content = api_text(&bytes);
                if let Some(path) = output {
                    save_download(content.as_bytes(), path)?;
                } else {
                    println!("{content}");
                }
            } else if let Some(path) = output {
                save_download(response.body_mut().as_reader(), path)?;
            }
            if let Some(path) = output {
                println!("Exported to {path}");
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
            let doc = Document.request(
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
