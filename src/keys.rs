use crate::{cli::*, store::Store, vault};
use aes_gcm::aead::{OsRng, rand_core::RngCore};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn random<const N: usize>() -> String {
    let mut b = [0; N];
    OsRng.fill_bytes(&mut b);
    B64.encode(b)
}
pub fn origin(url: &str) -> Result<String> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid hub URL"))?;
    let scheme = uri
        .scheme_str()
        .filter(|s| matches!(*s, "http" | "https"))
        .ok_or_else(|| invalid("The hub URL must use http or https"))?;
    let host = uri
        .authority()
        .filter(|a| !a.as_str().contains('@'))
        .ok_or_else(|| invalid("Invalid hub host"))?;
    Ok(format!("{scheme}://{host}"))
}
#[derive(Clone, Copy)]
enum ScopeEdit {
    Rename,
    Prune,
}

// Profile edits update every scoped key in one vault write. Validate all
// lists first so a malformed key cannot leave stale references behind.
fn profile_scopes(config: &mut Value, edit: ScopeEdit) -> Result<Vec<&mut Vec<Value>>> {
    let (method, callback) = match edit {
        ScopeEdit::Rename => ("map", "(ref) => ref === before ? after : ref"),
        ScopeEdit::Prune => ("filter", "(ref) => known.has(ref)"),
    };
    let keys = match config.get_mut("apiKeys") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(keys)) => keys,
        Some(Value::String(s)) if s.is_empty() => return Ok(Vec::new()),
        Some(Value::String(_)) => {
            return Err(js_missing_object(
                None,
                &format!("key.allowedProfiles.{method}"),
            ));
        }
        Some(value) => return Err(js_not_iterable(value)),
    };
    let mut scopes = Vec::new();
    for key in keys {
        if key.is_null() {
            return Err(js_missing_object(Some(key), "key.allowedProfiles"));
        }
        match key.get_mut("allowedProfiles") {
            Some(Value::String(s)) if s == "*" => continue,
            Some(Value::Array(scope)) => scopes.push(scope),
            missing @ (None | Some(Value::Null)) => {
                return Err(js_missing_object(
                    missing.as_deref(),
                    &format!("key.allowedProfiles.{method}"),
                ));
            }
            _ => {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    format!(
                        "key.allowedProfiles.{method} is not a function. (In 'key.allowedProfiles.{method}({callback})', 'key.allowedProfiles.{method}' is undefined)"
                    ),
                ));
            }
        }
    }
    Ok(scopes)
}

pub(crate) fn rename_profile(config: &mut Value, svc: &str, from: &str, to: &str) -> Result<()> {
    let before = format!("{svc}/{from}");
    let after = Value::String(format!("{svc}/{to}"));
    for scope in profile_scopes(config, ScopeEdit::Rename)? {
        let mut seen = std::collections::HashSet::new();
        scope.retain_mut(|reference| {
            if *reference == before {
                *reference = after.clone();
            }
            seen.insert(reference.clone())
        });
    }
    Ok(())
}

fn profile_refs(
    config: &Value,
    entries: fn(&Value) -> Result<&[Value]>,
) -> Result<std::collections::HashSet<String>> {
    let mut known = std::collections::HashSet::new();
    if let Some(profiles) = config["profiles"].as_object() {
        for (svc, list) in profiles {
            for entry in entries(list)? {
                if entry.is_null() {
                    return Err(js_missing_object(Some(entry), "entry.name"));
                }
                known.insert(format!("{svc}/{}", vault::profile_label(entry)));
            }
        }
    }
    Ok(known)
}

pub(crate) fn prune(config: &mut Value) -> Result<()> {
    // Deletion uses the stricter stored-list rules before pruning scopes.
    let known = profile_refs(config, vault::profile_list)?;
    for scope in profile_scopes(config, ScopeEdit::Prune)? {
        scope.retain(|v| v.as_str().is_some_and(|s| known.contains(s)));
    }
    Ok(())
}

fn scope(key: &Value) -> String {
    describe_scope(&view(key))
}

// A device approval already carries a public key view. Display the fields
// the remote hub supplied without applying local vault migration defaults.
pub fn describe_scope(key: &Value) -> String {
    let mut s = if key["allowedProfiles"] == "*" {
        "all profiles".to_owned()
    } else {
        js_join(
            key["allowedProfiles"].as_array().map_or(&[], Vec::as_slice),
            ", ",
        )
    };
    if s.is_empty() {
        s = "no profiles".into();
    }
    if js_truthy(&key["readOnly"]) {
        s.push_str(", read-only");
    }
    if js_truthy(&key["canManageProfiles"]) {
        s.push_str(", can manage profiles");
    }
    if key["requestsPerMinute"].as_f64() != Some(DEFAULT_RATE as f64) {
        let limit = if key.get("requestsPerMinute") == Some(&Value::Null) {
            "unlimited".to_owned()
        } else {
            format!("{}/min", js_field(key, "requestsPerMinute"))
        };
        s.push_str(&format!(", {limit} requests"));
    }
    s
}
const DEFAULT_RATE: u64 = 120;
const MAX_RATE: u64 = 100_000;

// A JSON number may use decimal or exponent notation even for a whole
// count. Only an explicit null or zero turns off the limiter.
pub(crate) fn request_limit(key: &Value) -> u64 {
    match key.get("requestsPerMinute") {
        None => DEFAULT_RATE,
        Some(Value::Null) => 0,
        Some(value) => value
            .as_f64()
            .filter(|n| n.fract() == 0. && *n >= 0.)
            .map_or(DEFAULT_RATE, |n| n as u64),
    }
}

pub fn validate_name(value: &Value) -> Result<&str> {
    value
        .as_str()
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 64)
        .ok_or_else(|| invalid("A key needs a name of 1 to 64 characters"))
}
pub fn flag(field: &str, value: &Value) -> Result<bool> {
    value
        .as_bool()
        .ok_or_else(|| invalid(format!("{field} must be true or false")))
}
fn validate_rate(value: &Value) -> Result<Value> {
    if value.is_null() || value.as_f64() == Some(0.) {
        return Ok(Value::Null);
    }
    let n=value.as_f64().filter(|n|n.fract()==0. && (1.0..=MAX_RATE as f64).contains(n))
        .ok_or_else(||invalid(format!("requestsPerMinute must be a whole number from 1 to {MAX_RATE}, or null for unlimited")))?;
    Ok(json!(n as u64))
}
pub fn hub_url(input: &str) -> Result<String> {
    let parsed = url::Url::parse(input)
        .map_err(|_| invalid("The hub URL must be absolute, e.g. https://vault.example.com"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid("The hub URL must use http or https"));
    }
    Ok(parsed.origin().ascii_serialization())
}
enum Scope {
    All,
    Profiles(Vec<String>),
}
fn parse_scope(scope: &Value) -> Result<Scope> {
    if scope == "*" {
        return Ok(Scope::All);
    }
    scope
        .as_array()
        .filter(|refs| !refs.is_empty())
        .and_then(|refs| {
            refs.iter()
                .map(|r| r.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .map(Scope::Profiles)
        .ok_or_else(|| invalid("allowedProfiles must be \"*\" or a non-empty list of service/name"))
}
fn validate_scope(data: &Value, scope: &Scope) -> Result<Value> {
    let Scope::Profiles(refs) = scope else {
        return Ok(json!("*"));
    };
    vault::check_profile_refs(data)?;
    let known = profile_refs(&data["config"], vault::configured_list)?;
    let mut unknown = vec![];
    let mut unique = vec![];
    for pair in refs.iter().map(String::as_str) {
        if !known.contains(pair) {
            unknown.push(pair);
        } else if !unique.contains(&pair) {
            unique.push(pair);
        }
    }
    if !unknown.is_empty() {
        let suffix = if unknown.len() == 1 { "" } else { "s" };
        return Err(invalid(format!(
            "Unknown profile{suffix}: {}\nSuggestion: Use service/name pairs from `agentio profile list`",
            unknown.join(", ")
        )));
    }
    Ok(json!(unique))
}
pub fn normalize(key: &mut Value) {
    if let Some(fields) = key.as_object_mut()
        && let Some(old) = fields.remove("canAddProfiles")
    {
        fields.entry("canManageProfiles").or_insert(old);
    }
}
/// Never expose the stored secret hash. Older vaults carry a previous
/// spelling for the management grant and may omit the rate entirely.
pub fn view(key: &Value) -> Value {
    let mut out = key.clone();
    normalize(&mut out);
    if let Some(fields) = out.as_object_mut() {
        fields.remove("secretHash");
        fields.entry("canManageProfiles").or_insert(false.into());
        let rate = request_limit(key);
        fields.insert(
            "requestsPerMinute".into(),
            if rate == 0 { Value::Null } else { rate.into() },
        );
    }
    out
}
fn records(data: &mut Value) -> Result<&mut Vec<Value>> {
    let keys = &mut data["config"]["apiKeys"];
    if keys.is_null() {
        *keys = json!([]);
    }
    keys.as_array_mut()
        .ok_or_else(|| config("Invalid API key store"))
}
fn index(data: &Value, id: &str) -> Result<usize> {
    crate::google::items(&data["config"], "apiKeys")
        .iter()
        .position(|k| k["id"] == id)
        .ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!("No key with id {id}\nSuggestion: Run: agentio key list"),
            )
        })
}
fn apply_flags(key: &mut Value, body: &Value, creating: bool) -> Result<()> {
    for field in ["readOnly", "canManageProfiles"] {
        if let Some(v) = body.get(field)
            && !(creating && v.is_null())
        {
            key[field] = flag(field, v)?.into();
        }
    }
    if let Some(rate) = body.get("requestsPerMinute") {
        key["requestsPerMinute"] = validate_rate(rate)?;
    }
    Ok(())
}
// Parse the parts that do not need a vault before prompting for access
// or taking the writer lock. Resolve profile references under that lock.
pub(crate) struct NewKey {
    key: Value,
    url: String,
    scope: Scope,
}
fn prepare_create(body: &Value) -> Result<NewKey> {
    let name = validate_name(&body["name"])?;
    let mut key = json!({"name":name,"readOnly":false,"canManageProfiles":false});
    apply_flags(&mut key, body, true)?;
    let url = hub_url(body["url"].as_str().unwrap_or_default())?;
    let scope = parse_scope(&body["allowedProfiles"])?;
    Ok(NewKey { key, url, scope })
}
impl NewKey {
    // Reject invalid dashboard requests before joining the writer queue.
    // Recheck the scope in insert: a pending edit can rename a profile.
    pub(crate) fn for_hub(data: &Value, body: &Value) -> Result<Self> {
        let new = prepare_create(body)?;
        validate_scope(data, &new.scope)?;
        Ok(new)
    }

    pub(crate) fn set_name(&mut self, value: &Value) -> Result<()> {
        self.key["name"] = validate_name(value)?.into();
        Ok(())
    }
}

/// Replace only a key whose proof was checked under this same vault lock.
pub(crate) fn insert(data: &mut Value, new: NewKey, replaces: Option<&str>) -> Result<Value> {
    let NewKey {
        mut key,
        url,
        scope,
    } = new;
    key["createdAt"] = chrono::Utc::now()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        .into();
    key["allowedProfiles"] = validate_scope(data, &scope)?;
    let keys = records(data)?;
    loop {
        let id = random::<6>();
        if !id.starts_with('-') && !keys.iter().any(|k| k["id"] == id) {
            key["id"] = id.into();
            break;
        }
    }
    let token = issue(&mut key, &url);
    let public = view(&key);
    if let Some(old) = replaces {
        keys.retain(|k| k["id"] != old);
    }
    keys.push(key);
    Ok(json!({"key":public,"token":token}))
}
pub fn update(data: &mut Value, id: &str, body: &Value) -> Result<Value> {
    let i = index(data, id)?;
    let mut key = data["config"]["apiKeys"][i].clone();
    normalize(&mut key);
    if let Some(n) = body.get("name") {
        key["name"] = validate_name(n)?.into();
    }
    if let Some(scope) = body.get("allowedProfiles") {
        // The dashboard sends the scope the owner actually edited. Compare
        // inside the vault write lock, even if this PATCH waited in the queue.
        // Older clients and explicit CLI replacements omit this condition.
        if let Some(expected) = body.get("expectedAllowedProfiles")
            && expected != &key["allowedProfiles"]
        {
            return Err(Error(
                "SCOPE_CHANGED",
                "Access changed elsewhere. Review the current profiles and try again.".into(),
            ));
        }
        key["allowedProfiles"] = validate_scope(data, &parse_scope(scope)?)?;
    }
    apply_flags(&mut key, body, false)?;
    let out = view(&key);
    records(data)?[i] = key;
    Ok(out)
}
pub(crate) fn rotate_at(data: &mut Value, id: &str, url: &str) -> Result<Value> {
    let i = index(data, id)?;
    let key = &mut records(data)?[i];
    normalize(key);
    let token = issue(key, url);
    Ok(json!({"key":view(key),"token":token}))
}
pub fn revoke(data: &mut Value, id: &str) -> Result<()> {
    let i = index(data, id)?;
    records(data)?.remove(i);
    Ok(())
}
fn input(a: &Args) -> Result<Value> {
    let mut body = json!({});
    if let Some(n) = a.get("name") {
        body["name"] = n.into();
    }
    let profiles = a.get("profiles").filter(|s| !s.is_empty());
    if a.has("all") && profiles.is_some() {
        return Err(invalid("--all and --profiles are mutually exclusive"));
    }
    if a.has("all") {
        body["allowedProfiles"] = "*".into();
    } else if let Some(s) = profiles {
        body["allowedProfiles"] = json!(
            s.split(',')
                .map(|s| s.trim_matches(js_space))
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>()
        );
    }
    for (flag, field) in [
        ("read-only", "readOnly"),
        ("can-manage-profiles", "canManageProfiles"),
    ] {
        if a.has(flag) {
            body[field] = true.into();
        }
        if a.has(&format!("no-{flag}")) {
            body[field] = false.into();
        }
    }
    if let Some(rate) = a.get("requests-per-minute") {
        body["requestsPerMinute"] = match rate.trim_matches(js_space).to_ascii_lowercase().as_str()
        {
            "unlimited" | "none" => Value::Null,
            s if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) => {
                json!(s.parse::<u64>().unwrap_or(u64::MAX))
            }
            _ => {
                return Err(invalid(format!(
                    "Invalid --requests-per-minute: {rate}\nSuggestion: Use a whole number, or \"unlimited\""
                )));
            }
        };
    }
    Ok(body)
}
pub fn run(home: std::path::PathBuf, a: &Args, op: &str) -> Result<()> {
    let open = || Store::open(home, a);
    if op == "list" {
        let store = open()?;
        let keys = crate::google::items(&store.data["config"], "apiKeys");
        if keys.is_empty() {
            println!(
                "No API keys. Create one with: agentio key create <name> --url <hub-url> --all"
            );
        }
        for key in keys {
            let used = key["lastUsedAt"]
                .as_str()
                .map(|t| format!("last used {t}"))
                .unwrap_or("never used".into());
            let field = |k: &str| key[k].as_str().unwrap_or_default();
            println!(
                "{}  {}  agio1.…{}  {}  created {}  {used}",
                field("id"),
                field("name"),
                field("hint"),
                scope(key),
                field("createdAt")
            );
        }
        return Ok(());
    }
    let arg = a.arg(0)?;
    let mut body = input(a)?;
    let mut store;
    let result = match op {
        "create" => {
            if body.get("allowedProfiles").is_none() {
                return Err(invalid(
                    "Choose a scope\nSuggestion: Pass --all or --profiles <service/name,...>",
                ));
            }
            body["name"] = arg.into();
            body["url"] = a.get("url").unwrap_or_default().into();
            let new = prepare_create(&body)?;
            store = open()?;
            insert(&mut store.data, new, None)?
        }
        "update" => {
            if body == json!({}) {
                return Err(invalid(
                    "Nothing to update\nSuggestion: Pass at least one option; see --help",
                ));
            }
            store = open()?;
            let updated = update(&mut store.data, arg, &body)?;
            store.save()?;
            println!(
                "Updated \"{}\" ({arg}): {}",
                updated["name"].as_str().unwrap_or_default(),
                scope(&updated)
            );
            return Ok(());
        }
        "rotate" => {
            let url = hub_url(a.get("url").unwrap_or_default())?;
            store = open()?;
            rotate_at(&mut store.data, arg, &url)?
        }
        "revoke" => {
            store = open()?;
            revoke(&mut store.data, arg)?;
            store.save()?;
            println!("Revoked {arg}");
            return Ok(());
        }
        _ => return Err(invalid("Unknown key operation")),
    };
    store.save()?;
    let key = &result["key"];
    eprintln!(
        "Key \"{}\" ({}), {}\nThis token is shown once. Set it on the agent machine as AGENTIO_TOKEN.",
        key["name"].as_str().unwrap_or_default(),
        key["id"].as_str().unwrap_or_default(),
        scope(key)
    );
    println!("{}", result["token"].as_str().unwrap_or_default());
    Ok(())
}

pub(crate) struct TokenParts<'a> {
    pub url: String,
    pub kid: String,
    pub secret: &'a str,
}

// Decode the shared wire format for both the client and the daemon. The
// client checks the destination separately. Only the daemon verifies the
// secret against the selected key, including for device replacements.
pub(crate) fn decode_token(token: &str) -> Option<TokenParts<'_>> {
    let mut parts = token.trim_matches(js_space).split('.');
    if parts.next()? != "agio1" {
        return None;
    }
    let encoded = parts.next()?;
    let secret = parts.next()?;
    if parts.next().is_some() || secret.is_empty() {
        return None;
    }
    let engine = if encoded.ends_with('=') {
        base64::engine::general_purpose::URL_SAFE
    } else {
        B64
    };
    // The hub may add metadata without changing the token version.
    // Keep the original value types for the three required fields.
    use crate::services::fields::Shape::{Keep, Object};
    let raw = engine.decode(encoded).ok()?;
    let meta = Object(&[("v", Keep), ("url", Keep), ("kid", Keep)])
        .read(
            std::str::from_utf8(&raw)
                .ok()?
                .trim_start_matches([' ', '\t', '\r', '\n']),
        )
        .ok()?;
    if meta["v"].as_f64() != Some(1.) {
        return None;
    }
    Some(TokenParts {
        url: meta["url"].as_str()?.to_owned(),
        kid: meta["kid"].as_str()?.to_owned(),
        secret,
    })
}

#[test]
fn token_metadata_requires_numeric_version_and_string_fields() {
    for meta in [
        json!({"v":"1","url":"https://example.test","kid":"key"}),
        json!({"v":true,"url":"https://example.test","kid":"key"}),
        json!({"v":2,"url":"https://example.test","kid":"key"}),
        json!({"v":1,"url":false,"kid":"key"}),
        json!({"v":1,"url":"https://example.test","kid":null}),
    ] {
        let encoded = B64.encode(meta.to_string());
        assert!(decode_token(&format!("agio1.{encoded}.fixture")).is_none());
    }
}

fn issue(k: &mut Value, url: &str) -> String {
    let secret = random::<32>();
    k["secretHash"] = format!("{:x}", Sha256::digest(secret.as_bytes())).into();
    k["hint"] = secret[secret.len() - 4..].into();
    let meta = B64.encode(json!({"v":1,"url":url,"kid":k["id"]}).to_string());
    format!("agio1.{meta}.{secret}")
}

#[test]
fn stored_limits_agree_across_views() {
    for (raw, expected) in [
        ("{}", DEFAULT_RATE),
        (r#"{"requestsPerMinute":120.0}"#, DEFAULT_RATE),
        (r#"{"requestsPerMinute":2.5e1}"#, 25),
        (r#"{"requestsPerMinute":0.0}"#, 0),
        (r#"{"requestsPerMinute":null}"#, 0),
        (r#"{"requestsPerMinute":"bad"}"#, DEFAULT_RATE),
        (r#"{"requestsPerMinute":false}"#, DEFAULT_RATE),
    ] {
        let key: Value = serde_json::from_str(raw).unwrap();
        let public = view(&key);
        assert_eq!(request_limit(&key), expected);
        assert_eq!(request_limit(&public), expected);
        assert_eq!(public["requestsPerMinute"].is_null(), expected == 0);
        assert_eq!(scope(&key), scope(&public));
        assert_eq!(scope(&key).contains("unlimited"), expected == 0);
        assert_eq!(scope(&key).contains(" requests"), expected != DEFAULT_RATE);
    }
}

#[test]
fn stale_scope_prevents_the_entire_key_update() {
    let mut data = json!({"config":{"apiKeys":[{
        "id":"test","name":"before","allowedProfiles":["secrets/demo"],"readOnly":true
    }]}});
    let original = data.clone();
    let mut change = json!({
        "name":"after","allowedProfiles":"*","expectedAllowedProfiles":"*","readOnly":false
    });
    let err = update(&mut data, "test", &change).unwrap_err();
    assert_eq!(err.0, "SCOPE_CHANGED");
    assert_eq!(data, original);
    change["expectedAllowedProfiles"] = json!(["secrets/demo"]);
    let saved = update(&mut data, "test", &change).unwrap();
    assert_eq!(saved["name"], "after");
    assert_eq!(saved["allowedProfiles"], "*");
    assert!(saved.get("expectedAllowedProfiles").is_none());
    update(&mut data, "test", &json!({"allowedProfiles":"*"})).unwrap();
}
