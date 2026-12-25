use super::*;
use crate::remote::Hub;
use std::path::Path;

/// The CLI has the complete command catalog. Daemon workers carry only the
/// external plugin specs, so check the built-in registry independently.
pub(crate) fn check_id(id: &str, cat: &Value) -> Result<()> {
    if crate::plugins::lookup(id).is_some()
        || matches!(id, "rss" | "whatsapp")
        || cat["external"].get(id).is_some()
    {
        return Err(invalid(format!("\"{id}\" is already an agentio command")));
    }
    if crate::plugins::reserved(id) || id == "usage" || cat["help"].get(id).is_some() {
        return Err(invalid(format!("Service id is reserved by Agentio: {id}")));
    }
    Ok(())
}

pub(crate) fn available(id: &str, cat: &Value) -> bool {
    command_name(id) && check_id(id, cat).is_ok()
}

/// A saved server without a catalog cannot register commands or a lifecycle.
pub(crate) fn registered(id: &str, def: &Value, cat: &Value) -> bool {
    def["catalog"]["tools"].is_array() && available(id, cat)
}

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
    snapshot
        .as_object_mut()?
        .retain(|id, def| available(id, cat) && parse_definition(id, def).is_ok());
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
    if crate::plugins::safe_mode() {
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
    let ids = rows.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    crate::dynamic::install(cat, rows, &ids, docs);
}
