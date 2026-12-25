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
        let date = text(f, "modifiedTime");
        let date = if date.is_empty() {
            "          "
        } else {
            date.get(..10).unwrap_or(date)
        };
        let flags = format!(
            "{}{}",
            if f["starred"] == true { "*" } else { "" },
            if f["shared"] == true { "⇄" } else { "" }
        );
        let label = f["path"].as_str().unwrap_or_else(|| text(f, "name"));
        println!(
            "{kind:<7} {size:>8}  {date}  {flags:<2} {label}{}",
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
fn fields(a: &Args) -> Result<Vec<String>> {
    const FIELDS: &str = "md5, bytes, modified, created, mime, owners, parents, path, link, target";
    let mut extra = vec![];
    let mut unknown = vec![];
    for k in a
        .get("fields")
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim_matches(js_space).to_lowercase())
        .filter(|s| !s.is_empty())
    {
        if !FIELDS.split(", ").any(|name| name == k) {
            unknown.push(k)
        } else if !extra.contains(&k) {
            extra.push(k)
        }
    }
    if !unknown.is_empty() {
        return Err(invalid(format!(
            "Unknown --fields: {}\nSuggestion: Choose from: {FIELDS}",
            unknown.join(", ")
        )));
    }
    Ok(extra)
}
fn number(a: &Args, key: &str, default: usize) -> Result<usize> {
    let Some(s) = a.get(key) else {
        return Ok(default);
    };
    let hint = if key == "max-depth" {
        " (direct children only)"
    } else {
        ""
    };
    numeric_option(s)
        .filter(|n| n.fract() == 0. && *n >= 1.)
        .map(|n| n as usize)
        .ok_or_else(|| {
            invalid(format!(
                "Invalid --{key}: {s}\nSuggestion: Use a whole number from 1{hint}"
            ))
        })
}
pub(super) fn prepare(a: &Args) -> Result<()> {
    fields(a)?;
    if a.path[1] == "list" {
        number(a, "limit", 20)?;
        if !a.has("recursive") && (a.has("max-depth") || a.has("follow-shortcuts")) {
            return Err(invalid(
                "--max-depth and --follow-shortcuts need --recursive",
            ));
        }
    }
    Ok(())
}
pub(super) fn run(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let recursive = a.has("recursive");
    let extra = fields(a)?;
    // Unlike the strict list/search flags, folders uses
    // parseInt, always requests a first page and applies Array.slice at the end.
    let folder_limit = (op == "folders").then(|| a.get("limit").unwrap_or("20"));
    let limit = if let Some(raw) = &folder_limit {
        decimal_number(raw) as usize
    } else {
        number(a, "limit", if recursive { usize::MAX } else { 20 })?
    };
    let depth = number(a, "max-depth", usize::MAX)?;
    let parent = a.get("folder").or(a.get("parent")).unwrap_or_default();
    // Only recursive walks accept a URL as a starting folder.
    let parent = if recursive && parent.is_empty() {
        "root"
    } else if recursive {
        id(parent)?
    } else {
        parent
    };
    let mut queue = VecDeque::from([(parent.to_owned(), String::new(), 1usize)]);
    let mut seen = HashSet::from([parent.to_owned()]);
    let mut rows = vec![];
    let mut folders = 0;
    let mut truncated = false;
    'walk: while let Some((parent, prefix, level)) = queue.pop_front() {
        folders += 1;
        let descend = recursive && level < depth;
        let separate = descend && a.get("query").is_some_and(|s| !s.is_empty());
        for folders_only in [false, true] {
            if folders_only && !separate {
                break;
            }
            let mut filters = vec![];
            let folder = format!("'{}' in parents", quote(&parent));
            let q = a.get("query").filter(|s| !s.is_empty());
            if recursive {
                filters.push(folder.clone())
            }
            if !a.has("trash") {
                filters.push("trashed = false".into())
            }
            if folders_only {
                filters.push(format!(
                    "(mimeType = '{FOLDER}' or mimeType = '{SHORTCUT}')"
                ));
            } else if op == "search" {
                filters.push("trashed = false".into());
                filters.push(format!(
                    "fullText contains '{}'",
                    q.unwrap_or_default().replace('\'', "\\'")
                ));
                if let Some(ty) = a.get("type").filter(|s| !s.is_empty()) {
                    filters.push(format!("mimeType = '{}'", quote(ty)))
                }
                if !parent.is_empty() {
                    filters.push(folder)
                }
            } else {
                if op == "folders" {
                    filters.push(format!("mimeType = '{FOLDER}'"));
                    filters.push("trashed = false".into());
                }
                if !recursive && !parent.is_empty() {
                    filters.push(folder)
                }
                if let Some(q) = q {
                    filters.push(if recursive {
                        format!("({q})")
                    } else {
                        q.into()
                    })
                }
            }
            let mut token = String::new();
            let mut tokens = HashSet::new();
            loop {
                let mut params = vec![
                    (
                        "fields",
                        if folders_only {
                            "nextPageToken,files(id,name,mimeType,shortcutDetails(targetId,targetMimeType))".into()
                        } else {
                            format!("nextPageToken,files({FIELDS})")
                        },
                    ),
                    (
                        "orderBy",
                        a.get("order")
                            .filter(|s| !s.is_empty())
                            .unwrap_or(if op == "folders" {
                                "name"
                            } else if recursive {
                                "folder,name"
                            } else {
                                "modifiedTime desc"
                            })
                            .into(),
                    ),
                    (
                        "pageSize",
                        if recursive {
                            "1000".into()
                        } else if limit == 0 {
                            decimal_prefix(folder_limit.unwrap_or_default())
                        } else {
                            (limit - rows.len()).min(1000).to_string()
                        },
                    ),
                ];
                if recursive {
                    params.push(("supportsAllDrives", "true".into()));
                    params.push(("includeItemsFromAllDrives", "true".into()));
                }
                if !filters.is_empty() {
                    params.push(("q", filters.join(" and ")))
                }
                if !token.is_empty() {
                    params.push(("pageToken", token.clone()))
                }
                let page = request(
                    client,
                    if recursive {
                        "list files recursively"
                    } else {
                        "list files"
                    },
                    "GET",
                    &query("/files", &params),
                    Value::Null,
                )?;
                let files = items(&page, "files");
                if !recursive {
                    workspace::validate_files(files, "list files")?;
                }
                if limit == 0 {
                    // A nonpositive folder limit, including NaN, cannot advance
                    // to the next page. A negative end is relative to this page.
                    let end = folder_limit
                        .map(|n| decimal_number(n) as isize)
                        .filter(|n| *n < 0)
                        .map_or(0, |n| files.len().saturating_sub(n.unsigned_abs()));
                    rows.extend(files[..end].iter().map(|v| normalize(v, None)));
                    break 'walk;
                }
                for raw in files {
                    let path = format!(
                        "{prefix}{}",
                        raw["name"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| text(raw, "id"))
                    );
                    let f = normalize(raw, recursive.then_some((&path, level)));
                    if !folders_only {
                        if rows.len() == limit {
                            truncated = true;
                            break 'walk;
                        }
                        if recursive {
                            require_id(raw)?;
                        }
                        rows.push(f.clone());
                        if !recursive && rows.len() == limit {
                            break 'walk;
                        }
                    }
                    if descend && folders_only == separate {
                        let target = if f["mimeType"] == FOLDER {
                            text(&f, "id")
                        } else if f["mimeType"] == SHORTCUT
                            && a.has("follow-shortcuts")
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
