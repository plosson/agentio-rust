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
            } else {
                read_stdin()?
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

// Preserve Bun's diagnostics for invalid tab collections. Treat absent
// tabs as empty, but never silently approve a malformed replacement.
const BAD_TABS: &str = r#"tabs.flatMap is not a function. (In 'tabs.flatMap((tab) => [
      {
        id: tab.tabProperties?.tabId ?? "",
        title: tab.tabProperties?.title ?? "",
        depth
      },
      ...this.flattenTabs(tab.childTabs ?? [], depth + 1)
    ])', 'tabs.flatMap' is undefined)"#;

fn flatten<'a>(
    tabs: &'a Value,
    depth: usize,
    out: &mut Vec<(usize, &'a Value)>,
    find: Option<&str>,
) -> Result<bool> {
    if tabs.is_null() {
        return Ok(false);
    }
    let Some(rows) = tabs.as_array() else {
        let msg = if find.is_some() {
            if tabs.is_object() {
                "{} is not iterable".into()
            } else {
                format!("{tabs} is not iterable")
            }
        } else {
            BAD_TABS.into()
        };
        return Err(Error("UNKNOWN_ERROR", msg));
    };
    for tab in rows {
        if tab.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "null is not an object (evaluating 'tab.tabProperties')".into(),
            ));
        }
        out.push((depth, tab));
        if find.is_some_and(|id| tab["tabProperties"]["tabId"] == id)
            || flatten(&tab["childTabs"], depth + 1, out, find)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
fn tabs<'a>(doc: &'a Value, find: Option<&str>) -> Result<Vec<(usize, &'a Value)>> {
    if doc.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating 'document.tabs')".into(),
        ));
    }
    let mut result = vec![];
    flatten(&doc["tabs"], 0, &mut result, find)?;
    Ok(result)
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

#[derive(Default)]
struct Comments {
    open: usize,
    has_null: bool,
}

fn inspect_comments(drive: &Client, file: &str) -> Result<Comments> {
    let mut comments = Comments::default();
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
        let invalid_page =
            |message: &str| Error("API_ERROR", format!("Failed to {INSPECT}: {message}"));
        if v.is_null() {
            return Err(invalid_page(
                "null is not an object (evaluating 'response.data.comments')",
            ));
        }
        // Bun spreads each page, then evaluates comment.resolved only
        // after pagination and tab inspection have both succeeded.
        match &v["comments"] {
            Value::Null => (),
            Value::String(s) => comments.open += s.chars().count(),
            Value::Array(rows) => {
                for row in rows {
                    if row.is_null() {
                        comments.has_null = true;
                    } else if !js_truthy(&row["resolved"]) {
                        comments.open += 1;
                    }
                }
            }
            _ => {
                return Err(invalid_page(
                    "Spread syntax requires ...iterable[Symbol.iterator] to be a function",
                ));
            }
        }
        if !js_truthy(&v["nextPageToken"]) {
            break;
        }
        let next = js_label(&v["nextPageToken"]);
        if !pages.insert(next.clone()) {
            return Err(config("Repeated comment page token"));
        }
        params.truncate(2);
        params.push(("pageToken", next));
    }
    Ok(comments)
}

// The access probe is an empty metadata patch. The inspection workers
// never receive the Markdown or issue a media write.
fn probe(drive: &Client, file: &str) -> Result<()> {
    Document
        .request(
            drive,
            "PATCH",
            &format!("/files/{file}?fields=id"),
            json!({}),
            "check write access to document",
        )
        .map(|_| ())
}

enum Inspection {
    Access,
    DocumentData(Value),
    CommentData(Comments),
}

fn inspect(api: &Client, drive: &Client, file: &str) -> Result<(Value, Comments)> {
    // Promise.all reports the first failure. Scoped threads would join the
    // other requests before returning it, even on a stalled comments page.
    let (tx, rx) = std::sync::mpsc::channel();
    let launch = |client: &Client, check: fn(&Client, &str) -> Result<Inspection>| -> Result<()> {
        let tx = tx.clone();
        let file = file.to_owned();
        client.spawn_worker(move |client| {
            let _ = tx.send(check(client, &file));
        })
    };
    launch(drive, |client, file| {
        probe(client, file).map(|_| Inspection::Access)
    })?;
    launch(api, |client, file| {
        Document
            .request(
                client,
                "GET",
                &format!("/{file}?includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE"),
                Value::Null,
                INSPECT,
            )
            .map(Inspection::DocumentData)
    })?;
    launch(drive, |client, file| {
        inspect_comments(client, file).map(Inspection::CommentData)
    })?;
    drop(tx);
    let mut access = false;
    let mut doc = None;
    let mut comments = None;
    for response in rx {
        match response? {
            Inspection::Access => access = true,
            Inspection::DocumentData(data) => doc = Some(data),
            Inspection::CommentData(data) => comments = Some(data),
        }
    }
    match (access, doc, comments) {
        (true, Some(doc), Some(comments)) => Ok((doc, comments)),
        _ => Err(config("Document inspection failed")),
    }
}

fn check_replace(api: &Client, drive: &Client, file: &str, force: bool) -> Result<()> {
    if force {
        return probe(drive, file);
    }
    let (doc, comments) = inspect(api, drive, file)?;
    let tabs = tabs(&doc, None)?;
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
    if comments.has_null {
        return Err(js_missing_object(Some(&Value::Null), "comment.resolved"));
    }
    let open = comments.open;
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
            meta["parents"] = json!([p]);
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
    let reply = Document.checked(reply, &format!("{op} document"), drive.token()?)?;
    let data =
        read_sdk_data(reply, 10 * 1024 * 1024).map_err(|_| config("Invalid Google response"))?;
    let action = format!("{op} document");
    workspace::check_data(&data, &action, "response.data.id")?;
    workspace::required(&data["id"], "ID", &action)?;
    let name = file_label(&data, "name", if create { title } else { "" });
    println!(
        "Document {op}d\nID: {}\nTitle: {name}\nLink: {}",
        js_label(&data["id"]),
        Document.link(&data)
    );
    Ok(())
}

pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client, file: &str) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "create" | "update" => ctx.writable(&format!("{op} document"))?,
        _ => (),
    }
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
            if op == "tabs" {
                let tabs = tabs(&doc, None).map_err(|Error(_, msg)| {
                    Error("API_ERROR", format!("Failed to {action}: {msg}"))
                })?;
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
                let tabs = tabs(&doc, Some(t))?;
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
                println!("{}", js_json(&tab.1["documentTab"], true));
            } else {
                println!("{}", js_json(&doc, true));
            }
        }
        _ => return Err(invalid("Unknown Docs command")),
    }
    Ok(())
}
