use super::*;
use crate::remote::Hub;
use std::path::Path;

// Documentation must remain usable without a passphrase or a reachable hub.
// Read a snapshot without acquiring the writer lock or changing saved credentials.
fn definitions(home: &Path, cat: &Value) -> Option<Value> {
    let mut snapshot = match Hub::from_home(home).ok()? {
        Some(hub) => Backend::remote(hub, home, None, cat).ok()?.data()["config"]["mcp"].clone(),
        None => {
            let path = std::fs::read_to_string(home.join("vault.path")).ok()?;
            let mut data = vault::read(home, path.trim())?;
            data.get_mut("config")?.get_mut("mcp")?.take()
        }
    };
    snapshot.as_object_mut()?.retain(|id, def| {
        command_name(id) && cat["help"].get(id).is_none() && parse_definition(id, def).is_ok()
    });
    Some(snapshot)
}
fn commands(id: &str, def: &Value, cat: &Value) -> Result<Vec<help::Command>> {
    let mut result = vec![];
    let slugs = items(&def["catalog"], "tools")
        .iter()
        .map(|t| text(t, "slug"));
    for op in ["tools", "call", "refresh"].into_iter().chain(slugs) {
        result.push(help::command(id, def, cat, &[op])?);
    }
    for action in ["list", "update", "rename", "remove", "add"] {
        result.push(help::command(id, def, cat, &["profile", action])?);
    }
    Ok(result)
}
pub fn register(cat: &mut Value, home: &Path) {
    if std::env::var("AGENTIO_SAFE_MODE").as_deref() == Ok("1") {
        return;
    }
    let Some(Value::Object(defs)) = definitions(home, cat) else {
        return;
    };
    let mut rows = vec![];
    let mut docs = vec![];
    for (id, def) in defs {
        let Ok(entries) = commands(&id, &def, cat) else {
            continue;
        };
        let title = text(&def, "displayName");
        let desc = format!("MCP server {title} ({})", text(&def, "url"));
        cat["plugins"][&id] = json!({"title":title,"description":desc});
        rows.push((id, desc));
        for entry in entries {
            let path = text(&entry.metadata, "command");
            if !entry.examples.is_empty() {
                cat["examples"][path] = entry.examples.into();
            }
            docs.push(entry.metadata);
        }
    }
    if rows.is_empty() {
        return;
    }
    let commands = cat["docs"]["commands"].as_array_mut().unwrap();
    let index = commands
        .iter()
        .position(|c| c["group"] == "meta")
        .unwrap_or(commands.len());
    commands.splice(index..index, docs);
    let services = rows
        .iter()
        .map(|(id, _)| id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut pages = vec![];
    for entry in commands {
        let Some(op) = text(entry, "command").strip_prefix("agentio profile ") else {
            continue;
        };
        if !matches!(op, "add" | "rename" | "remove" | "reauth") {
            continue;
        }
        let page = format!("profile {op}");
        let desc = &mut entry["argumentDetails"][0]["description"];
        if let Some(prefix) = desc.as_str().and_then(|s| s.strip_suffix(')')) {
            let updated = format!("{prefix}, {services})");
            *desc = updated.clone().into();
            pages.push((page, updated));
        }
    }
    for (page, updated) in pages {
        cat["help"][&page] = help::profile_services(text(&cat["help"], &page), &updated).into();
    }
    cat["help"][""] = help::services(text(&cat["help"], ""), rows).into();
}
