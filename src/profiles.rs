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
pub fn gone(svc: &str, id: &str) -> Error {
    Error(
        "PROFILE_NOT_FOUND",
        format!(
            "Profile \"{id}\" no longer exists for {svc}\nSuggestion: Add it again with: agentio {svc} profile add"
        ),
    )
}

pub fn missing(svc: &str, id: &str) -> Error {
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
    let id = if global {
        a.arg(1)?
    } else {
        a.get("profile")
            .ok_or_else(|| invalid("Missing --profile"))?
    };
    if action == "update" && !a.has("read-only") && !a.has("no-read-only") && !a.has("description")
    {
        return Err(invalid(
            "No update specified\nSuggestion: Use --read-only, --no-read-only or --description",
        ));
    }
    if action == "rename" {
        validate(if global {
            a.arg(2)?
        } else {
            a.get("to").ok_or_else(|| invalid("Missing --to"))?
        })?;
    }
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

/// Service setup returns the same three fields as the public plugin SDK.
/// It has no access to the vault or the hub's persistence API.
pub struct SetupResult {
    suggested_name: String,
    pub credentials: Value,
    info: Option<String>,
}
impl SetupResult {
    pub fn new(name: &str, credentials: Value, info: Option<&str>) -> Self {
        Self {
            suggested_name: name.into(),
            credentials,
            info: info.map(str::to_owned),
        }
    }
    pub fn save(self, target: &mut dyn Target, svc: &str, a: &Args) -> Result<()> {
        add(
            target,
            a,
            svc,
            &self.suggested_name,
            self.credentials,
            self.info.as_deref(),
        )?;
        Ok(())
    }
}

pub fn setup(cat: &Value, svc: &str, a: &Args) -> Result<SetupResult> {
    if cat["external"][svc].is_object() {
        crate::external::setup(cat, svc, a)
    } else {
        crate::plugins::configure(a, svc)
    }
}

pub fn setup_local(cat: &Value, svc: &str, store: Store, a: &Args) -> Result<()> {
    // Implicit names are allocated from the latest list. For an explicit
    // replacement, refuse to overwrite a profile rotated or removed during
    // sign-in. Metadata-only edits survive the subsequent merge.
    let snapshot = |data: &Value, id: &str| {
        let exists = crate::google::items(&data["config"]["profiles"], svc)
            .iter()
            .any(|entry| name(entry) == Some(id));
        (exists, data["credentials"][svc][id].clone())
    };
    let explicit = a.get("profile").filter(|id| !id.is_empty());
    let previous = explicit.map(|id| snapshot(&store.data, id));
    let (mut current, result) = store.with_input(a, || setup(cat, svc, a))?;
    if explicit.map(|id| snapshot(&current.data, id)) != previous {
        return Err(config("Profile changed during sign-in"));
    }
    result.save(&mut current, svc, a)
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
    info: Option<&str>,
) -> Result<String> {
    let list = &mut store.data_mut()["config"]["profiles"][svc];
    if list.is_null() {
        *list = json!([]);
    }
    let entries = list
        .as_array_mut()
        .ok_or_else(|| config("Invalid profile list"))?;
    let id = if let Some(id) = a.get("profile").filter(|id| !id.is_empty()) {
        validate(id)?;
        id.to_owned()
    } else {
        available_name(derived, a.has("read-only"), |id| {
            entries.iter().any(|e| name(e) == Some(id))
        })?
    };
    // Explicit names replace credentials. Omitted metadata stays with the
    // profile, including restrictions set by the owner on another machine.
    let index = entries
        .iter()
        .position(|e| name(e) == Some(&id))
        .unwrap_or_else(|| {
            entries.push(json!({"name":id}));
            entries.len() - 1
        });
    let entry = &mut entries[index];
    if entry.is_string() {
        *entry = json!({"name":id});
    }
    let fields = entry
        .as_object_mut()
        .ok_or_else(|| config("Malformed profile"))?;
    if a.has("read-only") {
        fields.insert("readOnly".into(), true.into());
    }
    if let Some(d) = a.get("description") {
        let d = description(d)?;
        if d.is_empty() {
            fields.remove("description");
        } else {
            fields.insert("description".into(), d.into());
        }
    }
    store.data_mut()["credentials"][svc][&id] = credentials;
    store.persist(svc, &id, a.has("read-only"))?;
    if !a.has("renewal") {
        let log = |line: &str| {
            if a.has("json") {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
        };
        log(&format!("Profile \"{id}\" configured!"));
        if let Some(info) = info.filter(|s| !s.is_empty()) {
            log(info);
        }
        if a.has("read-only") {
            log("Access: read-only");
        }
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
        return Err(invalid(format!(
            "Invalid profile name \"{id}\"\nSuggestion: A name cannot be empty, contain \"/\", or be a reserved word such as \"constructor\""
        )));
    }
    Ok(())
}
/// Both the owner and the authenticated HTTP API use the same in-vault edit.
pub fn mutate_name(data: &mut Value, svc: &str, id: &str, to: Option<&str>) -> Result<()> {
    if let Some(to) = to {
        validate(to)?;
    }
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
    if to == id {
        return Ok(());
    }
    if entries.iter().any(|e| name(e) == Some(to)) {
        return Err(invalid(format!(
            "Profile {svc}/{to} already exists\nSuggestion: Choose another name"
        )));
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
/// Global profile commands share the registered service list. Orphaned
/// profiles remain listable and removable after a plugin is uninstalled.
pub fn check_service(cat: &Value, data: &Value, a: &Args, mcp_ids: &[&str]) -> Result<()> {
    if a.path.first().map(String::as_str) != Some("profile") {
        return Ok(());
    }
    let Some(svc) = a.pos.first().map(String::as_str) else {
        return Ok(());
    };
    if matches!(a.path[1].as_str(), "list" | "remove")
        && !crate::google::items(&data["config"]["profiles"], svc).is_empty()
    {
        return Ok(());
    }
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
    if !known.contains(&svc) {
        return Err(invalid(format!(
            "Unknown service: \"{svc}\"\nSuggestion: Known services: {}",
            known.join(", ")
        )));
    }
    if a.path[1] == "add" && cat["plugins"][svc]["admin"]["session"] == true {
        return Err(invalid(format!(
            "{svc} profiles are added by pairing\nSuggestion: Run: agentio {svc} profile add"
        )));
    }
    Ok(())
}
pub fn local_mcp<'a>(data: &'a Value, cat: &Value) -> Vec<&'a str> {
    if crate::plugins::safe_mode() {
        return vec![];
    }
    data["config"]["mcp"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, v)| crate::mcp::registered(k, v, cat))
        .map(|(k, _)| k.as_str())
        .collect()
}
pub struct RenewedProfile {
    pub credentials: Value,
    pub definition: Option<Value>,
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
    ) -> Result<RenewedProfile> {
        let svc = a.arg(0)?;
        let credentials = match self {
            Self::Native(hook) => hook(a, id, existing)?,
            Self::External => crate::external::reauth(cat, svc, id, existing, a.has("no-browser"))?,
            Self::Mcp => return crate::mcp::renew(svc, id, mcp, existing, a),
        };
        Ok(RenewedProfile {
            credentials,
            definition: None,
        })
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
    let replacement = crate::plugins::configure(&args, svc)?.credentials;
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
    let ids = local_mcp(&store.data, cat);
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
        return Err(gone(svc, &id));
    }
    if path != store.path
        || store.data["config"]["mcp"][svc] != mcp
        || existing != store.data["credentials"][svc][&id]
    {
        return Err(config("Profile changed during sign-in"));
    }
    // Publish the catalog and its credentials together, only after the
    // profile and definition still match the pre-sign-in snapshot.
    if let Some(definition) = replacement.definition {
        store.data["config"]["mcp"][svc] = definition;
    }
    store.data["credentials"][svc][&id] = replacement.credentials;
    store.save()?;

    Ok(())
}
