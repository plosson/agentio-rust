use super::*;
use crate::{google::items, mcp};

pub(super) fn visible(data: &Value, profiles: &[Value]) -> Vec<Value> {
    data["config"]["mcp"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| profiles.iter().any(|p| p["service"] == **id))
        .map(|(id, d)| json!({"id":id,"kind":"mcp","hash":mcp::revision(d)}))
        .collect()
}
pub(super) fn read(data: &Value, key: &Value, id: &str) -> Result<(u16, Value)> {
    vault::check_profile_refs(data)?;
    let def = &data["config"]["mcp"][id];
    if !def.is_object()
        || !items(&data["config"]["profiles"], id)
            .iter()
            .filter_map(vault::name)
            .any(|p| allowed(key, id, p))
    {
        return Err(missing(id));
    }
    Ok((
        200,
        json!({"kind":"mcp","hash":mcp::revision(def),"definition":def}),
    ))
}

fn missing(id: &str) -> Error {
    Error("NOT_FOUND", format!("No service definition \"{id}\""))
}

pub(super) struct Definition {
    value: Value,
    expected: Value,
}

pub(super) fn parse(req: &Request, id: &str, extensions: &Value) -> Result<Definition> {
    let v = parse_object(req.body(), false)?;
    if v["kind"] != "mcp" {
        return Err(invalid("kind must be \"mcp\""));
    }
    if !v["ifHash"].is_null() && !v["ifHash"].is_string() {
        return Err(invalid("ifHash must be a string"));
    }
    let definition = mcp::parse_definition(id, &v["definition"])?;
    mcp::check_commands(id, items(&definition["catalog"], "tools"), extensions)?;
    Ok(Definition {
        value: definition,
        expected: v["ifHash"].clone(),
    })
}

pub(super) fn write(
    writer: Option<Store>,
    id: &str,
    key: &Value,
    body: Option<Definition>,
) -> Result<(u16, Value)> {
    let mut store = writer.ok_or_else(cannot_manage)?;
    let config = &store.data["config"];
    let profiles = vault::profile_list(&config["profiles"][id]).map_err(|_| {
        Error("UNKNOWN_ERROR", "(config.profiles[id] ?? []).map is not a function. (In '(config.profiles[id] ?? []).map(getProfileName)', '(config.profiles[id] ?? []).map' is undefined)".into())
    })?;
    if let Some(entry) = profiles.iter().find(|entry| entry.is_null()) {
        return Err(crate::cli::js_missing_object(Some(entry), "entry.name"));
    }
    if !config["mcp"].is_null() && !config["mcp"].is_object() {
        return Err(invalid("Invalid MCP definition map"));
    }
    let current = &config["mcp"][id];
    let exists = config["mcp"].get(id).is_some();
    let used = exists && !profiles.is_empty();
    let reachable = |p: &Value| vault::name(p).is_some_and(|name| allowed(key, id, name));
    let hidden = used && !profiles.iter().any(reachable);
    if let Some(Definition {
        value: definition,
        expected,
    }) = body
    {
        if hidden {
            return Err(invalid(format!(
                "\"{id}\" is already taken on the hub\nSuggestion: Pick another name"
            )));
        }
        let previous = exists.then(|| mcp::revision(current));
        if (used && expected.as_str() != previous.as_deref()) || (!used && !expected.is_null()) {
            return Err(invalid(format!(
                "{id} changed on the hub since it was read\nSuggestion: Run the command again"
            )));
        }
        // The URL is shared by every profile. Redirecting it also changes
        // where other clients will present their credentials.
        if used && current["url"] != definition["url"] && !profiles.iter().all(reachable) {
            return Err(Error(
                "PERMISSION_DENIED",
                "Changing the MCP server URL requires access to every profile of this service"
                    .into(),
            ));
        }
        let digest = mcp::revision(&definition);
        if previous.as_ref() != Some(&digest) {
            store.data["config"]["mcp"][id] = definition;
            store.save()?;
        }
        Ok((
            if used { 200 } else { 201 },
            json!({"id":id,"kind":"mcp","hash":digest}),
        ))
    } else {
        if hidden || !current.is_object() {
            return Err(missing(id));
        }
        if used {
            return Err(invalid(format!(
                "{id} still has profiles\nSuggestion: Remove them first: agentio {id} profile remove --profile <name>"
            )));
        }
        store.data["config"]["mcp"]
            .as_object_mut()
            .and_then(|defs| defs.shift_remove(id))
            .ok_or_else(|| missing(id))?;
        store.save()?;
        Ok((204, Value::Null))
    }
}
