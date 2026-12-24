use super::*;
use crate::{google::items, store::Store};

pub(super) fn services(data: &Value, extensions: &Value) -> Value {
    let cat = crate::catalog::load();
    let mut out = json!({});
    for (id, p) in cat["plugins"].as_object().into_iter().flatten() {
        if p["admin"].is_object() {
            out[id] = p["admin"].clone()
        }
    }
    for (id, plugin) in extensions["external"].as_object().into_iter().flatten() {
        let spec = &plugin["spec"];
        out[id] = json!({"displayName":spec["displayName"],"addable":spec["profile"].is_object(),"session":false,"reauth":spec["profile"]["reauth"]==true});
        if let Some(color) = spec["brand"]["color"].as_str().filter(|s| {
            s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            out[id]["color"] = color.into()
        }
    }
    for (id, def) in data["config"]["mcp"].as_object().into_iter().flatten() {
        if !crate::mcp::command_name(id) || cat["help"].get(id).is_some() || out.get(id).is_some() {
            continue;
        }
        let tools = items(&def["catalog"], "tools");
        let held = tools
            .iter()
            .filter(|t| t["held"] == true)
            .map(|t| &t["slug"])
            .collect::<Vec<_>>();
        let write = tools
            .iter()
            .filter(|t| t["held"] == true || t["access"] != "read")
            .count();
        out[id] = json!({"displayName":def["displayName"],"addable":true,"session":false,"reauth":true,"mcp":{"url":def["url"],"tools":tools.len(),"write":write,"held":held,"fetchedAt":def["catalog"]["fetchedAt"]}});
    }
    json!({"services":out})
}
pub(super) fn profile(
    store: &mut Store,
    svc: &str,
    id: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    let Some(body) = body else {
        crate::profiles::mutate_name(&mut store.data, svc, id, None)?;
        store.save()?;
        return Ok((204, Value::Null));
    };
    if let Some(to) = body.get("name") {
        let to = to
            .as_str()
            .ok_or_else(|| invalid("name must be a string"))?;
        crate::profiles::mutate_name(&mut store.data, svc, id, Some(to))?;
        store.save()?;
        crate::usage::rename(&store.path, svc, id, to);
        return Ok((200, json!({"service":svc,"name":to})));
    }
    let p = store.data["config"]["profiles"][svc]
        .as_array_mut()
        .and_then(|v| v.iter_mut().find(|p| vault::name(p) == Some(id)))
        .ok_or_else(|| Error("NOT_FOUND", "Profile not found".into()))?;
    if p.is_string() {
        *p = json!({"name":id})
    }
    let mut response = json!({"service":svc,"name":id});
    if let Some(description) = body.get("description") {
        let d = description
            .as_str()
            .ok_or_else(|| invalid("description must be a string"))?
            .trim();
        if d.is_empty() {
            p.as_object_mut().unwrap().remove("description");
        } else {
            p["description"] = d.into()
        }
        response["description"] = d.into()
    }
    if body.get("description").is_none() || body.get("readOnly").is_some() {
        let flag = body["readOnly"]
            .as_bool()
            .ok_or_else(|| invalid("readOnly must be a boolean"))?;
        if flag {
            p["readOnly"] = true.into()
        } else {
            p.as_object_mut().unwrap().remove("readOnly");
        }
        response["readOnly"] = flag.into()
    }
    store.save()?;
    Ok((200, response))
}
