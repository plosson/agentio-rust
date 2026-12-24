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
            .ok_or_else(|| Error("PROFILE_NOT_FOUND",format!("Profile \"{id}\" not found for {svc}\nSuggestion: Run: agentio {svc} profile add")));
    }
    match entries {
        [p] => Ok(p),
        [] => Err(Error(
            "PROFILE_NOT_FOUND",
            format!("No {svc} profile configured\nSuggestion: Run: agentio {svc} profile add"),
        )),
        _ => Err(invalid(format!(
            "Multiple {svc} profiles exist: {}.\nSuggestion: Use --profile <name> to pick one.",
            entries
                .iter()
                .filter_map(name)
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}
fn missing(svc: &str, id: &str) -> Error {
    Error(
        "PROFILE_NOT_FOUND",
        format!("No {svc} profile \"{id}\"\nSuggestion: Run: agentio {svc} profile list"),
    )
}

pub fn run(store: &mut Store, a: &Args, svc: &str, action: &str, global: bool) -> Result<()> {
    let data = &mut store.data;
    let (config_data, credentials) = (&data["config"], &data["credentials"]);
    if action == "list" {
        return list(
            svc,
            a,
            crate::google::items(&config_data["profiles"], svc),
            |id| Ok(credentials[svc][id].clone()),
        );
    }
    let profiles = &mut data["config"]["profiles"][svc];
    if profiles.is_null() {
        *profiles = json!([]);
    }
    let entries = profiles
        .as_array_mut()
        .ok_or_else(|| config("Malformed profile list"))?;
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
        if let Some(d) = a.get("description").filter(|d| !d.trim().is_empty()) {
            entry["description"] = description(d)?.into();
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
                let d = description(d)?;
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
pub fn available_name(
    derived: &str,
    read_only: bool,
    taken: impl Fn(&str) -> bool,
) -> Result<String> {
    validate(derived)?;
    if !taken(derived) {
        return Ok(derived.into());
    }
    let base = if read_only {
        format!("{derived}-readonly")
    } else {
        derived.to_owned()
    };
    let mut id = base.clone();
    let mut n = 2;
    while taken(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    Ok(id)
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
    let id = if let Some(id) = a.get("profile") {
        validate(id)?;
        if entries.iter().any(|e| name(e) == Some(id)) {
            return Err(invalid("Profile exists"));
        }
        id.to_owned()
    } else {
        available_name(derived, a.has("read-only"), |id| {
            entries.iter().any(|e| name(e) == Some(id))
        })?
    };
    let mut e = json!({"name":id});
    if a.has("read-only") {
        e["readOnly"] = true.into();
    }
    if let Some(desc) = a.get("description").filter(|s| !s.trim().is_empty()) {
        e["description"] = description(desc)?.into();
    }
    entries.push(e);
    store.data_mut()["credentials"][svc][&id] = credentials;
    store.persist(svc, &id, a.has("read-only"))?;
    if !a.has("renewal") {
        eprintln!("Profile \"{id}\" configured!");
    }
    Ok(id)
}

pub fn description(raw: &str) -> Result<&str> {
    let d = raw.trim();
    if d.bytes().any(|b| b.is_ascii_control()) {
        return Err(invalid(
            "A profile description must be a single line\nSuggestion: Remove line breaks and tabs",
        ));
    }
    let n = d.encode_utf16().count();
    if n > 300 {
        return Err(invalid(format!(
            "A profile description is limited to 300 characters (got {n})\nSuggestion: Shorten it"
        )));
    }
    Ok(d)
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

fn display_name(svc: &str) -> String {
    match svc {
        "gcal" => "Google Calendar",
        "gchat" => "Google Chat",
        "gdocs" => "Google Docs",
        "gdrive" => "Google Drive",
        "gscript" => "Google Apps Script",
        "gsheets" => "Google Sheets",
        "gslides" => "Google Slides",
        "gtasks" => "Google Tasks",
        "github" => "GitHub",
        "chatgpt" => "ChatGPT",
        "jira" => "JIRA",
        "memory" => "Graphiti memory",
        "metube" => "MeTube",
        "notes" => "Apple Notes",
        "pagerio" => "Pocket Pager",
        "picsi" => "Picsi.Ai",
        "sql" => "SQL",
        "whatsapp" => "WhatsApp",
        _ => {
            let mut chars = svc.chars();
            return chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default();
        }
    }
    .into()
}
fn details(svc: &str, c: &Value) -> String {
    let t = |k| crate::google::text(c, k);
    let suffix = match svc {
        "github" if !t("username").is_empty() => return format!(" ({})", t("username")),
        "gchat" => if c["type"] == "webhook" {
            "webhook"
        } else {
            "oauth"
        }
        .into(),
        "gdrive" if c.is_object() => format!(
            "{} ({})",
            t("email"),
            if c["accessLevel"] == "full" {
                "full"
            } else {
                "read-only"
            }
        ),
        "gcal" | "gmail" | "gdocs" | "gsheets" | "gslides" | "gscript" | "gtasks" | "dropbox" => {
            t("email").into()
        }
        "jira" | "confluence" => t("siteUrl").into(),
        "discourse" | "notes" | "kite" => t("baseUrl").into(),
        "memory" => format!(
            "{}{}",
            t("baseUrl"),
            c["defaultGroup"]
                .as_str()
                .map(|g| format!(" (group {g})"))
                .unwrap_or_default()
        ),
        "recommand" => format!(
            "{}{}",
            t("environment"),
            c["teamName"]
                .as_str()
                .map(|s| format!(" · {s}"))
                .unwrap_or_default()
        ),
        "revolut" => t("environment").into(),
        "sql" => t("displayName").into(),
        "spotify" => c["displayName"].as_str().unwrap_or(t("userId")).into(),
        "falco" if c.is_object() => format!(
            "{} ({})",
            t("userEmail"),
            c["organizationName"]
                .as_str()
                .unwrap_or(t("organizationId"))
        ),
        "slack" if c["type"] == "token" => {
            format!("{} (token)", c["teamName"].as_str().unwrap_or("user token"))
        }
        "slack" => c["channelName"]
            .as_str()
            .map(|s| format!("#{s}"))
            .unwrap_or_else(|| "webhook".into()),
        _ => String::new(),
    };
    if suffix.is_empty() {
        suffix
    } else {
        format!(" - {suffix}")
    }
}
pub fn list(
    svc: &str,
    a: &Args,
    entries: &[Value],
    credentials: impl Fn(&str) -> Result<Value>,
) -> Result<()> {
    if entries.is_empty() {
        println!(
            "No {} profiles configured.\nRun: agentio {svc} profile add",
            display_name(svc)
        );
        return Ok(());
    }
    let mut sorted: Vec<_> = entries.iter().collect();
    sorted.sort_by_key(|e| name(e).unwrap_or_default().to_lowercase());
    let mut failures = vec![];
    for e in sorted {
        let id = name(e).ok_or_else(|| config("Malformed profile"))?;
        let ro = if e["readOnly"] == true {
            " [read-only]"
        } else {
            ""
        };
        let desc = e["description"]
            .as_str()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        let extra = if matches!(
            svc,
            "chatgpt"
                | "claude"
                | "elastic"
                | "higgsfield"
                | "jev"
                | "metube"
                | "pagerio"
                | "picsi"
                | "secrets"
                | "whatsapp"
        ) {
            String::new()
        } else {
            match credentials(id) {
                Ok(c) => details(svc, &c),
                Err(Error(code, msg)) => {
                    failures.push((code, id));
                    format!(" - ERROR {code}: {msg}")
                }
            }
        };
        println!("{id}{ro}{extra}{desc}");
    }
    if a.has("strict") && !failures.is_empty() {
        let names = failures
            .iter()
            .map(|(_, id)| *id)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error(
            failures[0].0,
            format!(
                "{} of {} {svc} profiles failed: {names}\nSuggestion: Run: agentio profile reauth {svc} <name>",
                failures.len(),
                entries.len()
            ),
        ));
    }
    Ok(())
}

/// Sign-in writes into a temporary target, never a new persistent profile.
/// Recheck existence and the previous credentials before replacing them.
struct Renewal(Value);
impl Target for Renewal {
    fn data_mut(&mut self) -> &mut Value {
        &mut self.0
    }
    fn persist(&mut self, _: &str, _: &str, _: bool) -> Result<()> {
        Ok(())
    }
}
pub fn renewal_name(data: &Value, a: &Args) -> Result<String> {
    let svc = a.arg(0)?;
    let mut args = Args::default();
    if let Some(id) = a.pos.get(1) {
        args.flags.insert("profile".into(), vec![id.clone()]);
    }
    let selected = resolve(data, svc, &args).map_err(|e| {
        if e.0 != "PROFILE_NOT_FOUND" {
            return e;
        }
        let message = if let Some(id) = a.pos.get(1) {
            format!("Profile \"{id}\" not found for {svc}")
        } else {
            format!("No profiles configured for {svc}")
        };
        Error(
            "PROFILE_NOT_FOUND",
            format!("{message}\nSuggestion: Add one with: agentio profile add {svc}"),
        )
    })?;
    name(selected)
        .map(str::to_owned)
        .ok_or_else(|| config("Malformed profile"))
}
pub enum RenewalHook {
    Native(crate::plugins::Reauthenticate),
    External,
    Mcp,
}
impl RenewalHook {
    pub fn select(
        cat: &Value,
        data: &Value,
        a: &Args,
        mcp_ids: &[&str],
    ) -> Result<Option<(Self, String)>> {
        let svc = a.arg(0)?;
        let mut known: Vec<&str> = cat["plugins"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, p)| p["admin"]["addable"] == true || p["admin"]["session"] == true)
            .map(|(id, _)| id.as_str())
            .collect();
        known.extend(
            cat["external"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, p)| p["spec"]["profile"].is_object())
                .map(|(id, _)| id.as_str()),
        );
        known.extend_from_slice(mcp_ids);
        if !known.contains(&svc) && a.path != ["reauth"] {
            return Err(invalid(format!(
                "Unknown service: \"{svc}\"\nSuggestion: Known services: {}",
                known.join(", ")
            )));
        }
        let id = renewal_name(data, a)?;
        let hook = if mcp_ids.contains(&svc) {
            Self::Mcp
        } else if cat["external"][svc]["spec"]["profile"]["reauth"] == true {
            Self::External
        } else if let Some(h) = crate::plugins::lookup(svc).and_then(|p| p.reauthenticate) {
            Self::Native(h)
        } else {
            eprintln!(
                "\nSkipping {svc} / {id}: no automatic reauthentication is registered. Run 'agentio {svc} profile add --profile {id}' to update."
            );
            return Ok(None);
        };
        Ok(Some((hook, id)))
    }
    pub fn run(
        self,
        cat: &Value,
        a: &Args,
        id: &str,
        existing: &Value,
        mcp: &Value,
    ) -> Result<Value> {
        let svc = a.arg(0)?;
        match self {
            Self::Native(hook) => hook(a, id, existing),
            Self::External => crate::external::reauth(cat, svc, id, existing, a.has("no-browser")),
            Self::Mcp => crate::mcp::renew(svc, id, mcp, existing, a),
        }
    }
}

/// Capture setup in memory. Only the caller may replace the original profile.
pub fn renew_via_setup(a: &Args, id: &str, options: &[(&str, &str)]) -> Result<Value> {
    let svc = a.arg(0)?;
    let mut args = Args {
        path: vec![svc.into(), "profile".into(), "add".into()],
        ..Args::default()
    };
    let mut flag = |k: &str, v: &str| {
        args.flags.insert(k.into(), vec![v.into()]);
    };
    flag("renewal", "true");
    flag("profile", id);
    if a.has("no-browser") {
        flag("no-browser", "true")
    }
    for &(k, v) in options {
        flag(k, v);
    }
    let mut target = Renewal(json!({}));
    crate::plugins::configure(&mut target, &args, svc)?;
    let replacement = target.0["credentials"][svc][id].take();
    if !replacement.is_object() {
        return Err(config("Sign-in returned no credentials"));
    }
    Ok(replacement)
}

pub fn merge_renewal(existing: &Value, mut replacement: Value) -> Value {
    if let (Some(new), Some(old)) = (replacement.as_object_mut(), existing.as_object()) {
        for (k, v) in old {
            new.entry(k).or_insert_with(|| v.clone());
        }
    }
    replacement
}
pub fn renew_local(store: Store, a: &Args, cat: &Value) -> Result<()> {
    let svc = a.arg(0)?;
    let ids: Vec<_> = store.data["config"]["mcp"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.is_object())
        .map(|(k, _)| k.as_str())
        .collect();
    let Some((hook, id)) = RenewalHook::select(cat, &store.data, a, &ids)? else {
        return Ok(());
    };
    let home = store.home.clone();
    let path = store.path.clone();
    let existing = store.data["credentials"][svc][&id].clone();
    let mcp = store.data["config"]["mcp"][svc].clone();
    drop(store);
    let replacement = hook.run(cat, a, &id, &existing, &mcp)?;
    let mut store = Store::open(home, a)?;
    if !crate::google::items(&store.data["config"]["profiles"], svc)
        .iter()
        .any(|e| name(e) == Some(&id))
    {
        return Err(Error(
            "PROFILE_NOT_FOUND",
            format!("Profile \"{id}\" not found for {svc}"),
        ));
    }
    if path != store.path
        || store.data["config"]["mcp"][svc] != mcp
        || existing != store.data["credentials"][svc][&id]
    {
        return Err(config("Profile changed during sign-in"));
    }
    store.data["credentials"][svc][&id] = replacement;
    store.save()?;

    Ok(())
}
