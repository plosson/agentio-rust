use super::*;
use crate::remote::Hub;
use std::path::Path;

/// The CLI has the complete command catalog. Daemon workers carry only the
/// external plugin specs, so check the built-in registry independently.
fn check_id(id: &str, cat: &Value) -> Result<()> {
    if crate::plugins::find(id).is_some() || cat["external"].get(id).is_some() {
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

/// Stored definitions can predate today's wire schema. Validate the generated
/// plugin separately from import validation, just as the live registry does.
/// A broken command invalidates its server, without affecting other servers.
pub(crate) fn registered(id: &str, def: &Value, cat: &Value) -> bool {
    let Some(tools) = def["catalog"]["tools"].as_array() else {
        return false;
    };
    if !command_name(id) || text(def, "displayName").trim_matches(js_space).is_empty() {
        return false;
    }
    check_commands(id, tools, cat).is_ok()
}

// A schema can be valid JSON and still generate a command that the plugin
// registry cannot load. Reject it on hub writes and skip it on discovery.
pub(crate) fn check_commands(id: &str, tools: &[Value], cat: &Value) -> Result<()> {
    // Bun constructs the command specs before checking names in the registry.
    // Old vaults can bypass the wire format's inputSchema and label checks.
    for tool in tools {
        flags::check_schema(&tool["inputSchema"])?;
        if !["description", "title", "name"]
            .iter()
            .map(|k| &tool[*k])
            .find(|v| !v.is_null())
            .is_some_and(Value::is_string)
        {
            return Err(invalid("Invalid MCP tool description"));
        }
    }
    check_id(id, cat)?;
    let mut paths = std::collections::HashSet::from(["tools", "refresh", "call"]);
    for tool in tools {
        let slug = text(tool, "slug");
        if !crate::plugins::identifier(slug) {
            return Err(invalid(format!(
                "Plugin {id} has an invalid command path: {slug}"
            )));
        }
        if slug == "profile" {
            return Err(invalid(format!(
                r#"Plugin {id} command path "profile" is reserved"#
            )));
        }
        if !paths.insert(slug) {
            return Err(invalid(format!(
                "Plugin {id} has duplicate command path: {slug}"
            )));
        }
        if help::description(tool).is_empty() {
            return Err(invalid(format!(
                "Plugin {id} command {slug} has no description"
            )));
        }
        if let Some(flag) = flags::invalid_option(tool) {
            return Err(invalid(format!(
                "Plugin {id} command {slug} has invalid option flags: {flag}"
            )));
        }
    }
    Ok(())
}

// Documentation must remain usable without a passphrase or a reachable hub.
// Read a snapshot without acquiring the writer lock or changing saved credentials.
fn definitions(home: &Path, cat: &Value, hub: Option<&Hub>) -> Option<Value> {
    let mut snapshot = match hub {
        Some(hub) => hub.discover(home, cat).ok()?.snapshot(),
        None => {
            let path = vault::read_pointer(home).ok()?;
            let mut data = vault::read(home, &path)?;
            data.get_mut("config")?.get_mut("mcp")?.take()
        }
    };
    snapshot
        .as_object_mut()?
        .retain(|id, def| registered(id, def, cat));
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
pub fn register(cat: &mut Value, home: &Path, hub: Option<&Hub>) {
    let Some(Value::Object(defs)) = definitions(home, cat, hub) else {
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
