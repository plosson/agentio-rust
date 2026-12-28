use crate::{cli::*, store::Store, vault::name};
use serde_json::{Value, json};

// A display marker follows the stored value's truthiness. Local write
// authorization uses the separate strict boolean check in the plugin host.
pub(crate) fn read_only_marker(entry: &Value) -> &'static str {
    if js_truthy(&entry["readOnly"]) {
        " [read-only]"
    } else {
        ""
    }
}

pub(crate) fn description_suffix(entry: &Value) -> Result<String> {
    let desc = &entry["description"];
    if js_truthy(desc) {
        check_interpolation(desc)?;
        Ok(format!(" — {}", js_label(desc)))
    } else {
        Ok(String::new())
    }
}

// Reads search normalized entries. Writes search the stored list itself,
// where only an absent or null list means the service has no profiles.
// Both searches stop at the first match, even in a damaged legacy vault.
fn lookup_index(entries: &[Value], id: &str, field: &str) -> Result<Option<usize>> {
    for (index, entry) in entries.iter().enumerate() {
        if entry.is_null() {
            return Err(js_missing_object(Some(entry), field));
        }
        if name(entry) == Some(id) {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

pub(crate) fn stored_index(list: &Value, id: &str) -> Result<Option<usize>> {
    if list.is_null() {
        return Ok(None);
    }
    let Some(entries) = list.as_array() else {
        return Err(Error("UNKNOWN_ERROR", concat!(
            "config.profiles[service]?.findIndex is not a function. ",
            "(In 'config.profiles[service]?.findIndex((p) => getProfileName(p) === profileName)', ",
            "'config.profiles[service]?.findIndex' is undefined)"
        ).into()));
    };
    lookup_index(entries, id, "entry.name")
}

pub(crate) fn stored_entry_mut<'a>(
    data: &'a mut Value,
    svc: &str,
    id: &str,
) -> Result<&'a mut Value> {
    let list = &mut data["config"]["profiles"][svc];
    let index = stored_index(list, id)?.ok_or_else(|| missing(svc, id))?;
    Ok(&mut list[index])
}

pub(crate) fn named<'a>(data: &'a Value, svc: &str, id: &str) -> Result<Option<&'a Value>> {
    let entries = crate::vault::configured_list(&data["config"]["profiles"][svc])?;
    Ok(lookup_index(entries, id, "p.name")?.map(|index| &entries[index]))
}

pub fn resolve<'a>(data: &'a Value, svc: &str, a: &Args) -> Result<&'a Value> {
    if let Some(id) = a.get("profile").filter(|id| !id.is_empty()) {
        return named(data,svc,id)?.ok_or_else(|| Error("PROFILE_NOT_FOUND",format!("Profile \"{id}\" not found for {svc}\nSuggestion: Run: agentio {svc} profile add")));
    }
    let entries = crate::vault::configured_list(&data["config"]["profiles"][svc])?;
    check_names(entries, true)?;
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
                .map(|entry| crate::vault::name_value(entry)
                    .filter(|value| !value.is_null())
                    .map(js_label)
                    .unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

// Implicit selection and allocation of a free name both enumerate the
// candidates. A single default profile is read directly by resolveProfile.
fn check_names(entries: &[Value], default_lookup: bool) -> Result<()> {
    if let Some(entry) = entries.iter().find(|e| e.is_null()) {
        return Err(js_missing_object(
            Some(entry),
            if default_lookup && entries.len() == 1 {
                "serviceProfiles[0].name"
            } else {
                "p.name"
            },
        ));
    }
    Ok(())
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

pub(crate) fn run_global(home: std::path::PathBuf, a: &Args, cat: &Value, op: &str) -> Result<()> {
    // Listing and removal also allow unregistered services with stored
    // profiles. Other operations require a registered service. Only dynamic
    // registrations need the vault to resolve that question.
    let listed = matches!(op, "list" | "remove");
    let service = a.pos.first().map(String::as_str).unwrap_or_default();
    let registered = crate::plugins::find(service).is_some_and(|s| s.addable())
        || cat["external"][service]["spec"]["profile"].is_object();
    let check = |data: &Value, ids: &[&str]| -> Result<()> {
        check_service(cat, data, a, ids)?;
        if op == "add"
            && let Some(d) = a.get("description")
        {
            description(d)?;
        }
        Ok(())
    };
    let early = !listed && (registered || crate::plugins::safe_mode());
    if early {
        check(&Value::Null, &[])?;
    }
    let mut store = match Store::open(home, a) {
        Ok(store) => store,
        Err(error) => {
            if !early && !listed {
                // A failed discovery leaves only the static registry.
                check(&Value::Null, &[])?;
            }
            return Err(error);
        }
    };
    let ids = local_mcp(&store.data, cat);
    if !early {
        check(&store.data, &ids)?;
    }
    match op {
        "list" => {
            println!(
                "{}",
                crate::vault::profiles(
                    &store.data,
                    &cat["services"],
                    a.pos.first().map(String::as_str)
                )?
            );
            Ok(())
        }
        "reauth" => renew_local(store, a, cat),
        "add" if ids.contains(&service) => {
            crate::mcp::add_profile(&mut crate::mcp::Backend::Local(&mut store), a, service)
        }
        "add" => setup_local(cat, service, store, a),
        _ => run(&mut store, a, service, op, true),
    }
}

pub(crate) fn update_options(a: &Args) -> Result<(Option<bool>, Option<&str>)> {
    let read_only = (a.has("read-only") || a.has("no-read-only")).then(|| a.has("read-only"));
    let desc = a.get("description").map(description).transpose()?;
    if read_only.is_none() && desc.is_none() {
        return Err(invalid(
            "No update specified\nSuggestion: Use --read-only, --no-read-only or --description",
        ));
    }
    Ok((read_only, desc))
}

pub fn run(store: &mut Store, a: &Args, svc: &str, action: &str, global: bool) -> Result<()> {
    if action == "list" {
        return list(
            svc,
            a,
            crate::vault::configured_list(&store.data["config"]["profiles"][svc])?,
            Listing::Local(store),
        );
    }
    let id = if global {
        a.arg(1)?
    } else {
        a.get("profile")
            .ok_or_else(|| invalid("Missing --profile"))?
    };
    let mut lines = vec![];
    match action {
        "update" => {
            let (read_only, desc) = update_options(a)?;
            let entry = stored_entry_mut(&mut store.data, svc, id)?;
            edit_entry(entry, read_only, desc)?;
            store.save()?;
            if let Some(ro) = read_only {
                lines.push(format!(
                    "Profile \"{id}\" {}",
                    if ro {
                        "is now read-only"
                    } else {
                        "read-only restriction removed"
                    }
                ));
            }
            if let Some(d) = desc {
                lines.push(format!(
                    "Profile \"{id}\" description {}",
                    if d.is_empty() { "cleared" } else { "set" }
                ));
            }
        }
        "remove" => {
            commit_edit(store, svc, id, None)?;
            lines.push(format!("Removed profile \"{id}\""));
        }
        "rename" => {
            let to = if global {
                a.arg(2)?
            } else {
                a.get("to").ok_or_else(|| invalid("Missing --to"))?
            };
            commit_edit(store, svc, id, Some(to))?;
            lines.push(format!("Renamed profile \"{id}\" to \"{to}\""));
        }
        _ => return Err(invalid("Unsupported profile operation")),
    }
    println!("{}", lines.join("\n"));
    Ok(())
}

/// Service setup returns the same three fields as the public plugin SDK.
/// It has no access to the vault or the hub's persistence API.
pub struct SetupResult {
    suggested_name: Option<Value>,
    pub credentials: Value,
    info: Option<String>,
}
impl SetupResult {
    pub fn new(name: &str, credentials: Value, info: Option<&str>) -> Self {
        Self::from_suggestion(Some(Value::String(name.into())), credentials, info)
    }

    // A provider or external plugin may omit the suggestion or return a
    // non-string. Keep it intact until the host knows whether it is needed.
    pub fn from_suggestion(
        suggested_name: Option<Value>,
        credentials: Value,
        info: Option<&str>,
    ) -> Self {
        Self {
            suggested_name,
            credentials,
            info: info.map(str::to_owned),
        }
    }
    pub fn save(self, store: &mut dyn Target, svc: &str, a: &Args) -> Result<()> {
        let data = store.data_mut();
        let id = if let Some(id) = a.get("profile").filter(|id| !id.is_empty()) {
            id.to_owned()
        } else {
            let entries = crate::vault::configured_list(&data["config"]["profiles"][svc])?;
            suggested_name(self.suggested_name.as_ref(), a.has("read-only"), entries)?
        };
        put(
            data,
            svc,
            &id,
            self.credentials,
            a.has("read-only").then_some(true),
            a.get("description"),
        )?;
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
            if let Some(info) = self.info.as_deref().filter(|s| !s.is_empty()) {
                log(info);
            }
            if a.has("read-only") {
                log("Access: read-only");
            }
        }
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
fn suggested_name(value: Option<&Value>, read_only: bool, entries: &[Value]) -> Result<String> {
    check_names(entries, !value.is_some_and(js_truthy))?;
    let taken = |id: &str| entries.iter().any(|e| name(e) == Some(id));
    // Bun resolves a falsy lookup to the only profile. In that case the
    // suggestion collides before validation, and suffixing converts it to text.
    if !value.is_some_and(js_truthy)
        && let [only] = entries
        && name(only).is_some_and(|id| !id.is_empty())
    {
        let label = value.map(js_label).unwrap_or_else(|| "undefined".into());
        return Ok(next_name(&label, read_only, taken));
    }
    match value {
        Some(Value::String(name)) => available_name(name, read_only, taken),
        None | Some(Value::Null) => Err(js_missing_object(value, "profileName.trim")),
        _ => Err(Error(
            "UNKNOWN_ERROR",
            "profileName.trim is not a function. (In 'profileName.trim()', 'profileName.trim' is undefined)".into(),
        )),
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
    Ok(next_name(derived, read_only, taken))
}

fn next_name(derived: &str, read_only: bool, taken: impl Fn(&str) -> bool) -> String {
    let base = if read_only {
        let base = format!("{derived}-readonly");
        if !taken(&base) {
            return base;
        }
        base
    } else {
        derived.to_owned()
    };
    let mut n = 2;
    loop {
        let id = format!("{base}-{n}");
        if !taken(&id) {
            return id;
        }
        n += 1;
    }
}

/// Apply only stated changes. A no-op keeps a legacy string, an explicit
/// false flag and any extension fields exactly as the owner stored them.
pub(crate) fn edit_entry(
    entry: &mut Value,
    read_only: Option<bool>,
    normalized_description: Option<&str>,
) -> Result<()> {
    let flag = read_only.filter(|flag| *flag != (entry["readOnly"] == true));
    let desc = normalized_description.filter(|d| {
        if d.is_empty() {
            entry.get("description").is_some()
        } else {
            entry["description"] != *d
        }
    });
    if flag.is_none() && desc.is_none() {
        return Ok(());
    }
    if entry.is_string() {
        *entry = json!({"name":entry});
    }
    let fields = entry
        .as_object_mut()
        .ok_or_else(|| config("Malformed profile"))?;
    if let Some(ro) = flag {
        if ro {
            fields.insert("readOnly".into(), true.into());
        } else {
            fields.remove("readOnly");
        }
    }
    if let Some(d) = desc {
        if d.is_empty() {
            fields.remove("description");
        } else {
            fields.insert("description".into(), d.into());
        }
    }
    Ok(())
}

/// Callers check access and replacement policy under the vault lock before
/// updating the profile index and credentials in the same transaction.
pub(crate) fn put(
    data: &mut Value,
    svc: &str,
    id: &str,
    credentials: Value,
    read_only: Option<bool>,
    desc: Option<&str>,
) -> Result<bool> {
    let index = stored_index(&data["config"]["profiles"][svc], id)?;
    validate(id)?;
    let desc = desc.map(description).transpose()?;
    // Only nullish credential maps can be initialized. Indexing another
    // JSON type with a profile name would panic or lose stored data.
    let grants = &data["credentials"][svc];
    if !grants.is_null() && !grants.is_object() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "Attempted to assign to readonly property.".into(),
        ));
    }
    let list = &mut data["config"]["profiles"][svc];
    if list.is_null() {
        *list = json!([]);
    }
    let entries = list
        .as_array_mut()
        .ok_or_else(|| config("Invalid profile list"))?;
    let index = index.unwrap_or_else(|| {
        entries.push(json!({"name":id}));
        entries.len() - 1
    });
    let entry = &mut entries[index];
    // A replacement inherits the current flag under the vault lock. Bun
    // coerces a truthy imported flag to true before updating the entry.
    let inherited = read_only.or_else(|| js_truthy(&entry["readOnly"]).then_some(true));
    edit_entry(entry, inherited, desc)?;
    let ro = entry["readOnly"] == true;
    data["credentials"][svc][id] = credentials;
    Ok(ro)
}

pub fn description(raw: &str) -> Result<&str> {
    let d = raw.trim_matches(js_space);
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
    if id.trim_matches(js_space).is_empty()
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
/// Commit one authorized edit while holding the vault lock. Scoped hub
/// requests must establish existence and access before calling this function.
/// The owner can also clean up stray credentials for an absent profile.
pub(crate) fn commit_edit(store: &mut Store, svc: &str, id: &str, to: Option<&str>) -> Result<()> {
    let data = &mut store.data;
    if let Some(to) = to {
        validate(to)?;
    }
    let index = stored_index(&data["config"]["profiles"][svc], id)?;
    let entries = data["config"]["profiles"]
        .get_mut(svc)
        .and_then(Value::as_array_mut);
    let Some(to) = to else {
        if let (Some(entries), Some(index)) = (entries, index) {
            entries.remove(index);
            crate::keys::prune(&mut data["config"])?;
        }
        let deleted = data["credentials"]
            .get_mut(svc)
            .and_then(Value::as_object_mut)
            .and_then(|creds| creds.remove(id));
        if index.is_some() || deleted.is_some() {
            store.save()?;
        }
        return index.map(|_| ()).ok_or_else(|| missing(svc, id));
    };
    let (Some(entries), Some(index)) = (entries, index) else {
        return Err(missing(svc, id));
    };
    if to != id && lookup_index(entries, to, "entry.name")?.is_some() {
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
    if to != id
        && let Some(creds) = data["credentials"]
            .get_mut(svc)
            .and_then(Value::as_object_mut)
        && let Some(c) = creds.remove(id)
    {
        creds.insert(to.into(), c);
    }
    crate::keys::rename_profile(&mut data["config"], svc, id, to)?;
    store.save()?;
    if to != id {
        crate::usage::rename(&store.path, svc, id, to);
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
mod listing;
pub(crate) use listing::{Detail, Listing, list, sorted_profiles};

pub fn renewal_name<'a>(data: &'a Value, a: &Args) -> Result<Option<&'a Value>> {
    let svc = a.arg(0)?;
    let requested = a.pos.get(1).filter(|id| !id.is_empty());
    let mut args = Args::default();
    if let Some(id) = requested {
        args.flags.insert("profile".into(), vec![id.clone()]);
    }
    let selected = resolve(data, svc, &args).map_err(|e| {
        if e.0 != "PROFILE_NOT_FOUND" {
            return e;
        }
        let message = if let Some(id) = requested {
            format!("Profile \"{id}\" not found for {svc}")
        } else {
            format!("No profiles configured for {svc}")
        };
        Error(
            "PROFILE_NOT_FOUND",
            format!("{message}\nSuggestion: Add one with: agentio profile add {svc}"),
        )
    })?;
    // A null name enters Bun's unresolved branch without a list of
    // alternatives. A missing property remains undefined instead.
    match crate::vault::name_value(selected) {
        Some(Value::Null) => Err(js_missing_object(None, "names.join")),
        value => Ok(value),
    }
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
    let mut known: Vec<&str> = crate::plugins::REGISTRY
        .iter()
        .filter(|s| s.addable())
        .map(crate::plugins::Service::id)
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
    if a.path[1] == "add" && crate::plugins::session(svc).is_some() {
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
    pub fn select(cat: &Value, svc: &str, id: &str, mcp_ids: &[&str]) -> Option<Self> {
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
            return None;
        };
        Some(hook)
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
            Self::External => crate::external::reauth(
                cat,
                svc,
                id,
                Some(&existing.to_string()),
                a.has("no-browser"),
            )?,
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
    let selected = renewal_name(&store.data, a)?.cloned();
    renew_selected(store, a, cat, selected.as_ref(), None)
}

// A bulk selection is already resolved. Never interpret an imported empty
// name as a request to choose a default from the current vault.
pub(crate) fn renew_selected(
    store: Store,
    a: &Args,
    cat: &Value,
    selected: Option<&Value>,
    checked: Option<(&Value, &Value)>,
) -> Result<()> {
    // The label is also the credential map key, but it does not identify
    // a profile uniquely. A legacy numeric name can coexist with its text.
    let label = selected.map(js_label).unwrap_or_else(|| "undefined".into());
    let id = label.as_str();
    let svc = a.arg(0)?;
    // A selected row without a renewal hook only prints setup help, even
    // if another writer removed it while the bulk prompt was open.
    let ids = local_mcp(&store.data, cat);
    let Some(hook) = RenewalHook::select(cat, svc, id, &ids) else {
        return Ok(());
    };
    let present = |data: &Value| {
        crate::google::items(&data["config"]["profiles"], svc)
            .iter()
            .any(|entry| crate::vault::name_value(entry) == selected)
    };
    if !present(&store.data) {
        return Err(gone(svc, id));
    }
    // A previous prompt can stay open while someone else repairs this
    // profile. Check under the vault lock before starting another sign-in.
    if let Some((credentials, definition)) = checked
        && (store.data["credentials"][svc][id] != *credentials
            || store.data["config"]["mcp"][svc] != *definition)
    {
        return Err(config("Profile changed since validation"));
    }
    crate::usage::local(&store, svc, id, a);
    let snapshot = store.detach();
    let existing = &snapshot.data["credentials"][svc][id];
    let mcp = &snapshot.data["config"]["mcp"][svc];
    // Match getCredentials() at the hook boundary. Compare the raw grant
    // after sign-in so even a change between absent values is detected.
    let grant = if crate::vault::credential_present(existing) {
        existing
    } else {
        &Value::Null
    };
    let replacement = hook.run(cat, a, id, grant, mcp)?;
    // Bun checks identity again before validating the name on save.
    // Object references cannot survive a vault reload.
    match selected {
        Some(Value::String(_)) => {}
        Some(Value::Array(_) | Value::Object(_)) => return Err(gone(svc, id)),
        None | Some(Value::Null) => return Err(js_missing_object(selected, "profileName.trim")),
        _ => return Err(Error("UNKNOWN_ERROR", "profileName.trim is not a function. (In 'profileName.trim()', 'profileName.trim' is undefined)".into())),
    }
    let mut store = snapshot.reopen_checked("Profile changed during sign-in")?;
    if !present(&store.data) {
        return Err(gone(svc, id));
    }
    if &store.data["config"]["mcp"][svc] != mcp || existing != &store.data["credentials"][svc][id] {
        return Err(config("Profile changed during sign-in"));
    }
    // Publish the catalog and its credentials together, only after the
    // profile and definition still match the pre-sign-in snapshot.
    if let Some(definition) = replacement.definition {
        store.data["config"]["mcp"][svc] = definition;
    }
    put(
        &mut store.data,
        svc,
        id,
        replacement.credentials,
        None,
        None,
    )?;
    store.save()?;

    Ok(())
}
