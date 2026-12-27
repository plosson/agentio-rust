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
// Suggestions can occur anywhere in the document, including headers and
// nested tabs. Walk raw containers without recursive stack growth. Only
// tabs and childTabs contribute to the replacement's tab count.
fn recover_document(text: &str) -> Option<Value> {
    type Raw<'a> = &'a serde_json::value::RawValue;
    type Fields<'a> = std::collections::HashMap<String, Raw<'a>>;
    #[derive(Clone, Copy)]
    enum Role {
        Document,
        Tabs,
        Tab,
        Suggested,
        Other,
    }
    let mut pending = vec![(text.trim(), Role::Document)];
    let mut ids = HashSet::new();
    let mut tabs = 0;
    // RawValue rescans nested subtrees. Bound total work on pathological input.
    let mut budget = 128usize * 1024 * 1024;
    while let Some((raw, role)) = pending.pop() {
        budget = budget.checked_sub(raw.len())?;
        if matches!(role, Role::Tabs) && raw != "null" && !raw.starts_with('[') {
            return None;
        }
        match raw.as_bytes().first()? {
            b'{' => {
                let object: Fields = serde_json::from_str(raw).ok()?;
                for (key, value) in object {
                    let child = match (role, key.as_str()) {
                        (Role::Document, "tabs") | (Role::Tab, "childTabs") => Role::Tabs,
                        _ if key.starts_with("suggested") => Role::Suggested,
                        _ => Role::Other,
                    };
                    if matches!(role, Role::Suggested) {
                        ids.insert(key);
                    }
                    if matches!(child, Role::Tabs) || value.get().starts_with(['{', '[']) {
                        pending.push((value.get(), child));
                    }
                }
            }
            b'[' => {
                let rows: Vec<Raw> = serde_json::from_str(raw).ok()?;
                for row in rows {
                    let child = if matches!(role, Role::Tabs) {
                        if row.get() == "null" {
                            return None;
                        }
                        tabs += 1;
                        Role::Tab
                    } else {
                        if matches!(role, Role::Suggested) && row.get().starts_with('"') {
                            ids.insert(serde_json::from_str(row.get()).ok()?);
                        }
                        Role::Other
                    };
                    if row.get().starts_with(['{', '[']) {
                        pending.push((row.get(), child));
                    }
                }
            }
            _ => (),
        }
    }
    // The replacement check needs the flattened count and distinct IDs only.
    Some(json!({"tabs":vec![json!({});tabs], "suggestedInsertionIds":ids}))
}

const INSPECT: &str = "inspect document before update";

#[derive(Default)]
struct Comments {
    open: usize,
    has_null: bool,
}

fn inspect_comments(drive: &Client, file: &str) -> Result<Comments> {
    let mut comments = Comments::default();
    let mut pages = services::PageProgress::default();
    let mut params = vec![
        ("pageSize", "100".into()),
        ("fields", "nextPageToken,comments(resolved)".into()),
    ];
    loop {
        let v = Document.request_fields(
            drive,
            "GET",
            &query(&format!("/files/{file}/comments"), &params),
            Value::Null,
            INSPECT,
            SdkFields::Rows {
                key: "comments",
                columns: &["resolved"],
                fields: &["nextPageToken"],
            },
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
        if !pages.advances(&params, &next, &v["comments"]) {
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
            .request_fields(
                client,
                "GET",
                &format!("/{file}?includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE"),
                Value::Null,
                INSPECT,
                SdkFields::Inspection(recover_document),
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
    let method = if create { "POST" } else { "PATCH" };
    let op = if create { "create" } else { "update" };
    let action = format!("{op} document");
    let media_only = !create && title.is_empty();
    let upload_type = if media_only { "media" } else { "multipart" };
    let url = format!("{base}{path}?uploadType={upload_type}&fields=id,name,webViewLink");
    let data = if media_only {
        drive.upload_stream(
            method,
            &url,
            "text/markdown",
            &mut content.as_bytes(),
            Duration::from_secs(120),
        )
    } else {
        multipart_upload(
            drive,
            method,
            &url,
            &meta,
            "text/markdown",
            content.as_bytes(),
        )
    }
    .map_err(|(status, Error(_, msg))| Document.operation_error(status, &msg, &action))?;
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

// raw() uses console.log, which inspects non-string responses.
fn markdown_display(payload: SdkPayload) -> String {
    match payload {
        SdkPayload::Data(Value::String(text)) => text,
        SdkPayload::Data(value) => inspect_json(&value, 0),
        SdkPayload::Blob(bytes, ty) => {
            let size = match bytes {
                0 => "0 KB".into(),
                1..=511 => format!("{bytes} bytes"),
                _ => {
                    // Bun switches units every nine bits, then displays decimal sizes.
                    let (unit, scale) = match bytes.ilog2() / 9 {
                        1 => ("KB", 1_000.0),
                        2 => ("MB", 1_000_000.0),
                        _ => ("GB", 1_000_000_000.0),
                    };
                    let size = bytes as f64 / scale;
                    let digits = if size.fract() < 0.1 { 1 } else { 2 };
                    format!("{size:.digits$} {unit}")
                }
            };
            format!("Blob ({size}) {{\n  type: {}\n}}", Value::String(ty))
        }
    }
}

fn inspect_json(value: &Value, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    match value {
        Value::Object(map) if map.is_empty() => "{}".into(),
        Value::Object(_) if depth > 2 => "[Object ...]".into(),
        Value::Object(map) => {
            let mut out = String::from("{\n");
            for (key, item) in map {
                let plain = !key.is_empty()
                    && key.chars().enumerate().all(|(i, c)| {
                        c.is_ascii_alphabetic()
                            || matches!(c, '_' | '$')
                            || (i > 0 && c.is_ascii_digit())
                    });
                let name = if plain {
                    key.clone()
                } else {
                    Value::String(key.clone()).to_string()
                };
                out.push_str(&format!(
                    "{indent}  {name}: {},\n",
                    inspect_json(item, depth + 1)
                ));
            }
            format!("{out}{indent}}}")
        }
        Value::Array(items) if items.is_empty() => "[]".into(),
        Value::Array(_) if depth > 2 => "[Array ...]".into(),
        Value::Array(items) => {
            let parts = items
                .iter()
                .map(|v| inspect_json(v, depth + 1))
                .collect::<Vec<_>>();
            if parts.iter().any(|s| s.contains('\n')) {
                format!(
                    "[\n{indent}  {}\n{indent}]",
                    parts.join(&format!(",\n{indent}  "))
                )
            } else {
                format!("[ {} ]", parts.join(", "))
            }
        }
        Value::String(_) => value.to_string(),
        _ => js_label(value),
    }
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
            let operation = format!("export document as {format}");
            let reply = drive.media(&url, &operation)?;
            let mut response =
                Document.check_response(reply, &operation, drive.token()?, format == "docx")?;
            if format == "markdown" {
                // Gaxios chooses the Markdown result type from Content-Type.
                // A blob or JSON object cannot be passed to writeFile.
                let content = sdk_payload(response, 512 * 1024 * 1024)?;
                if let Some(path) = output {
                    let SdkPayload::Data(Value::String(text)) = content else {
                        return Err(Error("UNKNOWN_ERROR",
                            r#"The "data" argument must be of type string or an instance of Buffer, TypedArray, or DataView"#.into()
                        ));
                    };
                    save_download(text.as_bytes(), path)?;
                } else {
                    println!("{}", markdown_display(content));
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
