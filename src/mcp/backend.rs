use super::*;
use crate::{profiles::Target, remote::Hub};
use std::path::Path;

use crate::plugin_cache;

fn cache_definition(home: &Path, hub: &Hub, id: &str, hash: &Value, definition: &Value) {
    if let Ok(path) = plugin_cache::path(home, "mcp", &hub.url, id) {
        let entry = json!({"kind":"mcp","hash":hash,"definition":definition});
        let _ = plugin_cache::write(&path, &entry);
    }
}

struct Definition {
    data: Value,
    hash: Value,
}

fn cached_definition(home: &Path, hub: &Hub, id: &str) -> Option<Definition> {
    let path = plugin_cache::path(home, "mcp", &hub.url, id).ok()?;
    let entry = plugin_cache::read(&path)?;
    let raw = &entry["definition"];
    let digest = format!("{:x}", Sha256::digest(raw.to_string().as_bytes()));
    if entry["kind"] != "mcp" || entry["hash"] != digest {
        return None;
    }
    Some(Definition {
        data: parse_definition(id, raw).ok()?,
        hash: entry["hash"].clone(),
    })
}

// Only a service advertised by the current token is eligible for recovery.
// Keep the cached revision separate so discovery cannot authorize a connection
// or a profile setup against a previously configured server.
fn load_definition(
    hub: &Hub,
    home: &Path,
    id: &str,
    hash: &Value,
    discovery: bool,
) -> Result<Definition> {
    if !command_name(id) || !hash.is_string() {
        return Err(config("Invalid service summary"));
    }
    let cached = match cached_definition(home, hub, id) {
        Some(entry) if entry.hash == *hash => return Ok(entry),
        other => other,
    };
    let result = match hub.request("GET", &format!("/v1/services/{id}"), Value::Null) {
        Err(error) if discovery => return cached.ok_or(error),
        response => response?,
    };
    if result["kind"] != "mcp" || result["hash"] != *hash {
        return Err(config("Service changed while loading, try again"));
    }
    let data = parse_definition(id, &result["definition"])?;
    cache_definition(home, hub, id, hash, &result["definition"]);
    Ok(Definition {
        data,
        hash: hash.clone(),
    })
}

pub(crate) fn remote_definition(hub: &Hub, home: &Path, id: &str, hash: &Value) -> Result<Value> {
    Ok(load_definition(hub, home, id, hash, false)?.data)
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
        stale: bool,
    },
}

impl<'a> Backend<'a> {
    pub fn remote(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value) -> Result<Self> {
        Self::load(hub, home, cmd, cat, false)
    }
    pub fn remote_list(hub: Hub, home: &'a Path, cat: &Value) -> Result<Self> {
        Self::load(hub, home, None, cat, true)
    }
    fn load(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value, list: bool) -> Result<Self> {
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
        let mut stale = false;
        for summary in items(listing, "services") {
            let id = text(summary, "id");
            if cmd.is_some_and(|c| c != id)
                || summary["kind"] != "mcp"
                || !available(id, cat)
                || items(&data["config"]["profiles"], id).is_empty()
            {
                continue;
            }
            let hash = &summary["hash"];
            // The list action reads the catalog again after plugin discovery.
            // This retries failed downloads and normally hits the disk cache.
            if list {
                let _ = load_definition(&hub, home, id, hash, true);
            }
            let entry = load_definition(&hub, home, id, hash, true)?;
            stale |= entry.hash != *hash;
            data["config"]["mcp"][id] = entry.data;
            hashes[id] = entry.hash;
        }
        Ok(Self::Hub {
            hub,
            home,
            data,
            hashes,
            stale,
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
            Self::Hub { hub, stale, .. } => {
                hub.require_management()?;
                if *stale {
                    return Err(config("Service definition changed, try again"));
                }
                Ok(())
            }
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
            Self::Hub {
                hub, hashes, stale, ..
            } => {
                let listing_tools = a.path.get(1).is_some_and(|op| op == "tools");
                if *stale && !listing_tools {
                    return Err(config("Service definition changed, try again"));
                }
                let result = hub.strict_credentials(cmd, profile, a)?;
                // Listing the cached tool catalog never sends credentials to a server.
                // Recheck the definition before connecting to its endpoint.
                if !listing_tools {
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
