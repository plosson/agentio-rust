use super::*;
fn flatten<'a>(tabs: &'a [Value], depth: usize, out: &mut Vec<(usize, &'a Value)>) {
    for tab in tabs {
        out.push((depth, tab));
        flatten(items(tab, "childTabs"), depth + 1, out)
    }
}
fn suggestions(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(suggestions),
        Value::Object(o) => o.iter().any(|(k, v)| {
            (k.starts_with("suggested")
                && (v.as_object().is_some_and(|o| !o.is_empty())
                    || v.as_array().is_some_and(|a| !a.is_empty())))
                || suggestions(v)
        }),
        _ => false,
    }
}
fn check_replace(api: &Client, drive: &Client, file: &str, force: bool) -> Result<()> {
    // An upload can replace content even when Drive reports a permission error.
    drive.call("PATCH", &format!("/files/{file}?fields=id"), json!({}))?;
    if force {
        return Ok(());
    }
    let doc = api.get(&format!(
        "/{file}?includeTabsContent=true&suggestionsViewMode=SUGGESTIONS_INLINE"
    ))?;
    let mut tabs = vec![];
    flatten(items(&doc, "tabs"), 0, &mut tabs);
    let loss = |s| {
        invalid(format!(
            "Replacing the whole document would affect {s}. Use gdocs batch or pass --force."
        ))
    };
    if tabs.len() > 1 {
        return Err(loss("multiple tabs"));
    }
    if suggestions(&doc) {
        return Err(loss("pending suggestions"));
    }
    let mut params = vec![
        ("pageSize", "100".into()),
        ("fields", "nextPageToken,comments(resolved)".into()),
    ];
    loop {
        let v = drive.get(&query(&format!("/files/{file}/comments"), &params))?;
        if items(&v, "comments").iter().any(|c| c["resolved"] != true) {
            return Err(loss("open comments"));
        }
        let next = text(&v, "nextPageToken");
        if next.is_empty() {
            break;
        }
        params.truncate(2);
        params.push(("pageToken", next.into()));
    }
    Ok(())
}
pub(super) fn execute(ctx: &Context, api: &Client, drive: &Client, file: &str) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    match op.as_str() {
        "get" => {
            if !matches!(
                a.get("format")
                    .unwrap_or("markdown")
                    .to_ascii_lowercase()
                    .as_str(),
                "markdown" | "docx"
            ) {
                return Err(invalid("Use --format markdown or --format docx"));
            }
            export(ctx, drive, file)?
        }
        "structure" | "tabs" => {
            if a.has("tab") && a.has("all-tabs") {
                return Err(invalid("Choose --tab or --all-tabs"));
            }
            let include = op == "tabs" || a.has("tab") || a.has("all-tabs");
            let doc = api.get(&format!("/{file}?includeTabsContent={include}"))?;
            let mut tabs = vec![];
            flatten(items(&doc, "tabs"), 0, &mut tabs);
            if op == "tabs" {
                if tabs.is_empty() {
                    println!("No tabs found (document has a single untitled tab)")
                } else {
                    println!("Tabs ({})\n", tabs.len())
                }
                for (depth, tab) in tabs {
                    let p = &tab["tabProperties"];
                    println!(
                        "{}{}\t{}",
                        "  ".repeat(depth),
                        text(p, "tabId"),
                        text(p, "title")
                    )
                }
            } else if let Some(t) = a.get("tab") {
                let tab = tabs
                    .iter()
                    .find(|(_, v)| v["tabProperties"]["tabId"] == t)
                    .ok_or_else(|| Error("NOT_FOUND", format!("Tab not found: {t}")))?;
                println!("{:#}", tab.1["documentTab"]);
            } else {
                println!("{doc:#}")
            }
        }
        "create" | "update" => {
            let content = input(a, "content", "file")?;
            if content.trim().is_empty() && !a.has("force") {
                return Err(invalid("Markdown content is empty"));
            }
            let mut meta = json!({});
            if let Some(t) = a.get("title") {
                meta["name"] = t.into()
            }
            if op == "create" {
                meta["mimeType"] = "application/vnd.google-apps.document".into();
                if let Some(p) = a.get("folder") {
                    meta["parents"] = json!([id(p)?])
                }
            } else {
                check_replace(api, drive, file, a.has("force"))?
            }
            let v = upload(drive, file, meta, "text/markdown", content.as_bytes())?;
            println!(
                "Document {op}d\nID: {}\nTitle: {}\nLink: {}",
                text(&v, "id"),
                text(&v, "name"),
                text(&v, "webViewLink")
            );
        }
        _ => return Err(invalid("Unknown Docs command")),
    }
    Ok(())
}
