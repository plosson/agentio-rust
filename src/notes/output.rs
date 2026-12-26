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
    let title = if js_truthy(&n["name"]) {
        js_label(&n["name"])
    } else {
        "(untitled)".into()
    };
    println!("{title}\n  ID: {}", js_field(n, "id"));
    for (field, label) in [("folder", "Folder"), ("modified", "Modified")] {
        if js_truthy(&n[field]) {
            println!("  {label}: {}", js_label(&n[field]));
        }
    }
    Ok(())
}

fn folder(f: &Value) -> Result<()> {
    if f.is_null() {
        return Err(missing("null", "folder.name"));
    }
    let account = if js_truthy(&f["account"]) {
        format!(" ({})", js_label(&f["account"]))
    } else {
        String::new()
    };
    println!(
        "{}{account}\n  ID: {}",
        js_field(f, "name"),
        js_field(f, "id")
    );
    Ok(())
}

fn collection(rows: &Value, folders: bool) -> Result<()> {
    let count = collection_length(rows);
    if count.as_ref().and_then(Value::as_f64) == Some(0.) {
        println!(
            "{}",
            if folders {
                "No folders"
            } else {
                "No notes found"
            }
        );
        return Ok(());
    }
    let label = if folders { "Folders" } else { "Notes" };
    let n = count
        .as_ref()
        .map(js_label)
        .unwrap_or_else(|| "undefined".into());
    println!("{label} ({n})\n");
    let emit = |item: &Value| {
        if folders {
            return folder(item);
        }
        summary(item)?;
        println!();
        Ok(())
    };
    match rows {
        Value::Array(items) => items.iter().try_for_each(emit),
        Value::String(text) => text
            .chars()
            .try_for_each(|c| emit(&Value::String(c.to_string()))),
        _ => Err(js_not_iterable(rows)),
    }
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
        "folders" => collection(&out["folders"], true)?,
        "search" | "list" => collection(&out["notes"], false)?,
        "get" => {
            let field = match a.get("format").unwrap_or("markdown") {
                "html" => "bodyHtml",
                "text" => "body",
                "markdown" => "bodyMarkdown",
                _ => return Err(invalid("Invalid format")),
            };
            summary(&out)?;
            if js_truthy(&out["created"]) {
                println!("  Created: {}", js_label(&out["created"]));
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
