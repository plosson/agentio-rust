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
    let missing = (
        404,
        json!({"code":"NOT_FOUND","error":"Unknown service definition"}),
    );
    if !mcp::command_name(id) {
        return missing;
    }
    if req.method().as_str() == "GET" {
        let def = &data["config"]["mcp"][id];
        if !def.is_object() || !reached(data, key, id) {
            return missing;
        }
        return (200, json!({"kind":"mcp","hash":hash(def),"definition":def}));
    }
    if !manages(key) {
        return (403, json!({"error":"Managing services is not permitted"}));
    }
    let action = match req.method().as_str() {
        "PUT" => "define",
        "DELETE" => "undefine",
        _ => return missing,
    };
    let result = write(home, req, id, password, token);
    Audit::new(json, key, action, id, "-").finish(&result);
    match result {
        Ok(v) => v,
        Err(Error(code, e)) => (
            match code {
                "PERMISSION_DENIED" => 403,
                "NOT_FOUND" => 404,
                "INVALID_PARAMS" => 400,
                _ => 500,
            },
            json!({"code":code,"error":e}),
        ),
    }
}
fn write(
    home: &Path,
    req: &mut Request,
    id: &str,
    password: Option<&str>,
    token: &str,
) -> Result<(u16, Value)> {
    if crate::catalog::load()["help"].get(id).is_some() {
        return Err(invalid("Reserved command name"));
    }
    let body = match req.method().as_str() {
        "DELETE" => None,
        "PUT" => {
            let mut buf = vec![];
            req.as_reader().take(2101249).read_to_end(&mut buf)?;
            if buf.len() > 2101248 {
                return Err(invalid("Request too large"));
            }
            let v: Value = serde_json::from_slice(&buf).map_err(|_| invalid("Expected JSON"))?;
            if v["kind"] != "mcp" {
                return Err(invalid("Expected MCP service"));
            }
            mcp::verify(&v["definition"])?;
            Some(v)
        }
        _ => return Err(invalid("Unexpected service method")),
    };
    let mut store = crate::store::Store::open_with(home.to_owned(), &Args::default(), password)?;
    let key = request_key(req, &store.data, token)
        .filter(|k| manages(k))
        .ok_or_else(|| {
            Error(
                "PERMISSION_DENIED",
                "Managing services is not permitted".into(),
            )
        })?;
    let used = !items(&store.data["config"]["profiles"], id).is_empty();
    let current = &store.data["config"]["mcp"][id];
    if used && (!current.is_object() || !reached(&store.data, key, id)) {
        return Err(Error("NOT_FOUND", "Unknown service definition".into()));
    }
    let answer = if let Some(mut v) = body {
        if (used && v["ifHash"] != hash(current)) || (!used && !v["ifHash"].is_null()) {
            return Err(invalid("Service changed on hub, try again"));
        }
        let def = v["definition"].take();
        if used && current["url"] != def["url"] {
            return Err(invalid("Remove profiles before changing the service URL"));
        }
        let digest = hash(&def);
        store.data["config"]["mcp"][id] = def;
        (
            if used { 200 } else { 201 },
            json!({"id":id,"kind":"mcp","hash":digest}),
        )
    } else {
        if used {
            return Err(invalid("Remove profiles before deleting a definition"));
        }
        store.data["config"]["mcp"]
            .as_object_mut()
            .and_then(|d| d.remove(id))
            .ok_or_else(|| Error("NOT_FOUND", "Unknown service definition".into()))?;
        (200, json!({"id":id,"removed":true}))
    };
    store.save()?;
    Ok(answer)
}
