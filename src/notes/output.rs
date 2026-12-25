use super::*;
fn summary(n: &Value) {
    println!(
        "{}\n  ID: {}",
        n["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(untitled)"),
        n["id"].as_str().unwrap_or_default()
    );
    for (field, label) in [("folder", "Folder"), ("modified", "Modified")] {
        if let Some(v) = n[field].as_str().filter(|v| !v.is_empty()) {
            println!("  {label}: {v}");
        }
    }
}
pub(super) fn print(a: &Args, op: &str, mut out: Value) -> Result<()> {
    if op == "folders" {
        out = json!({"folders":items(&out,"folders")})
    }
    if matches!(op, "list" | "search") {
        out = json!({"notes":items(&out,"notes")})
    }
    if op == "delete" {
        let id = out["id"].as_str().unwrap_or(a.arg(0)?.trim());
        if a.has("json") {
            println!("{:#}", json!({"id":id,"deleted":true}));
        } else {
            println!("Moved to Recently Deleted: {id}");
        }
        return Ok(());
    }
    if matches!(op, "create" | "update" | "get") {
        out = out["note"].take();
        if !out.is_object() {
            return Err(Error("API_ERROR", "Missing note".into()));
        }
        if op != "get" {
            let mut summary = json!({});
            for key in ["id", "name", "folder", "created", "modified"] {
                if let Some(value) = out.get_mut(key) {
                    summary[key] = value.take()
                }
            }
            out = summary;
        }
    }
    if a.has("json") {
        println!("{out:#}");
        return Ok(());
    }
    match op {
        "folders" => {
            let folders = out["folders"]
                .as_array()
                .ok_or_else(|| config("Missing folders"))?;
            if folders.is_empty() {
                println!("No folders");
            } else {
                println!("Folders ({})\n", folders.len());
            }
            for f in folders {
                println!(
                    "{}{}\n  ID: {}",
                    f["name"].as_str().unwrap_or_default(),
                    f["account"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .map(|v| format!(" ({v})"))
                        .unwrap_or_default(),
                    f["id"].as_str().unwrap_or_default()
                );
            }
        }
        "search" | "list" => {
            let notes = out["notes"]
                .as_array()
                .ok_or_else(|| config("Missing notes"))?;
            if notes.is_empty() {
                println!("No notes found");
            } else {
                println!("Notes ({})\n", notes.len());
            }
            for n in notes {
                summary(n);
                println!();
            }
        }
        "get" => {
            let field = match a.get("format").unwrap_or("markdown") {
                "html" => "bodyHtml",
                "text" => "body",
                "markdown" => "bodyMarkdown",
                _ => return Err(invalid("Invalid format")),
            };
            summary(&out);
            if let Some(v) = out["created"].as_str().filter(|v| !v.is_empty()) {
                println!("  Created: {v}");
            }
            println!("---\n{}", out[field].as_str().unwrap_or_default());
        }
        _ => {
            println!(
                "{} note",
                if op == "create" { "Created" } else { "Updated" }
            );
            summary(&out);
        }
    }
    Ok(())
}
