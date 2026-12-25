use super::*;
fn missing(value: &str, field: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!("{value} is not an object (evaluating '{field}')"),
    )
}
fn summary(n: &Value) -> Result<()> {
    if n.is_null() {
        return Err(missing("null", "note.name"));
    }
    println!(
        "{}\n  ID: {}",
        n["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("(untitled)"),
        js_field(n, "id")
    );
    for (field, label) in [("folder", "Folder"), ("modified", "Modified")] {
        if let Some(v) = n[field].as_str().filter(|v| !v.is_empty()) {
            println!("  {label}: {v}");
        }
    }
    Ok(())
}
pub(super) fn print(a: &Args, op: &str, mut out: Value) -> Result<()> {
    if matches!(op, "folders" | "list" | "search") {
        let key = if op == "folders" { "folders" } else { "notes" };
        let rows = out
            .get_mut(key)
            .map(Value::take)
            .filter(|v| !v.is_null())
            .unwrap_or_else(|| json!([]));
        out = json!({(key):rows});
    }
    if op == "delete" {
        let id = out
            .get("id")
            .filter(|id| !id.is_null())
            .cloned()
            .unwrap_or(Value::from(a.arg(0)?.trim_matches(js_space)));
        if a.has("json") {
            println!("{}", js_json(&json!({"id":id,"deleted":true}), true));
        } else {
            println!("Moved to Recently Deleted: {}", js_label(&id));
        }
        return Ok(());
    }
    if matches!(op, "create" | "update" | "get") {
        let note = out.get_mut("note").map(Value::take);
        if op == "get" && note.is_none() {
            if a.has("json") {
                println!("undefined");
                return Ok(());
            }
            return Err(missing("undefined", "note.name"));
        }
        out = note.unwrap_or_default();
        if op != "get" && out.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "Cannot destructure property 'id' from null or undefined value".into(),
            ));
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
        println!("{}", js_json(&out, true));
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
                if f.is_null() {
                    return Err(missing("null", "folder.name"));
                }
                println!(
                    "{}{}\n  ID: {}",
                    js_field(f, "name"),
                    f["account"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .map(|v| format!(" ({v})"))
                        .unwrap_or_default(),
                    js_field(f, "id")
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
                summary(n)?;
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
            summary(&out)?;
            if let Some(v) = out["created"].as_str().filter(|v| !v.is_empty()) {
                println!("  Created: {v}");
            }
            println!("---\n{}", js_field(&out, field));
        }
        _ => {
            println!(
                "{} note",
                if op == "create" { "Created" } else { "Updated" }
            );
            summary(&out)?;
        }
    }
    Ok(())
}
