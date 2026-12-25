use super::*;
use crate::{google::items, mcp};
use std::io::Read;
fn hash(d: &Value) -> String {
    format!("{:x}", Sha256::digest(d.to_string().as_bytes()))
}
pub(super) fn visible(data: &Value, profiles: &[Value]) -> Vec<Value> {
    data["config"]["mcp"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(id, _)| profiles.iter().any(|p| p["service"] == **id))
        .map(|(id, d)| json!({"id":id,"kind":"mcp","hash":hash(d)}))
        .collect()
}
fn reached(data: &Value, key: &Value, id: &str) -> bool {
    items(&data["config"]["profiles"], id)
        .iter()
        .filter_map(vault::name)
        .any(|p| allowed(key, id, p))
}
pub(super) fn route(
    home: &Path,
    req: &mut Request,
    id: &str,
    data: &Value,
    key: &Value,
    password: Option<&str>,
    json: bool,
    token: &str,
) -> (u16, Value) {
    let unknown = || error_response(Error("NOT_FOUND", "Not found".into()));
    if !id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        || id == "constructor"
    {
        return unknown();
    }
    let action = match req.method().as_str() {
        "GET" => {
            let def = &data["config"]["mcp"][id];
            if !def.is_object() || !reached(data, key, id) {
                return error_response(missing(id));
            }
            return (200, json!({"kind":"mcp","hash":hash(def),"definition":def}));
        }
        "PUT" => "define",
        "DELETE" => "undefine",
        _ => return unknown(),
    };
    if !manages(key) {
        return error_response(denied());
    }
    let body = if action == "define" {
        match read_definition(req, id) {
            Ok(value) => Some(value),
            Err(err) => return error_response(err),
        }
    } else {
        None
    };
    let result = write(home, req, id, password, token, body);
    Audit::new(json, key, action, id, "-").finish(&result);
    result.unwrap_or_else(error_response)
}

fn denied() -> Error {
    Error(
        "PERMISSION_DENIED",
        "This token may not manage profiles\nSuggestion: Ask the hub owner to allow this key to manage profiles".into(),
    )
}

fn missing(id: &str) -> Error {
    Error("NOT_FOUND", format!("No service definition \"{id}\""))
}

fn read_definition(req: &mut Request, id: &str) -> Result<(Value, Value)> {
    // A definition can contain non-ASCII text. Bound the raw body before
    // parsing, then enforce the reference's UTF-16 limit on the definition.
    const MAX_BODY: u64 = 3 * 2 * 1024 * 1024 + 4096;
    let mut buf = vec![];
    req.as_reader().take(MAX_BODY + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_BODY {
        return Err(invalid("Invalid MCP definition: too large"));
    }
    let v: Value = serde_json::from_slice(&buf).map_err(|_| invalid("Body must be JSON"))?;
    if !v.is_object() {
        return Err(invalid("Body must be a JSON object"));
    }
    if v["kind"] != "mcp" {
        return Err(invalid("kind must be \"mcp\""));
    }
    if !v["ifHash"].is_null() && !v["ifHash"].is_string() {
        return Err(invalid("ifHash must be a string"));
    }
    let definition = mcp::parse_definition(id, &v["definition"])?;
    if crate::plugins::lookup(id).is_some() || matches!(id, "rss" | "whatsapp") {
        return Err(invalid(format!("\"{id}\" is already an agentio command")));
    }
    if crate::catalog::load()["help"].get(id).is_some() || matches!(id, "config" | "setup") {
        return Err(invalid(format!("Service id is reserved by Agentio: {id}")));
    }
    Ok((definition, v["ifHash"].clone()))
}

fn write(
    home: &Path,
    req: &Request,
    id: &str,
    password: Option<&str>,
    token: &str,
    body: Option<(Value, Value)>,
) -> Result<(u16, Value)> {
    let mut store = crate::store::Store::open_with(home.to_owned(), &Args::default(), password)?;
    let key = request_key(req, &store.data, token)
        .filter(|k| manages(k))
        .ok_or_else(denied)?;
    let current = &store.data["config"]["mcp"][id];
    let used = current.is_object() && !items(&store.data["config"]["profiles"], id).is_empty();
    let hidden = used && !reached(&store.data, key, id);
    if let Some((definition, expected)) = body {
        if hidden {
            return Err(invalid(format!(
                "\"{id}\" is already taken on the hub\nSuggestion: Pick another name"
            )));
        }
        let previous = current.is_object().then(|| hash(current));
        if (used && expected.as_str() != previous.as_deref()) || (!used && !expected.is_null()) {
            return Err(invalid(format!(
                "{id} changed on the hub since it was read\nSuggestion: Run the command again"
            )));
        }
        if used && current["url"] != definition["url"] {
            return Err(invalid("Remove profiles before changing the service URL"));
        }
        let digest = hash(&definition);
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
