use super::*;
use std::collections::{HashSet, VecDeque};
fn short(m: &str) -> &str {
    match m {
        FOLDER => "folder",
        "application/vnd.google-apps.document" => "gdoc",
        "application/vnd.google-apps.spreadsheet" => "gsheet",
        "application/vnd.google-apps.presentation" => "gslide",
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "text/plain" => "txt",
        "application/zip" => "zip",
        _ => match m.split('/').next().unwrap_or("") {
            ty @ ("audio" | "image" | "video" | "text") => ty,
            _ => "file",
        },
    }
}
fn field(f: &Value, k: &str) -> Result<String> {
    let value = match k {
        "md5" => &f["md5Checksum"],
        "bytes" => &f["size"],
        "modified" => &f["modifiedTime"],
        "created" => &f["createdTime"],
        "mime" => &f["mimeType"],
        "owners" | "parents" | "path" => &f[k],
        "link" => &f["webViewLink"],
        "target" => &f["shortcutDetails"]["targetId"],
        _ => return Err(invalid(format!("Unknown --fields: {k}"))),
    };
    Ok(match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) if !a.is_empty() => a
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(";"),
        _ => "-".into(),
    })
}
fn print_list(rows: &[Value], title: &str, extra: &[String]) -> Result<()> {
    if rows.is_empty() {
        println!("No files found");
        return Ok(());
    }
    println!("{title} ({})\n", rows.len());
    for f in rows {
        let kind = short(text(f, "mimeType"));
        let size = f["size"]
            .as_u64()
            .filter(|n| *n != 0)
            .map(bytes)
            .unwrap_or_else(|| "-".into());
        let date = text(f, "modifiedTime").get(..10).unwrap_or("");
        let flags = format!(
            "{}{}",
            if f["starred"] == true { "*" } else { "" },
            if f["shared"] == true { "⇄" } else { "" }
        );
        let label = f["path"].as_str().unwrap_or_else(|| text(f, "name"));
        println!(
            "{kind:<7} {size:>8}  {date:<10}  {flags:<2} {label}{}",
            if kind == "folder" { "/" } else { "" }
        );
        print!("  {}", text(f, "id"));
        for k in extra {
            print!("  {k}={}", field(f, k)?)
        }
        println!()
    }
    Ok(())
}
pub(super) fn run(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let recursive = a.has("recursive");
    if !recursive && (a.has("max-depth") || a.has("follow-shortcuts")) {
        return Err(invalid(
            "--max-depth and --follow-shortcuts need --recursive",
        ));
    }
    let mut extra = vec![];
    for k in a
        .get("fields")
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        field(&Value::Null, &k)?;
        if !extra.contains(&k) {
            extra.push(k)
        }
    }
    let limit = positive(a, "limit", if recursive { usize::MAX } else { 20 })?;
    let depth = positive(a, "max-depth", usize::MAX)?;
    let parent = a
        .get("folder")
        .or(a.get("parent"))
        .map(id)
        .transpose()?
        .unwrap_or(if recursive { "root" } else { "" });
    let mut queue = VecDeque::from([(parent.to_owned(), String::new(), 1usize)]);
    let mut seen = HashSet::from([parent.to_owned()]);
    let mut rows = vec![];
    let mut folders = 0;
    let mut truncated = false;
    'walk: while let Some((parent, prefix, level)) = queue.pop_front() {
        folders += 1;
        let descend = recursive && level < depth;
        let separate = descend && a.has("query");
        for folders_only in [false, true] {
            if folders_only && !separate {
                break;
            }
            let mut filters = vec![];
            if !parent.is_empty() {
                filters.push(format!("'{parent}' in parents"))
            }
            if !a.has("trash") {
                filters.push("trashed = false".into())
            }
            if folders_only {
                filters.push(format!(
                    "(mimeType = '{FOLDER}' or mimeType = '{SHORTCUT}')"
                ))
            } else {
                if op == "folders" {
                    filters.push(format!("mimeType = '{FOLDER}'"))
                }
                if let Some(q) = a.get("query") {
                    filters.push(if op == "search" {
                        format!("fullText contains '{}'", quote(q))
                    } else {
                        format!("({q})")
                    })
                }
                if let Some(ty) = a.get("type") {
                    filters.push(format!("mimeType = '{}'", quote(ty)))
                }
            }
            let mut token = String::new();
            let mut tokens = HashSet::new();
            loop {
                let mut params = vec![
                    ("fields", format!("nextPageToken,files({FIELDS})")),
                    (
                        "orderBy",
                        a.get("order")
                            .unwrap_or(if recursive {
                                "folder,name"
                            } else {
                                "modifiedTime desc"
                            })
                            .into(),
                    ),
                    (
                        "pageSize",
                        if recursive {
                            1000
                        } else {
                            (limit - rows.len()).min(1000)
                        }
                        .to_string(),
                    ),
                ];
                if !filters.is_empty() {
                    params.push(("q", filters.join(" and ")))
                }
                if !token.is_empty() {
                    params.push(("pageToken", token.clone()))
                }
                let page = client.get(&query("/files", &params))?;
                for raw in items(&page, "files") {
                    let mut f = normalize(raw);
                    let path = format!("{prefix}{}", text(&f, "name"));
                    if !folders_only {
                        if rows.len() == limit {
                            truncated = true;
                            break 'walk;
                        }
                        if recursive {
                            f["path"] = path.clone().into();
                            f["depth"] = level.into()
                        }
                        rows.push(f.clone());
                        if !recursive && rows.len() == limit {
                            break 'walk;
                        }
                    }
                    if descend && folders_only == separate {
                        let target = if f["mimeType"] == FOLDER {
                            text(&f, "id")
                        } else if a.has("follow-shortcuts")
                            && f["shortcutDetails"]["targetMimeType"] == FOLDER
                        {
                            text(&f["shortcutDetails"], "targetId")
                        } else {
                            ""
                        };
                        if !target.is_empty() && seen.insert(target.to_owned()) {
                            queue.push_back((id(target)?.to_owned(), format!("{path}/"), level + 1))
                        }
                    }
                }
                token = text(&page, "nextPageToken").into();
                if token.is_empty() {
                    break;
                }
                if !tokens.insert(token.clone()) {
                    return Err(config("Repeated Drive page token"));
                }
            }
        }
    }
    let title = if recursive {
        format!(
            "Files below {}, {folders} folder{} walked",
            a.get("folder").unwrap_or("My Drive"),
            if folders == 1 { "" } else { "s" }
        )
    } else {
        match op.as_str() {
            "folders" => "Folders",
            "search" => "Search Results",
            _ => "Files",
        }
        .into()
    };
    if a.has("json") {
        println!("{:#}", json!(rows))
    } else {
        print_list(&rows, &title, &extra)?
    }
    if truncated {
        eprintln!("Stopped at --limit {limit}; there are more.")
    }
    Ok(())
}
