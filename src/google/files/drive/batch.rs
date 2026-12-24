use super::*;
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
fn rows(a: &Args, shortcut: bool, legacy: bool) -> Result<Vec<Row>> {
    if a.has("batch") {
        if !a.pos.is_empty() || a.has("to") || a.has("name") || a.has("parent") {
            return Err(invalid("Use --batch on its own"));
        }
        let mut rows = vec![];
        for line in input(a, "unused", "batch")?
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let cells = line.splitn(3, ',').collect::<Vec<_>>();
            if rows.is_empty() && matches!(cells[0].trim(), "targetId" | "fileId") {
                continue;
            }
            if cells.len() < 2 || !shortcut && cells.len() > 2 {
                return Err(invalid("Invalid CSV row"));
            }
            rows.push(row(cells[0], cells[1], cells.get(2).copied())?)
        }
        if rows.is_empty() {
            return Err(invalid("Empty batch"));
        }
        return Ok(rows);
    }
    if legacy {
        return Ok(vec![row(a.arg(0)?, a.arg(1)?, None)?]);
    }
    let parent = a
        .get(if shortcut { "parent" } else { "to" })
        .ok_or_else(|| invalid("Missing destination folder"))?;
    if a.pos.is_empty() {
        return Err(invalid("Missing file ID"));
    }
    a.pos
        .iter()
        .map(|target| row(target, parent, a.get("name")))
        .collect()
}
fn move_file(client: &Client, row: &Row, out: &mut Value, dry: bool) -> Result<()> {
    let path = format!("/files/{}", row.target);
    let meta = client.get(&format!(
        "{path}?fields=id,name,parents&supportsAllDrives=true"
    ))?;
    out["name"] = meta["name"].clone();
    let parents = items(&meta, "parents");
    out["previousParents"] = json!(parents);
    if parents.iter().any(|p| p == &row.parent) {
        out["parents"] = json!(parents);
        out["note"] = "Already in destination".into();
        return Ok(());
    }
    if dry {
        return Ok(());
    }
    let mut params = vec![
        ("addParents", row.parent.clone()),
        ("fields", "id,name,parents".into()),
        ("supportsAllDrives", "true".into()),
    ];
    if !parents.is_empty() {
        params.push((
            "removeParents",
            parents
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ))
    }
    let result = client.call("PATCH", &query(&path, &params), json!({}))?;
    out["parents"] = result["parents"].clone();
    Ok(())
}
fn shortcut(client: &Client, row: &Row, out: &mut Value, a: &Args) -> Result<()> {
    let parent = client.get(&format!(
        "/files/{}?fields=id,mimeType,trashed,capabilities(canAddChildren)&supportsAllDrives=true",
        row.parent
    ))?;
    if parent["mimeType"] != FOLDER
        || parent["trashed"] == true
        || parent["capabilities"]["canAddChildren"] == false
    {
        return Err(invalid("Invalid or inaccessible parent folder"));
    }
    match client.get(&format!(
        "/files/{}?fields=id,name,trashed&supportsAllDrives=true",
        row.target
    )) {
        Ok(meta) => {
            out["name"] = row
                .name
                .as_deref()
                .or(meta["name"].as_str())
                .unwrap_or(&row.target)
                .into();
            if meta["trashed"] == true {
                out["note"] = "Target is in the trash".into()
            }
        }
        Err(e) if row.name.is_some() && !a.has("dry-run") => {
            out["name"] = json!(row.name);
            out["note"] = format!("Target could not be read ({}); using the given name", e.1).into()
        }
        Err(e) => return Err(e),
    }
    if !a.has("allow-duplicates") {
        let q = format!(
            "trashed = false and '{}' in parents and mimeType = '{SHORTCUT}' and shortcutDetails.targetId = '{}'",
            row.parent, row.target
        );
        let existing = client.get(&query(
            "/files",
            &[("q", q), ("fields", "files(id,name,parents)".into())],
        ))?;
        if let Some(found) = items(&existing, "files").iter().find(|f| {
            items(f, "parents")
                .iter()
                .any(|p| p == &row.parent || p == &parent["id"])
        }) {
            out["shortcutId"] = found["id"].clone();
            out["existing"] = true.into();
            out["note"] =
                "A shortcut to this target already exists in the parent; none created".into();
            if found["name"].is_string() {
                out["name"] = found["name"].clone()
            }
            return Ok(());
        }
    }
    if !a.has("dry-run") {
        let result=client.call("POST","/files?fields=id,name&supportsAllDrives=true",json!({"name":out["name"],"mimeType":SHORTCUT,"parents":[row.parent],"shortcutDetails":{"targetId":row.target}}))?;
        out["shortcutId"] = result["id"].clone();
    }
    Ok(())
}
pub(super) fn run(client: &Client, a: &Args, links: bool) -> Result<()> {
    let chunk = positive(a, "chunk", 50)?;
    if chunk > 100 {
        return Err(invalid("Use --chunk from 1 to 100"));
    }
    let dry = a.has("dry-run");
    let legacy = !links && !dry && !a.has("to") && !a.has("batch") && a.pos.len() == 2;
    let input = rows(a, links, legacy)?;
    let mut seen = HashSet::new();
    let mut errors = 0;
    let mut existing = 0;
    let mut created = 0;
    for group in input.chunks(chunk) {
        for row in group {
            let mut out = if links {
                json!({"targetId":row.target,"parent":row.parent,"status":"ok"})
            } else {
                json!({"fileId":row.target,"dest":row.parent,"status":"ok"})
            };
            let key = (&row.target, links.then_some(&row.parent));
            let result = if !seen.insert(key) {
                Err(invalid(if links {
                    "Duplicate targetId,parentId in input; only the first entry is used"
                } else {
                    "Duplicate fileId in input; only the first entry is moved"
                }))
            } else if links {
                shortcut(client, row, &mut out, a)
            } else {
                move_file(client, row, &mut out, dry)
            };
            if legacy {
                result?;
                println!("Moved: {} ({})", text(&out, "name"), row.target);
                if let Some(p) = out["parents"][0].as_str() {
                    println!("  Folder: {p}")
                }
                return Ok(());
            }
            if let Err(e) = result {
                out["status"] = "error".into();
                out["error"] = e.1.into();
                errors += 1
            } else {
                if dry {
                    out["dryRun"] = true.into()
                }
                if out["existing"] == true {
                    existing += 1
                } else if out["shortcutId"].is_string() {
                    created += 1
                }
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
