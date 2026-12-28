use crate::{cli::js_space, crypto};
use serde_json::{Value, json};
use std::{env, fs, io::IsTerminal, path::Path};
use zeroize::Zeroizing;

pub use crate::passphrase::get as stored_password;
/// Read the same selected path for CLI commands, background workers and
/// passkeys. The pointer is text shared with Bun, including its trim rules.
/// Keep a missing file distinct from an existing, empty pointer.
pub(crate) fn read_pointer(home: &Path) -> std::io::Result<String> {
    let bytes = fs::read(home.join("vault.path"))?;
    let path = String::from_utf8_lossy(&bytes);
    // Report a missing path as Bun decodes it, but never let damaged
    // bytes select an existing file via replacement characters.
    if matches!(path, std::borrow::Cow::Owned(_)) && Path::new(path.trim_matches(js_space)).exists()
    {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(path.trim_matches(js_space).to_owned())
}

#[test]
fn malformed_pointer_cannot_select_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("vault-�");
    let mut bytes = dir
        .path()
        .join("vault-")
        .as_os_str()
        .as_encoded_bytes()
        .to_vec();
    bytes.push(255);
    fs::write(dir.path().join("vault.path"), bytes).unwrap();
    assert_eq!(read_pointer(dir.path()).unwrap(), target.to_str().unwrap());
    fs::write(&target, b"unrelated").unwrap();
    assert_eq!(
        read_pointer(dir.path()).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

// The schema version is a JSON number. Keep strings distinct from numbers.
pub(crate) fn supported_version(data: &Value) -> bool {
    data["version"].as_f64() == Some(1.)
}

pub fn read(home: &Path, path: &str) -> Option<Value> {
    let pw = stored_password(home)?;
    let plain = crypto::decrypt(fs::read_to_string(path).ok()?.trim_matches(js_space), &pw)?;
    let data: Value = crate::cli::parse_bounded(&plain).ok()?;
    (supported_version(&data) && data["config"]["profiles"].is_object()).then_some(data)
}

/// The Bun vault treats an empty object as stored credentials, but an
/// empty string, false, zero or null as an absent grant.
pub fn has_stored(data: &Value, svc: &str, id: &str) -> bool {
    credential_present(&data["credentials"][svc][id])
}

pub(crate) fn credential_present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(v) => v.as_f64() != Some(0.0),
        Value::String(v) => !v.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

// Reports preserve the original JSON name, including null or an absent
// property. Operations that target a profile still require a string.
pub(crate) fn name_value(entry: &Value) -> Option<&Value> {
    if entry.is_string() {
        Some(entry)
    } else {
        entry.get("name")
    }
}

// Merging and remote status compare names before converting them to
// credential keys. JS compares numbers as doubles and objects by identity.
// The index must be unique across all entries being compared.
#[derive(PartialEq, Eq, Hash)]
pub(crate) enum ProfileIdentity<'a> {
    Missing,
    Null,
    Bool(bool),
    Number(u64),
    Text(&'a str),
    Structured(usize),
}

pub(crate) fn profile_identity((index, entry): (usize, &Value)) -> ProfileIdentity<'_> {
    match name_value(entry) {
        None => ProfileIdentity::Missing,
        Some(Value::Null) => ProfileIdentity::Null,
        Some(Value::Bool(b)) => ProfileIdentity::Bool(*b),
        Some(Value::Number(n)) => {
            let value = n.as_f64().unwrap();
            ProfileIdentity::Number(if value == 0. { 0 } else { value.to_bits() })
        }
        Some(Value::String(s)) => ProfileIdentity::Text(s),
        Some(Value::Array(_) | Value::Object(_)) => ProfileIdentity::Structured(index),
    }
}

// Scope references and credential maps use JS string keys. Keep the
// original typed name for identity comparisons and profile mutations.
pub(crate) fn profile_label(entry: &Value) -> std::borrow::Cow<'_, str> {
    name_label(name_value(entry))
}

pub(crate) fn name_label(name: Option<&Value>) -> std::borrow::Cow<'_, str> {
    match name {
        Some(Value::String(s)) => s.as_str().into(),
        Some(value) => crate::cli::js_label(value).into(),
        None => "undefined".into(),
    }
}

pub fn name(entry: &Value) -> Option<&str> {
    name_value(entry).and_then(Value::as_str)
}

pub(crate) use crate::cli::paths::resolve as resolve_path;
// The diagnostic commands count stored entries even when profile
// enumeration fails. Preserve Bun's (entries ?? []).length reduction for
// legacy data, including NaN in terminal output and null in JSON.
pub(crate) enum ProfileCount {
    Number(f64),
    Text(String),
}

impl std::fmt::Display for ProfileCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(n) => f.write_str(&crate::cli::decimal_string(*n)),
            Self::Text(s) => f.write_str(s),
        }
    }
}

// Object.entries visits canonical array indices first. Preserve insertion
// order for the remaining services so checklist numbers match Bun.
fn profile_lists<'a, T>(
    profiles: impl IntoIterator<Item = (&'a String, T)>,
) -> Vec<(&'a String, T)> {
    let mut entries: Vec<_> = profiles.into_iter().collect();
    entries.sort_by_key(|(id, _)| crate::cli::js_index(id));
    entries
}

pub(crate) fn profile_count(data: &Value) -> ProfileCount {
    use crate::cli::{decimal_string, js_label, provider_number};
    let entries = data["config"]["profiles"]
        .as_object()
        .map(profile_lists)
        .unwrap_or_default();
    let mut count = ProfileCount::Number(0.);
    for (_, list) in entries {
        let length = match list {
            Value::Null => Some(0.into()),
            Value::Array(rows) => Some(rows.len().into()),
            Value::String(s) => Some(s.encode_utf16().count().into()),
            _ => list.get("length").cloned(),
        };
        match (&mut count, length.as_ref()) {
            (ProfileCount::Text(s), value) => {
                s.push_str(&value.map(js_label).unwrap_or_else(|| "undefined".into()))
            }
            (
                ProfileCount::Number(n),
                Some(value @ (Value::String(_) | Value::Object(_) | Value::Array(_))),
            ) => {
                count = ProfileCount::Text(decimal_string(*n) + &js_label(value));
            }
            (ProfileCount::Number(n), value) => *n += value.map_or(f64::NAN, provider_number),
        }
    }
    count
}

pub fn status(home: &Path, path: Option<&str>, json: bool) -> crate::cli::Result<()> {
    use crate::cli::{Args, Error};
    let mut report = json!({"v":1,"event":"vault","mode":"local","configured":path.is_some()});
    if let Some(path) = path {
        let exists = Path::new(path).exists();
        report["path"] = path.into();
        report["exists"] = exists.into();
        let mut count = None;
        if exists {
            match crate::store::Store::open(home.to_owned(), &Args::default()) {
                Ok(s) => {
                    report["locked"] = false.into();
                    count = Some(profile_count(&s.data));
                }
                Err(Error("VAULT_LOCKED" | "AUTH_FAILED", _)) => report["locked"] = true.into(),
                Err(Error(code, msg)) => {
                    let code = if code == "UNKNOWN_ERROR" {
                        "VAULT_CORRUPT"
                    } else {
                        code
                    };
                    report["error"] =
                        json!({"code":code,"message":msg.lines().next().unwrap_or_default()});
                }
            }
        }
        if !json {
            println!("Path: {path}");
            if let Some(count) = count {
                println!("Exists: yes\nProfiles: {count}");
            } else if exists {
                println!("Exists: yes\nProfiles: unreadable (wrong or missing passphrase)");
            } else {
                println!("Exists: no (file is missing)");
            }
        } else if let Some(count) = count {
            report["profiles"] = match count {
                ProfileCount::Number(n) => n.into(),
                ProfileCount::Text(s) => s.into(),
            };
        }
    } else if !json {
        return Err(Error(
            "VAULT_NOT_CONFIGURED",
            "No vault configured\nSuggestion: Run: agentio vault init".into(),
        ));
    }
    if json {
        println!("{}", crate::cli::js_json(&report, false));
    }
    Ok(())
}

pub fn service_order<'a>(
    profiles: &'a serde_json::Map<String, Value>,
    order: &Value,
) -> Vec<&'a String> {
    // configuredServiceIds emits built-ins in registry order, then sorts
    // the remaining IDs by JavaScript UTF-16 code units, not locale.
    let mut remaining: std::collections::HashMap<_, _> =
        profiles.keys().map(|key| (key.as_str(), key)).collect();
    let mut ids = Vec::with_capacity(profiles.len());
    for id in order.as_array().unwrap().iter().filter_map(Value::as_str) {
        if let Some(key) = remaining.remove(id) {
            ids.push(key);
        }
    }
    let builtins = ids.len();
    ids.extend(remaining.into_values());
    ids[builtins..].sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    ids
}
// config-manager's profilesOf treats falsy legacy lists as empty. A
// truthy non-array prevents enumeration, even when a later filter would
// have excluded that service. Import and pruning have stricter rules.
pub(crate) fn configured_list(list: &Value) -> crate::cli::Result<&[Value]> {
    if !crate::cli::js_truthy(list) {
        return Ok(&[]);
    }
    list.as_array().map(Vec::as_slice).ok_or_else(|| crate::cli::Error(
        "UNKNOWN_ERROR",
        "((await loadConfig()).profiles[service] || []).map is not a function. (In '((await loadConfig()).profiles[service] || []).map(normalizeProfile)', '((await loadConfig()).profiles[service] || []).map' is undefined)".into()
    ))
}

// listProfileRefs first loads every list, then reads each profile name.
// Validate before dispatching checks, printing rows or changing key scopes.
pub(crate) fn check_profile_refs(data: &Value) -> crate::cli::Result<()> {
    let mut null_entry = false;
    for list in data["config"]["profiles"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
    {
        null_entry |= configured_list(list)?.iter().any(Value::is_null);
    }
    if null_entry {
        return Err(crate::cli::js_missing_object(Some(&Value::Null), "p.name"));
    }
    Ok(())
}

pub fn profiles(data: &Value, order: &Value, filter: Option<&str>) -> crate::cli::Result<String> {
    check_profile_refs(data)?;
    let unknown = || crate::cli::invalid("Unknown service");
    let profiles = data["config"]["profiles"].as_object().ok_or_else(unknown)?;
    let ids = service_order(profiles, order);
    let mut lines = vec![];
    for id in ids {
        if filter.is_some_and(|s| s != id) {
            continue;
        }
        let entries = configured_list(&profiles[id])?;
        if entries.is_empty() {
            continue;
        }
        lines.push(format!("{id}:"));
        for (label, e) in crate::profiles::sorted_profiles(entries)? {
            let mut line = format!("  {label}");
            line.push_str(crate::profiles::read_only_marker(e));
            line.push_str(&crate::profiles::description_suffix(e)?);
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return Ok("No profiles configured.\nAdd one with: agentio profile add <service>".into());
    }
    Ok(lines.join("\n"))
}

fn export_key(s: &str) -> crate::cli::Result<Zeroizing<String>> {
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(crate::cli::invalid(
            "Invalid encryption key format\nSuggestion: Key must be exactly 64 hexadecimal characters",
        ));
    }
    Ok(Zeroizing::new(s.to_owned()))
}
pub(crate) fn version_label(data: &Value) -> String {
    crate::cli::js_field(data, "version")
}

// A null service is an empty legacy list. Treating a damaged list as
// empty would silently revoke every API key reference to that service.
pub(crate) fn profile_list(list: &Value) -> crate::cli::Result<&[Value]> {
    match list {
        Value::Null => Ok(&[]),
        Value::Array(entries) => Ok(entries),
        _ => Err(crate::cli::Error("UNKNOWN_ERROR", "(profiles ?? []).map is not a function. (In '(profiles ?? []).map((p) => profileRef(service, getProfileName(p)))', '(profiles ?? []).map' is undefined)".into())),
    }
}

fn check_entry(entry: &Value) -> crate::cli::Result<()> {
    if entry.is_null() {
        return Err(crate::cli::js_missing_object(Some(entry), "entry.name"));
    }
    Ok(())
}

pub(crate) fn validate_import(value: &Value, merging: bool) -> crate::cli::Result<()> {
    let (Some(profiles), Some(credentials)) = (
        value["config"]["profiles"].as_object(),
        value["credentials"].as_object(),
    ) else {
        return Err(crate::cli::invalid(
            "Invalid exported profiles or credentials",
        ));
    };
    // Merges process one service at a time and can skip falsy lists.
    // First-time imports (even with --merge) install the entire export.
    if merging {
        return Ok(());
    }
    for list in profiles.values() {
        for entry in profile_list(list)? {
            check_entry(entry)?;
        }
    }
    if !credentials.values().all(Value::is_object) {
        return Err(crate::cli::invalid(
            "Invalid exported profiles or credentials",
        ));
    }
    Ok(())
}

// Export and merge iterate each service with JavaScript's for...of.
// A string in place of a list yields one entry per Unicode code point.
// Replacement imports and scope pruning still require actual arrays.
fn transfer_entries(list: Value) -> crate::cli::Result<Vec<Value>> {
    match list {
        Value::Array(entries) => Ok(entries),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        other => Err(crate::cli::js_not_iterable(&other)),
    }
}

/// Merge the profile index and credential maps independently. A profile may
/// already exist while its credentials are missing, or vice versa.
pub(crate) fn merge(data: &mut Value, mut incoming: Value) -> crate::cli::Result<()> {
    use crate::cli::config;
    let Value::Object(profiles) = incoming["config"]["profiles"].take() else {
        return Err(config("Malformed export"));
    };
    for (svc, entries) in profiles {
        if !crate::cli::js_truthy(&entries) {
            continue;
        }
        let entries = transfer_entries(entries)?;
        let dst = &mut data["config"]["profiles"][&svc];
        if dst.is_null() {
            *dst = json!([]);
        }
        let dst = dst
            .as_array_mut()
            .ok_or_else(|| config("Malformed profiles"))?;
        let mut names = std::collections::HashSet::new();
        let mut append = Vec::with_capacity(entries.len());
        // Decide before moving any entries so names can borrow their text
        // and a duplicate never replaces the existing profile metadata.
        for (index, entry) in dst.iter().chain(&entries).enumerate() {
            check_entry(entry)?;
            let first = names.insert(profile_identity((index, entry)));
            if index >= dst.len() {
                append.push(first);
            }
        }
        dst.extend(
            entries
                .into_iter()
                .zip(append)
                .filter_map(|(entry, first)| first.then_some(entry)),
        );
    }
    let Value::Object(credentials) = incoming["credentials"].take() else {
        return Err(config("Malformed credentials"));
    };
    for (svc, entries) in credentials {
        if entries.is_null() {
            return Err(crate::cli::Error(
                "UNKNOWN_ERROR",
                "Object.entries requires that input parameter not be null or undefined".into(),
            ));
        }
        let Value::Object(entries) = entries else {
            return Err(config("Malformed credentials"));
        };
        let dst = &mut data["credentials"][&svc];
        if dst.is_null() {
            *dst = json!({});
        }
        let dst = dst
            .as_object_mut()
            .ok_or_else(|| config("Malformed credentials"))?;
        for (id, value) in entries {
            if dst.get(&id).is_none_or(Value::is_null) {
                dst.insert(id, value);
            }
        }
    }
    Ok(())
}

// Bun passes absolute file arguments through unchanged and uses
// path.join(cwd, file) for relative ones, keeping a final separator.
fn transfer_path(file: &str) -> crate::cli::Result<std::path::PathBuf> {
    if file.starts_with('/') {
        return Ok(file.into());
    }
    let mut path = resolve_path(file)?;
    if file.ends_with('/') {
        path.push("");
    }
    Ok(path)
}

pub fn incoming(a: &crate::cli::Args) -> crate::cli::Result<Value> {
    use crate::cli::*;
    let key = a.get("key").filter(|s| !s.is_empty()).map(str::to_owned)
        .or_else(|| env::var("AGENTIO_KEY").ok().filter(|s| !s.is_empty()))
        .ok_or_else(|| invalid(
            "No encryption key provided\nSuggestion: Provide --key option or set AGENTIO_KEY environment variable",
        ))?;
    let key = export_key(&key)?;
    let blob = if let Some(file) = a.pos.first().filter(|s| !s.is_empty()) {
        let path = transfer_path(file)?;
        if !path.exists() {
            return Err(Error(
                "NOT_FOUND",
                format!(
                    "File not found: {}\nSuggestion: Provide a valid path to the exported configuration file",
                    path.display()
                ),
            ));
        }
        paths::input_file(path)?
    } else {
        env::var("AGENTIO_CONFIG").ok().filter(|s| !s.is_empty()).ok_or_else(|| invalid(
            "No configuration source provided\nSuggestion: Provide a file path or set AGENTIO_CONFIG environment variable",
        ))?
    };
    let value: Value = crypto::decrypt(blob.trim_matches(js_space), &key)
        .and_then(|plain| crate::cli::parse_bounded(&plain).ok())
        .ok_or_else(|| Error("AUTH_FAILED",
            "Failed to decrypt configuration\nSuggestion: Check that you are using the correct encryption key".into(),
        ))?;
    if value.is_null() {
        return Err(js_missing_object(Some(&value), "exportData.version"));
    }
    if !supported_version(&value) {
        return Err(invalid(format!(
            "Unsupported export version: {}\nSuggestion: This version of agentio may not support this export format",
            version_label(&value)
        )));
    }
    Ok(value)
}
fn export_label(entry: &Value) -> crate::cli::Result<std::borrow::Cow<'_, str>> {
    if let Some(name) = name_value(entry) {
        crate::cli::check_interpolation(name)?;
    }
    Ok(profile_label(entry))
}

// Atomic replacement operates on the directory entry, so resolve aliases
// of the parent even when the file itself does not exist yet.
fn destination(path: &Path) -> std::path::PathBuf {
    let Some(name) = path.file_name() else {
        return path.to_owned();
    };
    let parent = path.parent().unwrap_or(Path::new("."));
    let dir = parent.canonicalize().unwrap_or_else(|_| {
        let normalized = crate::cli::paths::normalized(parent);
        normalized.canonicalize().unwrap_or(normalized)
    });
    dir.join(name)
}

/// A new selection must survive the next pointer read. For exports, keep
/// the selected vault and its adjacent usage database intact.
pub(crate) fn check_destination(
    home: &Path,
    path: &Path,
    source: Option<&Path>,
) -> crate::cli::Result<()> {
    use crate::cli::invalid;
    if source.is_none() && path.to_string_lossy().ends_with(js_space) {
        return Err(invalid("Vault file name cannot end in whitespace"));
    }
    let target = destination(path);
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let reserved = matches!(
        name,
        "vault.path"
            | "vault.passphrase"
            | "passkeys.json"
            | "rust.lock"
            | "config.json"
            | "tokens.enc"
            | "daemon.json"
            | "token"
            | "update-check.json"
            | "update.lock"
    );
    if reserved && target == destination(&home.join(name)) {
        return Err(invalid(
            "This file is used by Agentio. Choose another destination",
        ));
    }
    if let Some(source) = source {
        let vault = destination(source);
        if target == vault || source.canonicalize().is_ok_and(|p| p == target) {
            return Err(invalid(
                "Cannot export over the active vault. Choose another destination",
            ));
        }
        if vault.parent() != target.parent() {
            return Ok(());
        }
    }
    if matches!(
        name,
        "usage.db" | "usage.db-wal" | "usage.db-shm" | "usage.db-journal"
    ) {
        return Err(invalid(
            "This file is used for vault usage. Choose another destination",
        ));
    }
    Ok(())
}

pub fn export(home: std::path::PathBuf, a: &crate::cli::Args) -> crate::cli::Result<()> {
    use crate::cli::*;
    let key = match a.get("key").filter(|s| !s.is_empty()) {
        Some(s) => export_key(s)?,
        None => Zeroizing::new(crypto::random_key()),
    };
    // Take a consistent snapshot, releasing the writer lock before the picker.
    let store = crate::store::Store::open(home.clone(), a)?;
    let source = store.path.clone();
    let mut data = store.snapshot();
    let mut entries = vec![];
    let Value::Object(mut services) = data["config"]["profiles"].take() else {
        return Err(config("Malformed profiles"));
    };
    for (svc, profiles) in profile_lists(&mut services) {
        if !js_truthy(profiles) {
            continue;
        }
        for entry in transfer_entries(profiles.take())? {
            check_entry(&entry)?;
            entries.push((svc, entry))
        }
    }
    if entries.is_empty() {
        return Err(Error("NOT_FOUND","No profiles configured\nSuggestion: Add profiles first with: agentio <service> profile add".into()));
    }
    let selected = if !a.has("all")
        && std::io::stdin().is_terminal()
        && select(
            "What would you like to export?",
            &[
                format!("All profiles ({})", entries.len()),
                "Select specific profiles".into(),
            ],
        )? == 1
    {
        let options = entries
            .iter()
            .map(|(svc, entry)| Ok(format!("{svc}: {}", export_label(entry)?)))
            .collect::<Result<Vec<_>>>()?;
        checkbox("Select profiles to export:", &options, false)?
    } else {
        (0..entries.len()).collect()
    };
    let count = selected.len();
    let mut out = json!({"version":1,"config":{"profiles":{}},"credentials":{}});
    for i in selected {
        let (svc, ref entry) = entries[i];
        out["config"]["profiles"]
            .as_object_mut()
            .unwrap()
            .entry(svc)
            .or_insert(json!([]))
            .as_array_mut()
            .unwrap()
            .push(entry.clone());
        // Optional property access in Bun skips key conversion if there
        // is no credential map for this service.
        if !data["credentials"][svc].is_null() {
            let label = export_label(entry)?;
            let profile = label.as_ref();
            if has_stored(&data, svc, profile) {
                out["credentials"][svc][profile] = data["credentials"][svc][profile].clone();
            }
        }
    }
    let encrypted = encrypted_export(&out, &key);
    let noun = if count == 1 { "profile" } else { "profiles" };
    let file = a.get("file").filter(|s| !s.is_empty());
    if let Some(file) = file {
        let dest = transfer_path(file)?;
        // The owner could switch vaults while the profile picker was open.
        let _lock = crate::store::writer_lock(&home)?;
        if crate::store::selected_path(&home)?
            .as_deref()
            .map(Path::new)
            != Some(&source)
        {
            return Err(config("Vault changed while waiting for input"));
        }
        check_destination(&home, &dest, Some(&source))?;
        crate::store::private_in_existing_dir(&dest, encrypted.as_bytes(), false)
            .map_err(|err| paths::file_error(&dest, "open", err))?;
        eprintln!("Exported {count} {noun} to {}", dest.display());
    } else {
        eprintln!("Exported {count} {noun}")
    }
    println!("AGENTIO_KEY={}", *key);
    if file.is_none() {
        println!("AGENTIO_CONFIG={encrypted}")
    }
    Ok(())
}
#[test]
fn export_path_and_profile_count() {
    assert_eq!(
        resolve_path("/tmp/./here/../export").unwrap(),
        Path::new("/tmp/export")
    );
    assert_eq!(
        profile_count(&json!({"config":{"profiles":{"first":["a",{"name":"b"}],"second":["c"]}}}))
            .to_string(),
        "3"
    );
}

fn encrypted_export(data: &Value, key: &str) -> String {
    let plain = Zeroizing::new(crate::cli::js_json(data, false));
    // Keep a portable backup independent even if its key happens to match
    // the local passphrase.
    crypto::clear_vault_key();
    crypto::encrypt(plain.as_bytes(), key)
}

/// Only the host can read the entire vault. GitHub receives the portable
/// configuration and credentials, as in the Bun export helper.
pub fn github_export(data: &Value) -> crate::cli::Result<(Zeroizing<String>, String)> {
    let export = json!({"version":1,"config":data["config"],"credentials":data["credentials"]});
    let key = Zeroizing::new(crypto::random_key());
    let encrypted = encrypted_export(&export, &key);
    Ok((key, encrypted))
}
