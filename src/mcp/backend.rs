use super::*;
use crate::{profiles::Target, remote::Hub};
use std::path::Path;

fn cache_path(home: &Path, hub: &Hub, id: &str) -> std::path::PathBuf {
    let scope = format!("{:x}", Sha256::digest(hub.url.as_bytes()));
    home.join("cache")
        .join("mcp")
        .join(&scope[..24])
        .join(format!("{id}.json"))
}
fn cache_definition(home: &Path, hub: &Hub, id: &str, hash: &Value, definition: &Value) {
    if !command_name(id) {
        return;
    }
    let entry = json!({"kind":"mcp","hash":hash,"definition":definition});
    let _ = crate::store::private(
        &cache_path(home, hub, id),
        entry.to_string().as_bytes(),
        false,
    );
}

/// A cached definition is scoped to the origin and only usable after the
/// current token's listing has advertised its id and matching content hash.
pub(crate) fn remote_definition(hub: &Hub, home: &Path, id: &str, hash: &Value) -> Result<Value> {
    if !command_name(id) || !hash.is_string() {
        return Err(config("Invalid service summary"));
    }
    if let Ok(bytes) = std::fs::read(cache_path(home, hub, id))
        && let Ok(entry) = serde_json::from_slice::<Value>(&bytes)
        && entry["kind"] == "mcp"
        && entry["hash"] == *hash
        && format!(
            "{:x}",
            Sha256::digest(entry["definition"].to_string().as_bytes())
        ) == *hash
        && let Ok(def) = parse_definition(id, &entry["definition"])
    {
        return Ok(def);
    }
    let result = hub.request("GET", &format!("/v1/services/{id}"), Value::Null)?;
    if result["kind"] != "mcp" || result["hash"] != *hash {
        return Err(config("Service changed while loading, try again"));
    }
    let def = parse_definition(id, &result["definition"])?;
    cache_definition(home, hub, id, hash, &result["definition"]);
    Ok(def)
}

pub(crate) fn save_remote_definition(
    hub: &Hub,
    home: &Path,
    cmd: &str,
    hash: &Value,
    entry: &Value,
) -> Result<Value> {
    let sanitized = parse_definition(cmd, entry)?;
    let answer = hub.request(
        "PUT",
        &format!("/v1/services/{cmd}"),
        json!({"kind":"mcp","ifHash":hash,"definition":entry}),
    )?;
    cache_definition(home, hub, cmd, &answer["hash"], &sanitized);
    Ok(answer["hash"].clone())
}

pub enum Backend<'a> {
    Local(&'a mut Store),
    Hub {
        hub: Hub,
        home: &'a Path,
        data: Value,
        hashes: Value,
    },
}

impl<'a> Backend<'a> {
    pub fn remote(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value) -> Result<Self> {
        let listing = hub.listing()?;
        let mut data = json!({"config":{"profiles":{},"mcp":{}},"credentials":{}});
        for p in items(listing, "profiles") {
            let svc = text(p, "service");
            data["config"]["profiles"]
                .as_object_mut()
                .unwrap()
                .entry(svc)
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap()
                .push(p.clone());
        }
        let mut hashes = json!({});
        for summary in items(listing, "services") {
            let id = text(summary, "id");
            if cmd.is_some_and(|c| c != id)
                || summary["kind"] != "mcp"
                || !available(id, cat)
                || items(&data["config"]["profiles"], id).is_empty()
            {
                continue;
            }
            data["config"]["mcp"][id] = remote_definition(&hub, home, id, &summary["hash"])?;
            hashes[id] = summary["hash"].clone();
        }
        Ok(Self::Hub {
            hub,
            home,
            data,
            hashes,
        })
    }
    pub fn data(&self) -> &Value {
        match self {
            Self::Local(store) => &store.data,
            Self::Hub { data, .. } => data,
        }
    }
    pub fn outside_lock<T>(&mut self, cmd: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let Self::Local(st) = self else { return work() };
        let definition = st.data["config"]["mcp"][cmd].clone();
        let result = st.outside_lock(work)?;
        if st.data["config"]["mcp"][cmd] != definition {
            return Err(config("Service definition changed, try again"));
        }
        Ok(result)
    }
    pub fn writable(&self) -> Result<()> {
        match self {
            Self::Hub { hub, .. } => hub.require_management(),
            Self::Local(_) => Ok(()),
        }
    }
    pub fn define(&mut self, cmd: &str, entry: Value) -> Result<()> {
        self.writable()?;
        if let Self::Hub {
            hub, home, hashes, ..
        } = self
        {
            hashes[cmd] = save_remote_definition(hub, home, cmd, &hashes[cmd], &entry)?;
        }
        self.data_mut()["config"]["mcp"][cmd] = entry;
        Ok(())
    }
    pub fn remove(&mut self, cmd: &str) -> Result<()> {
        self.writable()?;
        if !command_name(cmd) {
            return Err(invalid("Invalid MCP name"));
        }
        match self {
            Self::Hub { hub, .. } => {
                hub.request("DELETE", &format!("/v1/services/{cmd}"), Value::Null)?;
            }
            Self::Local(store) => {
                store.data["config"]["mcp"]
                    .as_object_mut()
                    .and_then(|d| d.remove(cmd))
                    .ok_or_else(|| Error("NOT_FOUND", "Unknown MCP command".into()))?;
                store.save()?;
            }
        }
        Ok(())
    }
    pub fn creds(&mut self, cmd: &str, profile: &str, a: &Args) -> Result<(Value, bool)> {
        match self {
            Self::Local(store) => {
                crate::usage::local(store, cmd, profile, a);
                crate::lifecycle::update(
                    store,
                    cmd,
                    profile,
                    &Value::Null,
                    crate::lifecycle::Refresh::Local,
                )?;
                Ok((
                    store.data["credentials"][cmd][profile].clone(),
                    crate::lifecycle::read_only(&store.data, cmd, profile)?,
                ))
            }
            Self::Hub { hub, hashes, .. } => {
                let result = hub.strict_credentials(cmd, profile, a)?;
                // Listing the cached tool catalog never sends credentials to a server.
                // Recheck the definition before connecting to its endpoint.
                if a.path.get(1).is_none_or(|op| op != "tools") {
                    let check = hub.request("GET", &format!("/v1/services/{cmd}"), Value::Null)?;
                    if check["hash"] != hashes[cmd] {
                        return Err(config("Service definition changed, try again"));
                    }
                }
                Ok((result["credentials"].clone(), result["readOnly"] != false))
            }
        }
    }
}
impl Target for Backend<'_> {
    fn data_mut(&mut self) -> &mut Value {
        match self {
            Self::Local(s) => &mut s.data,
            Self::Hub { data, .. } => data,
        }
    }
    fn persist(&mut self, service: &str, name: &str, ro: bool) -> Result<()> {
        match self {
            Self::Local(s) => s.save(),
            Self::Hub { hub, data, .. } => {
                let mut body = json!({"credentials":data["credentials"][service][name]});
                if ro {
                    body["readOnly"] = true.into();
                }
                hub.request(
                    "PUT",
                    &format!("/v1/profiles/{service}/{}", crate::google::enc(name)),
                    body,
                )?;
                eprintln!("Stored on the vault hub at {}", hub.url);
                Ok(())
            }
        }
    }
}
