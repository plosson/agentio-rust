use super::*;
use crate::{google::items, store::Store};

// Shared by the initial page and the services endpoint. Do not include
// endpoints, tools or profile data in the inline script.
pub(super) fn metadata(definitions: &Value, extensions: &Value) -> Value {
    let cat = crate::catalog::load();
    let mut out = json!({});
    for service in crate::plugins::REGISTRY {
        let id = service.id();
        let mut metadata = cat["plugins"][id]["admin"].clone();
        metadata["addable"] = service.addable().into();
        metadata["session"] = matches!(service, crate::plugins::Service::Session(_)).into();
        metadata["reauth"] =
            matches!(service,crate::plugins::Service::Profile(p) if p.reauthenticate.is_some())
                .into();
        out[id] = metadata;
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
    for (id, def) in definitions.as_object().into_iter().flatten() {
        if !crate::mcp::registered(id, def, extensions) || out.get(id).is_some() {
            continue;
        }
        out[id] =
            json!({"displayName":def["displayName"],"addable":true,"session":false,"reauth":true});
    }
    out
}

// Only the authenticated services API includes stored server summaries.
// A plugin can have been installed after a definition was saved. Preserve
// its capabilities and name, while showing the owner's stored catalog.
pub(super) fn services(data: &Value, extensions: &Value) -> Value {
    let definitions = &data["config"]["mcp"];
    let mut services = metadata(definitions, extensions);
    for (id, def) in definitions.as_object().into_iter().flatten() {
        let Some(service) = services.get_mut(id) else {
            continue;
        };
        let tools = items(&def["catalog"], "tools");
        let held = tools
            .iter()
            .filter(|t| crate::cli::js_truthy(&t["held"]))
            .map(|t| &t["slug"])
            .collect::<Vec<_>>();
        let write = tools
            .iter()
            .filter(|t| !crate::mcp::catalog_readable(t))
            .count();
        let fetched = &def["catalog"]["fetchedAt"];
        let mut summary = json!({"tools":tools.len(),"write":write,"held":held,"fetchedAt":""});
        if let Some(url) = def["url"].as_str() {
            summary["url"] = url.into();
        }
        if fetched.is_string() || fetched.is_number() {
            summary["fetchedAt"] = fetched.clone();
        }
        service["mcp"] = summary;
    }
    json!({"services":services})
}

pub(super) fn profile(
    sessions: &mut sessions::Sessions,
    store: &mut Store,
    svc: &str,
    id: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    let Some(body) = body else {
        if crate::plugins::session(svc).is_some() {
            sessions.edit_profile(store, id, None)?;
        } else {
            crate::profiles::commit_edit(store, svc, id, None)?;
        }
        return Ok((204, Value::Null));
    };
    if let Some(to) = body.get("name") {
        let to = to
            .as_str()
            .ok_or_else(|| invalid("name must be a string"))?;
        if crate::plugins::session(svc).is_some() {
            sessions.edit_profile(store, id, Some(to))?;
        } else {
            crate::profiles::commit_edit(store, svc, id, Some(to))?;
        }
        return Ok((200, json!({"service":svc,"name":to})));
    }
    let description = body
        .get("description")
        .map(|v| {
            v.as_str()
                .ok_or_else(|| invalid("description must be a string"))
        })
        .transpose()?;
    let read_only = if description.is_none() || body.get("readOnly").is_some() {
        Some(crate::keys::flag("readOnly", &body["readOnly"])?)
    } else {
        None
    };
    let description = description.map(crate::profiles::description).transpose()?;
    let p = store.data["config"]["profiles"][svc]
        .as_array_mut()
        .and_then(|v| v.iter_mut().find(|p| vault::name(p) == Some(id)))
        .ok_or_else(|| crate::profiles::missing(svc, id))?;
    crate::profiles::edit_entry(p, read_only, description)?;
    let mut response = json!({"service":svc,"name":id});
    if let Some(d) = description {
        response["description"] = d.into()
    }
    if let Some(flag) = read_only {
        response["readOnly"] = flag.into()
    }
    store.save()?;
    Ok((200, response))
}

// Browser-visible details are an allowlist, independent of validation and of
// the credentials returned to an authenticated machine.
fn link(raw: &str) -> Option<&str> {
    let raw = raw.trim_matches(crate::cli::js_space);
    if raw.encode_utf16().count() > 400 {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(raw)
}
fn details(id: &str, c: &Value, brand: &str) -> Value {
    let description = crate::plugins::lookup(id)
        .and_then(|plugin| plugin.describe)
        .filter(|_| crate::cli::js_truthy(c))
        .map(|describe| describe(c))
        .unwrap_or_default();
    let mut out = json!({});
    let account = description.account.trim_matches(crate::cli::js_space);
    if !account.is_empty() && account.encode_utf16().count() <= 200 {
        out["account"] = account.into()
    }
    if let Some(url) = link(&description.url) {
        out["url"] = url.into()
    } else if let Some(url) = link(brand) {
        out["url"] = url.into();
        out["serviceUrl"] = true.into()
    }
    out
}

pub(super) fn describe(report: &mut Value, data: &Value, extensions: &Value) {
    let cat = crate::catalog::load();
    for (id, rows) in report["services"].as_object_mut().unwrap() {
        let brand = cat["plugins"][id]["brandUrl"]
            .as_str()
            .or_else(|| extensions["external"][id]["spec"]["brand"]["url"].as_str())
            .unwrap_or_default();
        for row in rows.as_array_mut().unwrap() {
            let name = crate::google::text(row, "profile");
            let display = details(id, &data["credentials"][id][name], brand);
            row.as_object_mut()
                .unwrap()
                .extend(display.as_object().unwrap().clone());
        }
    }
}

#[test]
#[ignore = "uses the pinned Bun source in the Docker development image"]
fn compare_bun_profile_details() {
    let result = std::process::Command::new("bun")
        .arg("tests/admin-details.ts")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let fixtures: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    let services = fixtures
        .iter()
        .map(|row| row["service"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        services,
        crate::plugins::REGISTRY
            .iter()
            .map(crate::plugins::Service::id)
            .collect()
    );
    assert!(fixtures.len() >= 163);
    let cat = crate::catalog::load();
    for row in fixtures {
        let id = row["service"].as_str().unwrap();
        assert_eq!(
            crate::plugins::lookup(id)
                .and_then(|plugin| plugin.describe)
                .is_some(),
            row["hasDescription"] == true,
            "description registration for {id}"
        );
        let actual = details(
            id,
            &row["credentials"],
            crate::google::text(&cat["plugins"][id], "brandUrl"),
        );
        assert!(!actual.to_string().contains("PRIVATE"));
        assert_eq!(actual, row["expected"], "{id}");
    }
}
