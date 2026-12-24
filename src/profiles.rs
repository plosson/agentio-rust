use crate::{
    cli::*,
    store::{Store, prune},
    vault::name,
};
use serde_json::{Value, json};

pub fn resolve<'a>(data: &'a Value, svc: &str, a: &Args) -> Result<&'a Value> {
    let entries = data["config"]["profiles"][svc]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if let Some(id) = a.get("profile") {
        return entries
            .iter()
            .find(|p| name(p) == Some(id))
            .ok_or_else(|| missing(svc, id));
    }
    match entries {
        [p] => Ok(p),
        [] => Err(Error(
            "PROFILE_NOT_FOUND",
            format!("No {svc} profiles configured.\nSuggestion: Run: agentio {svc} profile add"),
        )),
        _ => Err(invalid(format!(
            "Multiple {svc} profiles configured. Specify --profile"
        ))),
    }
}
fn missing(svc: &str, id: &str) -> Error {
    Error(
        "PROFILE_NOT_FOUND",
        format!("Profile \"{id}\" not found for {svc}"),
    )
}

pub fn run(store: &mut Store, a: &Args, svc: &str, action: &str, global: bool) -> Result<()> {
    let data = &mut store.data;
    let profiles = &mut data["config"]["profiles"][svc];
    if profiles.is_null() {
        *profiles = json!([]);
    }
    let entries = profiles
        .as_array_mut()
        .ok_or_else(|| config("Malformed profile list"))?;
    if action == "list" {
        entries.sort_by_key(|e| name(e).unwrap_or("").to_lowercase());
        if entries.is_empty() {
            println!(
                "No {} profiles configured.\nRun: agentio {svc} profile add",
                if svc == "secrets" { "Secrets" } else { svc }
            );
        }
        for e in entries {
            let ro = if e["readOnly"] == true {
                " [read-only]"
            } else {
                ""
            };
            let desc = e["description"]
                .as_str()
                .map(|s| format!(" — {s}"))
                .unwrap_or_default();
            println!("{}{ro}{desc}", name(e).unwrap_or_default());
        }
        return Ok(());
    }
    if action == "add" && svc == "secrets" {
        let mut id = a.get("profile").unwrap_or("default").to_owned();
        if a.get("profile").is_none() {
            let base = if a.has("read-only") {
                "default-readonly"
            } else {
                "default"
            };
            let mut n = 2;
            if entries.iter().any(|e| name(e) == Some(&id)) {
                id = base.into();
            }
            while entries.iter().any(|e| name(e) == Some(&id)) {
                id = format!("{base}-{n}");
                n += 1;
            }
        }
        validate(&id)?;
        if entries.iter().any(|e| name(e) == Some(&id)) {
            return Err(invalid("Invalid or existing profile name"));
        }
        let mut entry = json!({"name":id});
        if a.has("read-only") {
            entry["readOnly"] = true.into();
        }
        if let Some(d) = a.get("description") {
            entry["description"] = d.trim().into();
        }
        entries.push(entry);
        data["credentials"][svc][&id] = json!({"values":{}});
        store.save()?;
        eprintln!("Profile \"{id}\" configured!\nAdd secrets with: agentio secrets set <KEY>");
        return Ok(());
    }
    let id = if global {
        a.arg(1)?
    } else {
        a.get("profile")
            .ok_or_else(|| invalid("Missing --profile"))?
    };
    let index = entries
        .iter()
        .position(|p| name(p) == Some(id))
        .ok_or_else(|| missing(svc, id))?;
    let mut lines = vec![];
    match action {
        "update" => {
            let p = &mut entries[index];
            if p.is_string() {
                *p = json!({"name":id});
            }
            if a.has("read-only") || a.has("no-read-only") {
                let ro = a.has("read-only");
                if ro {
                    p["readOnly"] = true.into();
                } else {
                    p.as_object_mut().unwrap().remove("readOnly");
                }
                lines.push(format!(
                    "Profile \"{id}\" {}",
                    if ro {
                        "is now read-only"
                    } else {
                        "read-only restriction removed"
                    }
                ));
            }
            if let Some(d) = a.get("description") {
                let d = d.trim();
                if d.is_empty() {
                    p.as_object_mut().unwrap().remove("description");
                } else {
                    p["description"] = d.into();
                }
                lines.push(format!(
                    "Profile \"{id}\" description {}",
                    if d.is_empty() { "cleared" } else { "set" }
                ));
            }
            if lines.is_empty() {
                return Err(invalid("No update specified"));
            }
        }
        "remove" => {
            mutate_name(data, svc, id, None)?;
            lines.push(format!("Removed profile \"{id}\""));
        }
        "rename" => {
            let to = if global {
                a.arg(2)?
            } else {
                a.get("to").ok_or_else(|| invalid("Missing --to"))?
            };
            mutate_name(data, svc, id, Some(to))?;
            lines.push(format!("Renamed profile \"{id}\" to \"{to}\""));
        }
        _ => return Err(invalid("Unsupported profile operation")),
    }
    store.save()?;
    if action == "rename" {
        crate::usage::rename(
            &store.path,
            svc,
            id,
            if global {
                a.arg(2)?
            } else {
                a.get("to").unwrap()
            },
        )
    }
    println!("{}", lines.join("\n"));
    Ok(())
}

/// A service validates its credential and suggests a name. The host chooses
/// a unique profile and the storage backend controls how it is persisted.
pub trait Target {
    fn data_mut(&mut self) -> &mut Value;
    fn persist(&mut self, service: &str, name: &str, read_only: bool) -> Result<()>;
}
impl Target for Store {
    fn data_mut(&mut self) -> &mut Value {
        &mut self.data
    }
    fn persist(&mut self, _: &str, _: &str, _: bool) -> Result<()> {
        self.save()
    }
}
pub fn add(
    store: &mut dyn Target,
    a: &Args,
    svc: &str,
    derived: &str,
    credentials: Value,
) -> Result<String> {
    let list = &mut store.data_mut()["config"]["profiles"][svc];
    if list.is_null() {
        *list = json!([]);
    }
    let entries = list
        .as_array_mut()
        .ok_or_else(|| config("Invalid profile list"))?;
    let taken = |s: &str| entries.iter().any(|e| name(e) == Some(s));
    let mut id = a.get("profile").unwrap_or(derived).to_owned();
    validate(&id)?;
    if id.trim().is_empty() {
        return Err(invalid("Missing profile name"));
    }
    if taken(&id) {
        if a.has("profile") {
            return Err(invalid("Profile exists"));
        }
        let base = if a.has("read-only") {
            format!("{derived}-readonly")
        } else {
            derived.to_owned()
        };
        id = base.clone();
        let mut n = 2;
        while taken(&id) {
            id = format!("{base}-{n}");
            n += 1;
        }
    }
    let mut e = json!({"name":id});
    if a.has("read-only") {
        e["readOnly"] = true.into();
    }
    if let Some(desc) = a.get("description").filter(|s| !s.trim().is_empty()) {
        e["description"] = desc.trim().into();
    }
    entries.push(e);
    store.data_mut()["credentials"][svc][&id] = credentials;
    store.persist(svc, &id, a.has("read-only"))?;
    eprintln!("Profile \"{id}\" configured!");
    Ok(id)
}

pub fn validate(id: &str) -> Result<()> {
    if id.trim().is_empty()
        || id.contains('/')
        || matches!(
            id,
            "__proto__"
                | "constructor"
                | "toString"
                | "valueOf"
                | "toLocaleString"
                | "hasOwnProperty"
                | "isPrototypeOf"
                | "propertyIsEnumerable"
                | "__defineGetter__"
                | "__defineSetter__"
                | "__lookupGetter__"
                | "__lookupSetter__"
        )
    {
        return Err(invalid(format!("Invalid profile name \"{id}\"")));
    }
    Ok(())
}
/// Both the owner and the authenticated HTTP API use the same in-vault edit.
pub fn mutate_name(data: &mut Value, svc: &str, id: &str, to: Option<&str>) -> Result<()> {
    let entries = data["config"]["profiles"][svc]
        .as_array_mut()
        .ok_or_else(|| missing(svc, id))?;
    let index = entries
        .iter()
        .position(|p| name(p) == Some(id))
        .ok_or_else(|| missing(svc, id))?;
    let Some(to) = to else {
        entries.remove(index);
        if let Some(creds) = data["credentials"][svc].as_object_mut() {
            creds.remove(id);
        }
        prune(data);
        return Ok(());
    };
    validate(to)?;
    if to == id {
        return Ok(());
    }
    if entries.iter().any(|e| name(e) == Some(to)) {
        return Err(invalid("Profile already exists"));
    }
    let p = &mut entries[index];
    if p.is_string() {
        *p = to.into();
    } else {
        p["name"] = to.into();
    }
    if let Some(creds) = data["credentials"][svc].as_object_mut()
        && let Some(c) = creds.remove(id)
    {
        creds.insert(to.into(), c);
    }
    let old = format!("{svc}/{id}");
    for key in data["config"]["apiKeys"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if let Some(refs) = key["allowedProfiles"].as_array_mut() {
            let mut seen = std::collections::HashSet::new();
            for r in refs.iter_mut() {
                if *r == old {
                    *r = format!("{svc}/{to}").into();
                }
            }
            refs.retain(|v| seen.insert(v.clone()));
        }
    }
    Ok(())
}
