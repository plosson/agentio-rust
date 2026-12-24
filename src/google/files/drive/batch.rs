mod http;
use super::*;
use http::{Call, Reply};
use std::collections::HashSet;
#[derive(Debug)]
struct Row {
    target: String,
    parent: String,
    name: Option<String>,
}
fn row(target: &str, parent: &str, name: Option<&str>) -> Result<Row> {
    Ok(Row {
        target: id(target.trim())?.into(),
        parent: id(parent.trim())?.into(),
        name: name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
    })
}
fn chunk_size(a: &Args) -> Result<usize> {
    let Some(s) = a.get("chunk") else {
        return Ok(50);
    };
    s.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.fract() == 0. && (1.0..=100.0).contains(n))
        .map(|n| n as usize)
        .ok_or_else(|| {
            invalid(format!(
                "Invalid --chunk: {s}\nSuggestion: Use a whole number from 1 to 100"
            ))
        })
}

pub(super) fn prepare(a: &mut Args) -> Result<()> {
    let shortcut = a.path[1] == "shortcut";
    if !shortcut && !a.has("dry-run") && !a.has("to") && !a.has("batch") && a.pos.len() == 2 {
        return Ok(());
    }
    if let Some(source) = a.get("batch") {
        if !a.pos.is_empty() || a.has("to") || a.has("name") || a.has("parent") {
            return Err(invalid(if shortcut {
                "--batch cannot be combined with a target, --parent or --name\nSuggestion: Put every shortcut in the CSV"
            } else {
                "--batch cannot be combined with IDs or --to\nSuggestion: Put every move in the CSV"
            }));
        }
        let text = if source == "-" {
            let raw = if io::stdin().is_terminal() {
                String::new()
            } else {
                io::read_to_string(io::stdin())?
            };
            if raw.is_empty() {
                let cols = if shortcut {
                    "targetId,parentId[,name]"
                } else {
                    "fileId,destFolderId"
                };
                return Err(invalid(format!(
                    "No input on stdin\nSuggestion: Pipe {cols} lines, or pass a file path"
                )));
            }
            raw
        } else {
            fs::read_to_string(source).map_err(|e| invalid(format!("Cannot read {source}: {e}")))?
        };
        // Snapshot the input once before profile resolution, including piped CSV.
        a.flags.insert("drive-csv".into(), vec![text]);
    }
    rows(a, shortcut, false)?;
    chunk_size(a)?;
    Ok(())
}
fn rows(a: &Args, shortcut: bool, legacy: bool) -> Result<Vec<Row>> {
    if let Some(text) = a.get("drive-csv") {
        let mut rows = vec![];
        let mut bad = vec![];
        let mut first = true;
        for (i, line) in text.lines().enumerate() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cells = csv(line);
            let header = cells[0].to_ascii_lowercase();
            if std::mem::take(&mut first)
                && (matches!(
                    header.as_str(),
                    "fileid" | "file id" | "file_id" | "file-id" | "id"
                ) || shortcut
                    && matches!(
                        header.as_str(),
                        "targetid" | "target id" | "target_id" | "target-id" | "target"
                    ))
            {
                continue;
            }
            if cells.len() < 2
                || cells.len() > if shortcut { 3 } else { 2 }
                || cells[0].is_empty()
                || cells[1].is_empty()
            {
                bad.push(i + 1);
                continue;
            }
            rows.push(row(&cells[0], &cells[1], cells.get(2).map(String::as_str))?)
        }
        if !bad.is_empty() {
            let mut shown = bad
                .iter()
                .take(10)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            if bad.len() > 10 {
                shown.push_str(", ...")
            }
            let usage = if shortcut {
                "targetId,parentId[,name] (quote a name that holds commas)"
            } else {
                "fileId,destFolderId"
            };
            return Err(invalid(format!(
                "Invalid batch line(s): {shown}\nSuggestion: Each line must be {usage}"
            )));
        }
        if rows.is_empty() {
            return Err(invalid(if shortcut {
                "The batch input holds no shortcuts"
            } else {
                "The batch input holds no moves"
            }));
        }
        return Ok(rows);
    }
    if legacy || (!shortcut && !a.has("to") && a.pos.len() == 2) {
        return Ok(vec![row(a.arg(0)?, a.arg(1)?, None)?]);
    }
    if shortcut && a.pos.is_empty() {
        return Err(invalid(
            "Specify <target-id-or-url> --parent <folder-id>, or --batch <file|->",
        ));
    }
    let parent = a
        .get(if shortcut { "parent" } else { "to" })
        .ok_or_else(|| {
            invalid(if shortcut {
                "--parent is required\nSuggestion: Use \"root\" for My Drive root"
            } else {
                "Specify <file-id> <folder-id>, <ids...> --to <folder-id>, or --batch <file|->"
            })
        })?;
    if a.pos.is_empty() {
        return Err(invalid("Give at least one file ID to move with --to"));
    }
    a.pos
        .iter()
        .map(|target| row(target, parent, a.get("name")))
        .collect()
}
fn move_file(client: &Client, row: &Row) -> Result<Value> {
    let path = format!("/files/{}", row.target);
    let meta = request(
        client,
        "move file",
        "GET",
        &format!("{path}?fields=parents&supportsAllDrives=true"),
        Value::Null,
    )?;
    let mut params = vec![
        ("addParents", row.parent.clone()),
        ("fields", WRITE_FIELDS.into()),
        ("supportsAllDrives", "true".into()),
    ];
    let previous = items(&meta, "parents")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(",");
    if !previous.is_empty() {
        params.push(("removeParents", previous))
    }
    request(
        client,
        "move file",
        "PATCH",
        &query(&path, &params),
        Value::Null,
    )
}
fn csv(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"')
            }
            '"' if quoted => quoted = false,
            '"' if field.trim().is_empty() => {
                quoted = true;
                field.clear()
            }
            ',' if !quoted => {
                fields.push(field.trim().into());
                field.clear()
            }
            _ => field.push(ch),
        }
    }
    fields.push(field.trim().into());
    fields
}
fn lookup(id: &str, fields: &str) -> Call {
    Call(
        "GET",
        query(
            &format!("/files/{id}"),
            &[
                ("supportsAllDrives", "true".into()),
                ("fields", fields.into()),
            ],
        ),
        None,
    )
}
fn existing(row: &Row) -> Call {
    let filter = format!(
        "mimeType = '{SHORTCUT}' and shortcutDetails.targetId = '{}' and trashed = false",
        quote(&row.target)
    );
    Call(
        "GET",
        query(
            "/files",
            &[
                ("supportsAllDrives", "true".into()),
                ("q", filter),
                ("fields", "files(id,name,parents)".into()),
                ("pageSize", "100".into()),
                ("includeItemsFromAllDrives", "true".into()),
            ],
        ),
        None,
    )
}
fn plan_move(row: &Row, r: &Reply, out: &mut Value, dry: bool) -> Result<Option<Call>> {
    if !r.ok() {
        return Err(invalid(r.message()));
    }
    let parents = items(&r.1, "parents");
    if r.1["name"].is_string() {
        out["name"] = r.1["name"].clone()
    }
    out["previousParents"] = json!(parents);
    let remove = parents
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| *p != row.parent)
        .collect::<Vec<_>>();
    if !parents.is_empty() && remove.is_empty() {
        out["parents"] = json!(parents);
        out["note"] = "Already in destination".into();
        return Ok(None);
    }
    if dry {
        return Ok(None);
    }
    let mut params = vec![
        ("supportsAllDrives", "true".into()),
        ("addParents", row.parent.clone()),
        ("fields", "id,name,parents".into()),
    ];
    if !remove.is_empty() {
        params.push(("removeParents", remove.join(",")))
    }
    Ok(Some(Call(
        "PATCH",
        query(&format!("/files/{}", row.target), &params),
        Some(json!({})),
    )))
}
fn plan_link(row: &Row, replies: &[Reply], out: &mut Value, dry: bool) -> Result<Option<Call>> {
    let target = &replies[0];
    let parent = &replies[1];
    if !parent.ok() {
        return Err(invalid(format!(
            "Parent folder not accessible: {}",
            parent.message()
        )));
    }
    let p = &parent.1;
    if p["mimeType"] != FOLDER {
        return Err(invalid(format!(
            "Parent {} is not a folder ({})",
            row.parent,
            p["mimeType"].as_str().unwrap_or("unknown type")
        )));
    }
    if p["trashed"] == true {
        return Err(invalid(format!("Parent {} is in the trash", row.parent)));
    }
    if p["capabilities"]["canAddChildren"] == false {
        return Err(invalid(format!(
            "No permission to add items to parent {}",
            row.parent
        )));
    }
    if target.ok() {
        out["name"] = row
            .name
            .as_deref()
            .or(target.1["name"].as_str())
            .unwrap_or(&row.target)
            .into();
        if target.1["trashed"] == true {
            out["note"] = "Target is in the trash".into()
        }
    } else if dry || row.name.is_none() {
        let hint = if row.name.is_some() {
            ""
        } else {
            " (pass a name to try creating the shortcut anyway)"
        };
        return Err(invalid(format!(
            "Target not accessible: {}{hint}",
            target.message()
        )));
    } else {
        out["note"] = format!(
            "Target could not be read ({}); using the given name",
            target.message()
        )
        .into()
    }
    if let Some(found) = replies.get(2) {
        if found.ok() {
            if let Some(file) = items(&found.1, "files").iter().find(|f| {
                f["id"].is_string()
                    && items(f, "parents")
                        .iter()
                        .any(|id| id == &row.parent || id == &p["id"])
            }) {
                out["shortcutId"] = file["id"].clone();
                out["existing"] = true.into();
                out["note"] =
                    "A shortcut to this target already exists in the parent; none created".into();
                if file["name"].is_string() {
                    out["name"] = file["name"].clone()
                }
                return Ok(None);
            }
        } else {
            let mut note = text(out, "note").to_owned();
            if !note.is_empty() {
                note.push_str("; ")
            }
            out["note"] = format!(
                "{note}Could not check for an existing shortcut ({})",
                found.message()
            )
            .into();
        }
    }
    if dry {
        return Ok(None);
    }
    Ok(Some(Call(
        "POST",
        "/files?supportsAllDrives=true&fields=id%2Cname%2Cparents%2CshortcutDetails".into(),
        Some(
            json!({"name":out["name"],"mimeType":SHORTCUT,"parents":[row.parent],"shortcutDetails":{"targetId":row.target}}),
        ),
    )))
}
fn process(
    client: &Client,
    a: &Args,
    links: bool,
    group: &[Row],
    chunk: usize,
    seen: &mut HashSet<(String, Option<String>)>,
) -> Result<Vec<Value>> {
    let dry = a.has("dry-run");
    let mut lookups = vec![];
    let mut output = vec![];
    let mut slots = vec![];
    for (i, row) in group.iter().enumerate() {
        let mut out = if links {
            json!({"targetId":row.target,"parent":row.parent,"status":"ok"})
        } else {
            json!({"fileId":row.target,"dest":row.parent,"status":"ok"})
        };
        if let Some(name) = &row.name {
            out["name"] = name.clone().into()
        }
        let duplicate = !seen.insert((row.target.clone(), links.then(|| row.parent.clone())));
        if duplicate {
            out["status"] = "error".into();
            out["error"] = if links {
                "Duplicate targetId,parentId in input; only the first entry is used"
            } else {
                "Duplicate fileId in input; only the first entry is moved"
            }
            .into()
        }
        // Shortcut responses are grouped by input row. Duplicate moves, by
        // contrast, have no lookup slot in the batch.
        if links || !duplicate {
            let start = lookups.len();
            if links {
                lookups.push(lookup(&row.target, "id,name,mimeType,trashed"));
                lookups.push(lookup(
                    &row.parent,
                    "id,name,mimeType,trashed,capabilities/canAddChildren",
                ));
                if !a.has("allow-duplicates") {
                    lookups.push(existing(row))
                }
            } else {
                lookups.push(lookup(&row.target, "id,name,parents"))
            }
            if !duplicate {
                slots.push((i, start..lookups.len()))
            }
        }
        output.push(out)
    }
    let answers = http::all(client, &lookups, chunk)?;
    let mut writes = vec![];
    let mut indices = vec![];
    for (i, range) in slots {
        let row = &group[i];
        let out = &mut output[i];
        let replies = &answers[range];
        let plan = if links {
            plan_link(row, replies, out, dry)
        } else {
            plan_move(row, &replies[0], out, dry)
        };
        match plan {
            Ok(Some(request)) => {
                indices.push(i);
                writes.push(request)
            }
            Ok(None) if dry => out["dryRun"] = true.into(),
            Ok(None) => (),
            Err(e) => {
                out["status"] = "error".into();
                out["error"] = e.1.into()
            }
        }
    }
    for (index, r) in indices.into_iter().zip(http::all(client, &writes, chunk)?) {
        let out = &mut output[index];
        if !r.ok() {
            out["status"] = "error".into();
            out["error"] = r.message().into();
            continue;
        }
        if r.1["name"].is_string() {
            out["name"] = r.1["name"].clone()
        }
        if links {
            out["shortcutId"] = r.1["id"].clone()
        } else if r.1["parents"].is_array() {
            out["parents"] = r.1["parents"].clone()
        }
    }
    Ok(output)
}
pub(super) fn run(client: &Client, a: &Args, links: bool) -> Result<()> {
    let dry = a.has("dry-run");
    let legacy = !links && !dry && !a.has("to") && !a.has("batch") && a.pos.len() == 2;
    let input = rows(a, links, legacy)?;
    if legacy {
        let row = &input[0];
        let out = move_file(client, row)?;
        println!("Moved: {} ({})", text(&out, "name"), text(&out, "id"));
        if let Some(p) = out["parents"][0].as_str() {
            println!("  Folder: {p}")
        }
        return Ok(());
    }
    let chunk = chunk_size(a)?;
    let mut seen = HashSet::new();
    let (mut errors, mut existing, mut created) = (0, 0, 0);
    for group in input.chunks(chunk) {
        for out in process(client, a, links, group, chunk, &mut seen)? {
            if out["status"] == "error" {
                errors += 1
            } else if out["existing"] == true {
                existing += 1
            } else if out["shortcutId"].is_string() && !dry {
                created += 1
            }
            println!("{out}")
        }
    }
    let mut summary = json!({"total":input.len(),"ok":input.len()-errors,"error":errors});
    if links {
        summary["created"] = created.into();
        summary["existing"] = existing.into()
    }
    summary["dryRun"] = dry.into();
    println!("{}", json!({"summary":summary}));
    if errors > 0 {
        std::process::exit(5)
    }
    Ok(())
}

#[cfg(test)]
mod tests;
