use super::*;
use crate::{profiles::Target, remote::Hub};
use std::path::Path;

pub enum Backend<'a> {
    Local(&'a mut Store),
    Hub {
        hub: Hub,
        home: &'a Path,
        data: Value,
        manage: bool,
        hashes: Value,
    },
}

impl<'a> Backend<'a> {
    pub fn remote(hub: Hub, home: &'a Path, cmd: Option<&str>, cat: &Value) -> Result<Self> {
        let listing = hub.request("GET", "/v1/profiles", Value::Null)?;
        let mut data = json!({"config":{"profiles":{},"mcp":{}},"credentials":{}});
        for p in items(&listing, "profiles") {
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
        for s in items(&listing, "services") {
            let id = text(s, "id");
            if cmd.is_some_and(|c| c != id)
                || s["kind"] != "mcp"
                || !command_name(id)
                || cat["help"].get(id).is_some()
            {
                continue;
            }
            if items(&data["config"]["profiles"], id).is_empty() {
                continue;
            }
            let result = hub.request("GET", &format!("/v1/services/{id}"), Value::Null)?;
            if result["kind"] != "mcp" || !result["hash"].is_string() || result["hash"] != s["hash"]
            {
                return Err(config("Service changed while loading, try again"));
            }
            let definition = parse_definition(id, &result["definition"])?;
            hashes[id] = result["hash"].clone();
            data["config"]["mcp"][id] = definition;
        }
        Ok(Self::Hub {
            hub,
            home,
            data,
            hashes,
            manage: listing["canManageProfiles"] == true,
        })
    }
    pub fn data(&self) -> &Value {
        match self {
            Self::Local(store) => &store.data,
            Self::Hub { data, .. } => data,
        }
    }
    pub fn writable(&self) -> Result<()> {
        if matches!(self, Self::Hub { manage: false, .. }) {
            return Err(Error(
                "PERMISSION_DENIED",
                "Managing services is not permitted".into(),
            ));
        }
        Ok(())
    }
    pub fn define(&mut self, cmd: &str, entry: Value) -> Result<()> {
        self.writable()?;
        let entry = parse_definition(cmd, &entry)?;
        if let Self::Hub { hub, hashes, .. } = self {
            let answer = hub.request(
                "PUT",
                &format!("/v1/services/{cmd}"),
                json!({"kind":"mcp","ifHash":hashes[cmd],"definition":entry}),
            )?;
            hashes[cmd] = answer["hash"].clone();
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
                crate::lifecycle::update(
                    store,
                    cmd,
                    profile,
                    &Value::Null,
                    crate::lifecycle::Refresh::Local,
                )?;
                crate::usage::local(store, cmd, profile, a);
                Ok((store.data["credentials"][cmd][profile].clone(), false))
            }
            Self::Hub { hub, hashes, .. } => {
                let result = hub.credentials(cmd, profile, a)?;
                let check = hub.request("GET", &format!("/v1/services/{cmd}"), Value::Null)?;
                if check["hash"] != hashes[cmd] {
                    return Err(config("Service definition changed, try again"));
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
