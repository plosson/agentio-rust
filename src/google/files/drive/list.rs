use super::*;
use std::collections::{HashSet, VecDeque};
fn short(value: &Value) -> Result<&'static str> {
    // The exact MIME lookup uses a string key before testing prefixes.
    Ok(match js_label(value).as_str() {
        FOLDER => "folder",
        "application/vnd.google-apps.document" => "gdoc",
        "application/vnd.google-apps.spreadsheet" => "gsheet",
        "application/vnd.google-apps.presentation" => "gslide",
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "text/plain" => "txt",
        "application/zip" => "zip",
        _ => {
            let mime = value.as_str().ok_or_else(|| Error("UNKNOWN_ERROR",
                r#"mimeType.startsWith is not a function. (In 'mimeType.startsWith("image/")', 'mimeType.startsWith' is undefined)"#.into()))?;
            match mime.split_once('/').map(|(kind, _)| kind) {
                Some("audio") => "audio",
                Some("video") => "video",
                Some("image") => "image",
                Some("text") => "text",
                _ => "file",
            }
        }
    })
}
fn modified(value: &Value) -> Result<String> {
    match value {
        Value::Null => Ok("          ".into()),
        Value::String(s) => Ok(String::from_utf16_lossy(&s.encode_utf16().take(10).collect::<Vec<_>>())),
        Value::Array(values) => Ok(js_join(&values[..values.len().min(10)], ",")),
        _ => Err(Error("UNKNOWN_ERROR", "file.modifiedTime.slice is not a function. (In 'file.modifiedTime.slice(0, 10)', 'file.modifiedTime.slice' is undefined)".into())),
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
    if matches!(k, "owners" | "parents") {
        let items = value.as_array().ok_or_else(|| Error("UNKNOWN_ERROR",
            r#"file.parents?.join is not a function. (In 'file.parents?.join(";")', 'file.parents?.join' is undefined)"#.into()))?;
        let joined = js_join(items, ";");
        return Ok(if joined.is_empty() {
            "-".into()
        } else {
            joined
        });
    }
    Ok(if value.is_null() {
        "-".into()
    } else {
        js_label(value)
    })
}
fn print_list(rows: &[Value], title: &str, extra: &[String]) -> Result<()> {
    if rows.is_empty() {
        println!("No files found");
        return Ok(());
    }
    println!("{title} ({})\n", rows.len());
    for f in rows {
        let kind = short(&f["mimeType"])?;
        let size = f["size"]
            .as_f64()
            .filter(|n| *n != 0.0)
            .map(format_bytes)
            .unwrap_or_else(|| "-".into());
        let date = modified(&f["modifiedTime"])?;
        let flags = format!(
            "{}{}",
            if js_truthy(&f["starred"]) { "*" } else { "" },
            if js_truthy(&f["shared"]) { "⇄" } else { "" }
        );
        let label = f
            .get("path")
            .map(js_label)
            .unwrap_or_else(|| js_field(f, "name"));
        println!(
            "{kind:<7} {size:>8}  {date}  {flags:<2} {label}{}",
            if f["mimeType"] == FOLDER { "/" } else { "" }
        );
        let mut detail = format!("  {}", js_field(f, "id"));
        for k in extra {
            detail.push_str(&format!("  {k}={}", field(f, k)?));
        }
        println!("{detail}")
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
            let mut pages = services::PageProgress::default();
            loop {
                let size = if recursive {
                    1000
                } else {
                    (limit - rows.len()).min(1000)
                };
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
                        if !recursive && limit == 0 {
                            decimal_prefix(folder_limit.unwrap_or_default())
                        } else {
                            size.to_string()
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
                let action = if recursive {
                    "list files recursively"
                } else {
                    "list files"
                };
                let failed = |Error(_, msg)| api_error(0, action, &msg);
                let page = request(
                    client,
                    action,
                    "GET",
                    &query("/files", &params),
                    Value::Null,
                    SdkFields::Drive(&[("files", Rows(FILE)), ("nextPageToken", Keep)]),
                )?;
                // Flat listing maps the whole page before slicing. The recursive
                // walker inspects each entry only as it reaches that path.
                let files = if recursive {
                    response::present(&page, "res.data.files").map_err(failed)?;
                    let files = &page["files"];
                    if !js_truthy(files) {
                        &[][..]
                    } else if files.is_string() {
                        // A string iterates as characters. The first has no ID,
                        // and none can enqueue a folder during discovery.
                        std::slice::from_ref(files)
                    } else {
                        files
                            .as_array()
                            .ok_or_else(|| failed(js_not_iterable(files)))?
                            .as_slice()
                    }
                } else {
                    let files =
                        response::rows(&page, "files", "response.data.files", "this.parseFile")
                            .map_err(failed)?;
                    for file in files {
                        validate_file(file, action)?;
                    }
                    files
                };
                if limit == 0 {
                    // A nonpositive folder limit, including NaN, cannot advance
                    // to the next page. A negative end is relative to this page.
                    let end = folder_limit
                        .map(|n| decimal_number(n) as isize)
                        .filter(|n| *n < 0)
                        .map_or(0, |n| files.len().saturating_sub(n.unsigned_abs()));
                    rows.extend(
                        files[..end]
                            .iter()
                            .map(|v| normalize(v, None, a.has("json"))),
                    );
                    break 'walk;
                }
                for raw in files {
                    if !folders_only && rows.len() == limit {
                        truncated = true;
                        break 'walk;
                    }
                    if recursive {
                        response::present(raw, "f.name").map_err(failed)?;
                    }
                    let component = if js_truthy(&raw["name"]) {
                        &raw["name"]
                    } else {
                        &raw["id"]
                    };
                    let path = format!("{prefix}{}", js_label(component));
                    let f = normalize(raw, recursive.then_some((&path, level)), a.has("json"));
                    if !folders_only {
                        if recursive {
                            require_id(raw)?;
                            validate_owners(raw, action)?;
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
                            queue.push_back((target.to_owned(), format!("{path}/"), level + 1))
                        }
                    }
                }
                token = file_label(&page, "nextPageToken", "");
                if token.is_empty() {
                    break;
                }
                if !pages.advances(&params, &token, &page["files"]) {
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
        println!("{}", js_json(&Value::Array(rows), true))
    } else {
        print_list(&rows, &title, &extra)?
    }
    if truncated {
        eprintln!("Stopped at --limit {limit}; there are more.")
    }
    Ok(())
}
