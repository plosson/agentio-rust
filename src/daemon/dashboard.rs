use super::*;
use crate::{google::items, store::Store};

pub(super) fn services(data: &Value, extensions: &Value) -> Value {
    let cat = crate::catalog::load();
    let mut out = json!({});
    for service in crate::plugins::REGISTRY {
        let id = service.id();
        out[id] = cat["plugins"][id]["admin"].clone();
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
        if !crate::mcp::registered(id, def, extensions) || out.get(id).is_some() {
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
        out[id] = json!({"displayName":def["displayName"],"addable":true,"session":false,"reauth":true,"mcp":{"url":def["url"],"tools":tools.len(),"write":write,"held":held,"fetchedAt":crate::google::text(&def["catalog"],"fetchedAt")}});
    }
    json!({"services":out})
}
pub(super) fn profile(
    sessions: &mut sessions::Sessions,
    store: &mut Store,
    svc: &str,
    id: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    let Some(body) = body else {
        // An owner can clean up credentials left behind by a removed profile.
        // No session removal or scope changes apply when the entry is absent.
        if !items(&store.data["config"]["profiles"], svc)
            .iter()
            .any(|entry| vault::name(entry) == Some(id))
        {
            if store.data["credentials"]
                .get_mut(svc)
                .and_then(Value::as_object_mut)
                .and_then(|entries| entries.remove(id))
                .is_some()
            {
                store.save()?;
            }
            return Err(crate::profiles::missing(svc, id));
        }
        if crate::plugins::session(svc).is_some() {
            sessions.edit_profile(store, id, None)?;
        } else {
            crate::profiles::mutate_name(&mut store.data, svc, id, None)?;
            store.save()?;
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
            crate::profiles::mutate_name(&mut store.data, svc, id, Some(to))?;
            store.save()?;
            crate::usage::rename(&store.path, svc, id, to);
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
    if p.is_string() {
        *p = json!({"name":id})
    }
    let mut response = json!({"service":svc,"name":id});
    if let Some(d) = description {
        if d.is_empty() {
            p.as_object_mut().unwrap().remove("description");
        } else {
            p["description"] = d.into()
        }
        response["description"] = d.into()
    }
    if let Some(flag) = read_only {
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

// Browser-visible details are an allowlist, independent of validation and of
// the credentials returned to an authenticated machine.
fn link(raw: &str) -> Option<&str> {
    let raw = raw.trim();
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
    use crate::google::text;
    let field = |key| text(c, key);
    let joined = |a: &str, b: &str, sep: &str| {
        [a, b]
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(sep)
    };
    let mut own = String::new();
    let account = if c.is_object() {
        match id {
            "gmail" | "gdrive" | "gdocs" | "gsheets" | "gslides" | "gscript" | "gtasks"
            | "gcal" | "gchat" => field("email").into(),
            "chatgpt" => joined(
                if c["kind"] == "apiKey" {
                    "API key"
                } else {
                    field("email")
                },
                field("model"),
                " · ",
            ),
            "claude" => joined(
                match field("kind") {
                    "account" => c["email"].as_str().unwrap_or("Claude account"),
                    "oauth" => "subscription",
                    _ => "API key",
                },
                field("model"),
                " · ",
            ),
            "jira" | "confluence" => {
                own = field("siteUrl").into();
                String::new()
            }
            "discourse" | "kite" | "notes" | "memory" => {
                own = field("baseUrl").into();
                match id {
                    "discourse" => field("username").into(),
                    "kite" => field("email").into(),
                    _ => String::new(),
                }
            }
            "metube" => {
                own = field("url").into();
                field("username").into()
            }
            "github" => {
                let name = field("username");
                if !name.is_empty() {
                    own = format!("https://github.com/{}", crate::google::enc(name))
                }
                name.into()
            }
            "dropbox" => c["email"].as_str().unwrap_or(field("name")).into(),
            "picsi" => if field("email").is_empty() {
                field("name")
            } else {
                field("email")
            }
            .into(),
            "spotify" => c["displayName"].as_str().unwrap_or(field("userId")).into(),
            "sql" => field("displayName").into(),
            "jev" => field("model").into(),
            "recommand" => joined(field("environment"), field("teamName"), " · "),
            "falco" => joined(field("userEmail"), field("organizationName"), " · "),
            "slack" if c["type"] == "token" => joined(field("userName"), field("teamName"), " @ "),
            "slack" => field("channelName").into(),
            "elastic" => {
                own = c["elasticsearch"]["url"]
                    .as_str()
                    .unwrap_or(text(&c["kibana"], "url"))
                    .into();
                c.as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| matches!(k.as_str(), "elasticsearch" | "kibana" | "cloud"))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
            "secrets" => crate::secrets::count(c),
            "higgsfield" => {
                if let Some((id, _)) = field("key").split_once(':') {
                    format!(
                        "key {}{}",
                        id.chars().take(8).collect::<String>(),
                        if id.chars().count() > 8 { "…" } else { "" }
                    )
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        }
    } else {
        String::new()
    };
    let mut out = json!({});
    let account = account.trim();
    if !account.is_empty() && account.encode_utf16().count() <= 200 {
        out["account"] = account.into()
    }
    if let Some(url) = link(&own) {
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
    assert!(fixtures.len() >= 68);
    let cat = crate::catalog::load();
    for row in fixtures {
        let id = row["service"].as_str().unwrap();
        let actual = details(
            id,
            &row["credentials"],
            crate::google::text(&cat["plugins"][id], "brandUrl"),
        );
        assert!(!actual.to_string().contains("PRIVATE"));
        assert_eq!(actual, row["expected"], "{id}");
    }
}
