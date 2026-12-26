use super::*;
use crate::{plugin_cache, profiles::Target, remote::Hub};
use std::{collections::HashSet, path::Path};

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
    let digest = revision(raw);
    if !raw.is_object() || entry["kind"] != "mcp" || entry["hash"] != digest {
        return None;
    }
    Some(Definition {
        data: raw.clone(),
        hash: entry["hash"].clone(),
    })
}

// Only a service advertised by the current token is eligible for recovery.
// Keep the cached revision separate so discovery cannot authorize a connection
// or a profile setup against a previously configured server.
fn load_definition(hub: &Hub, home: &Path, id: &str, hash: &Value) -> Result<Definition> {
    if !command_name(id) || !hash.is_string() {
        return Err(config("Invalid service summary"));
    }
    let cached = match cached_definition(home, hub, id) {
        Some(entry) if entry.hash == *hash => return Ok(entry),
        other => other,
    };
    let mut result = match hub.request("GET", &format!("/v1/services/{id}"), Value::Null) {
        Err(error) => return cached.ok_or(error),
        response => response?,
    };
    if result["kind"] != "mcp" || result["hash"] != *hash {
        return Err(config("Service changed while loading, try again"));
    }
    let data = result["definition"].take();
    if !data.is_object() {
        return Err(config("Invalid service definition"));
    }
    cache_definition(home, hub, id, hash, &data);
    Ok(Definition {
        data,
        hash: hash.clone(),
    })
}

struct CatalogEntry {
    id: String,
    definition: Definition,
    stale: bool,
}

pub(crate) struct RemoteCatalog(Vec<CatalogEntry>);

impl RemoteCatalog {
    pub(crate) fn fetch(hub: &Hub, home: &Path, cat: &Value) -> Result<Self> {
        // Registration is separate from inventory. Only validated definitions
        // with an available command name may reach dispatch or credential checks.
        let mut catalog = Self::inventory(hub, home)?;
        catalog.0.retain_mut(|entry| {
            let Ok(def) = parse_definition(&entry.id, &entry.definition.data) else {
                return false;
            };
            if !registered(&entry.id, &def, cat) {
                return false;
            }
            entry.definition.data = def;
            true
        });
        Ok(catalog)
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|entry| entry.id.as_str())
    }

    // Management must still list and detect existing servers when another
    // plugin has taken their name or a tool cannot generate a valid command.
    fn inventory(hub: &Hub, home: &Path) -> Result<Self> {
        let (services, profiles) = hub.mcp_listing()?;
        let visible = profiles
            .iter()
            .map(|p| text(p, "service"))
            .collect::<HashSet<_>>();
        let mut seen = HashSet::new();
        let summaries = services
            .iter()
            .filter_map(|summary| {
                let id = text(summary, "id");
                (summary["kind"] == "mcp"
                    && visible.contains(id)
                    && command_name(id)
                    && seen.insert(id))
                .then_some((id, &summary["hash"]))
            })
            .collect::<Vec<_>>();
        let fetch = |(id, hash): (&str, &Value)| -> Result<CatalogEntry> {
            let definition = load_definition(hub, home, id, hash)?;
            Ok(CatalogEntry {
                id: id.to_owned(),
                stale: definition.hash != *hash,
                definition,
            })
        };
        let entries = crate::remote::ordered_reads(&summaries, |&summary| fetch(summary))
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        Ok(Self(entries))
    }

    pub(crate) fn snapshot(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|e| (e.id.clone(), e.definition.data.clone()))
                .collect(),
        )
    }

    pub(crate) fn current(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0
            .iter()
            .filter(|e| !e.stale)
            .map(|e| (e.id.as_str(), &e.definition.data))
    }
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

enum Load {
    Discovery,
    Read,
    Remove,
}

impl<'a> Backend<'a> {
    pub fn remote(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value) -> Result<Self> {
        Self::load(hub, home, cmd, cat, Load::Discovery)
    }
    pub fn management(hub: Hub, home: &'a Path, a: &Args, cat: &Value) -> Result<Self> {
        let action = a.path[1].as_str();
        if action != "list" {
            hub.require_management()?;
        }
        let cmd = a.pos.first().map(String::as_str);
        let mode = match action {
            "remove" => Load::Remove,
            "add" => {
                validate_command(a.arg(0)?)?;
                Load::Read
            }
            _ => Load::Read,
        };
        Self::load(hub, home, cmd, cat, mode)
    }
    fn load(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value, mode: Load) -> Result<Self> {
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
        // Add and list retry discovery. Removal is decided by the hub
        // under its write lock, even if initial discovery was unavailable.
        let catalog = match mode {
            Load::Read => &RemoteCatalog::inventory(&hub, home)?,
            Load::Discovery => hub.discover(home, cat)?,
            Load::Remove => &RemoteCatalog(Vec::new()),
        };
        for entry in &catalog.0 {
            let id = entry.id.as_str();
            if cmd.is_some_and(|c| c != id) {
                continue;
            }
            stale |= entry.stale;
            data["config"]["mcp"][id] = entry.definition.data.clone();
            hashes[id] = entry.definition.hash.clone();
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
    pub fn current_definition(&mut self, cmd: &str, url: &str) -> Result<Value> {
        let Self::Hub { hub, hashes, .. } = self else {
            return Ok(self.data()["config"]["mcp"][cmd].clone());
        };
        let row = match hub.request("GET", &format!("/v1/services/{cmd}"), Value::Null) {
            Err(Error("NOT_FOUND", _)) if hashes[cmd].is_null() => return Ok(Value::Null),
            other => other?,
        };
        if row["kind"] != "mcp" || !row["hash"].is_string() || row["definition"]["url"] != url {
            return Err(config("Service definition changed, try again"));
        }
        let current = parse_definition(cmd, &row["definition"])?;
        hashes[cmd] = row["hash"].clone();
        Ok(current)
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
                // Check the destination before sending any authentication
                // material. A public refresh reads its revision after discovery.
                let grant = &result["credentials"];
                let public_refresh = a.path.get(1).is_some_and(|op| op == "refresh")
                    && grant["auth"] == "none"
                    && grant["headers"].as_object().is_none_or(|h| h.is_empty());
                if !listing_tools && !public_refresh {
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
                hub.save_profile(service, name, &data["credentials"][service][name], ro)
            }
        }
    }
}
