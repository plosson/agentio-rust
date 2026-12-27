//! Shared refresh policy. Only the vault holder may perform an exchange.
//! The caller owns persistence and the vault lock or compare-and-swap check.
use crate::{cli::*, plugins};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Local,
    Hub,
    Forced,
}

impl Refresh {
    pub fn buffer_ms(self) -> i64 {
        match self {
            Self::Hub => 600_000,
            Self::Local | Self::Forced => 300_000,
        }
    }
    pub fn due(self, expiry: Option<&Value>, missing_is_stale: bool) -> bool {
        self.due_at(
            chrono::Utc::now().timestamp_millis(),
            expiry,
            missing_is_stale,
        )
    }
    fn due_at(self, now: i64, expiry: Option<&Value>, missing_is_stale: bool) -> bool {
        self == Self::Forced
            || expiry.map_or(missing_is_stale, |value| {
                expired(value, now.saturating_add(self.buffer_ms()))
            })
    }
}

// Bun compares the stored value numerically. A missing field has a
// provider-specific default, whereas explicit null is the epoch.
pub(crate) fn expired(value: &Value, deadline: i64) -> bool {
    numeric_value(value).is_some_and(|ms| ms <= deadline as f64)
}

/// OAuth providers report lifetimes in seconds. Bun stores Date.now() plus
/// the numeric lifetime in milliseconds. An omitted or malformed lifetime
/// becomes JSON null, so a later lookup treats the grant as stale.
pub(crate) fn token_expiry(response: &Value) -> Value {
    expiry_from_seconds(
        chrono::Utc::now().timestamp_millis(),
        response.get("expires_in"),
    )
}

/// A provider rotating both tokens uses the same issuance time for the pair.
pub(crate) fn expiry_from_seconds(issued: i64, lifetime: Option<&Value>) -> Value {
    let Some(seconds) = lifetime.and_then(numeric_value) else {
        return Value::Null;
    };
    expiry_millis(issued as f64 + seconds * 1000.0)
}

/// Preserve sub-millisecond expirations from fractional OAuth lifetimes
/// and token claims while encoding whole timestamps as JSON integers.
pub(crate) fn expiry_millis(ms: f64) -> Value {
    if ms.fract() == 0. && ms.abs() <= 9_007_199_254_740_991. {
        Value::from(ms as i64)
    } else {
        Value::from(ms)
    }
}

// Keep the original credentials untouched for the provider and the vault.
pub(crate) use crate::cli::js_object_fields as credential_fields;

/// A stored profile may outlive its plugin. Keep that case distinct from
/// installed profiles with static credentials, including during hub reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProfileKind {
    Unregistered,
    Static,
    Refreshable,
}

pub(crate) fn profile_kind(svc: &str, data: &Value, cat: &Value) -> ProfileKind {
    let refreshable = if let Some(plugin) = plugins::lookup(svc) {
        plugin.refresh.is_some()
    } else if let Some(profile) = cat["external"][svc]["spec"]["profile"].as_object() {
        profile.get("refresh").is_some_and(Value::is_array)
    } else if crate::mcp::registered(svc, &data["config"]["mcp"][svc], cat) {
        true
    } else {
        return ProfileKind::Unregistered;
    };
    if refreshable {
        ProfileKind::Refreshable
    } else {
        ProfileKind::Static
    }
}

pub fn supported(svc: &str, data: &Value, extensions: &Value) -> bool {
    profile_kind(svc, data, extensions) == ProfileKind::Refreshable
}

pub fn exchange(
    service: &str,
    name: &str,
    credentials: &Value,
    definition: &Value,
    cat: &Value,
    policy: Refresh,
) -> Result<Option<Value>> {
    if cat["external"][service].is_object() {
        return crate::external::refresh(cat, service, name, credentials, policy);
    }
    let result = if let Some(update) = plugins::lookup(service).and_then(|p| p.refresh) {
        update(credentials, policy)
    } else if crate::mcp::registered(service, definition, cat) {
        crate::mcp::refresh(credentials, policy, crate::google::text(definition, "url"))
    } else {
        return Ok(None);
    };
    result.map_err(|e| exchange_failure(service, name, e))
}

/// Only errors from a refresh attempt indicate a failed token exchange.
/// Eligibility and expiry checks may report unrelated configuration errors.
pub(crate) fn exchange_failure(service: &str, name: &str, error: Error) -> Error {
    if matches!(error.0, "TOKEN_EXPIRED" | "AUTH_EXPIRED") {
        return error;
    }
    let reason = error.message();
    let message = format!("Token refresh failed for {service} profile \"{name}\": {reason}");
    let help = format!("Re-authenticate with: agentio {service} profile add --profile {name}");
    Error("TOKEN_EXPIRED", format!("{message}\nSuggestion: {help}"))
}

/// Only commit an exchange if it still belongs to the same configured
/// profile and server. An owner may have replaced either while we waited.
pub fn ensure_current(
    data: &Value,
    svc: &str,
    name: &str,
    old: &Value,
    definition: &Value,
) -> Result<()> {
    ensure_selected(data, svc, name, Some(&Value::from(name)), old, definition)
}

// The credential map uses JS property keys, while an imported profile's
// identity is its original JSON name. Check both across an unlocked exchange.
pub(crate) fn ensure_selected(
    data: &Value,
    svc: &str,
    name: &str,
    selected: Option<&Value>,
    old: &Value,
    definition: &Value,
) -> Result<()> {
    if data["credentials"][svc][name] != *old
        || data["config"]["mcp"][svc] != *definition
        || !crate::google::items(&data["config"]["profiles"], svc)
            .iter()
            .any(|e| crate::vault::name_value(e) == selected)
    {
        return Err(Error("API_ERROR", "Profile changed during refresh".into()));
    }
    Ok(())
}

// A rotating token must not be exchanged twice. Never wait for this
// per-profile lock while holding the writer lock needed by its owner.
pub(crate) fn profile_lock(
    home: &std::path::Path,
    service: &str,
    name: &str,
) -> Result<std::fs::File> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let dir = home.join("refresh-locks");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;
    let key = Sha256::digest(serde_json::to_vec(&(service, name)).unwrap());
    Ok(std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .mode(0o600)
        .write(true)
        .open(dir.join(format!("{key:x}")))?)
}

pub fn update(
    store: &mut crate::store::Store,
    service: &str,
    name: &str,
    cat: &Value,
    policy: Refresh,
) -> Result<bool> {
    update_selected(store, service, name, Some(&Value::from(name)), cat, policy)
}

pub(crate) fn update_selected(
    store: &mut crate::store::Store,
    service: &str,
    name: &str,
    selected: Option<&Value>,
    cat: &Value,
    policy: Refresh,
) -> Result<bool> {
    use std::fs::TryLockError;
    if !supported(service, &store.data, cat) {
        return Ok(false);
    }
    let definition = store.data["config"]["mcp"][service].clone();
    let lock = profile_lock(&store.home, service, name)?;
    let replaced = match lock.try_lock() {
        Ok(()) => false,
        Err(TryLockError::Error(e)) => return Err(e.into()),
        Err(TryLockError::WouldBlock) => {
            let prior = store.data["credentials"][service][name].clone();
            store.outside_lock(|| Ok(lock.lock()?))?;
            let current = &store.data["credentials"][service][name];
            ensure_selected(&store.data, service, name, selected, current, &definition)?;
            if !crate::vault::credential_present(current) {
                return Err(plugins::no_credentials(service, name));
            }
            *current != prior
        }
    };
    // A replacement may itself be near expiry. Check its lifetime under
    // the same lock, but never force a refresh for a different grant.
    let policy = if replaced && policy == Refresh::Forced {
        Refresh::Local
    } else {
        policy
    };
    let old = store.data["credentials"][service][name].clone();
    if !crate::vault::credential_present(&old) {
        return Err(plugins::no_credentials(service, name));
    }
    let next = store.outside_lock(|| exchange(service, name, &old, &definition, cat, policy))?;
    ensure_selected(&store.data, service, name, selected, &old, &definition)?;
    // Status must validate the latest credentials even when another
    // caller completed the only exchange needed.
    let Some(next) = next else {
        return Ok(replaced);
    };
    store.data["credentials"][service][name] = next;
    store.save()?;
    Ok(true)
}

pub fn read_only(data: &Value, svc: &str, name: &str) -> Result<bool> {
    crate::google::items(&data["config"]["profiles"], svc)
        .iter()
        .find(|entry| crate::vault::name(entry) == Some(name))
        .map(|entry| entry["readOnly"] == true)
        .ok_or_else(|| crate::profiles::missing(svc, name))
}

#[test]
fn expiry_buffers_and_forced_refresh() {
    use Refresh::*;
    use serde_json::json;
    assert!(Local.due_at(42, Some(&json!("300042")), false));
    assert!(Local.due_at(42, Some(&json!([])), false));
    assert!(Local.due_at(42, Some(&json!([["300042"]])), false));
    assert!(!Local.due_at(42, Some(&json!([1, 2])), true));
    assert_eq!(
        expiry_from_seconds(42, Some(&json!("0.0625"))),
        json!(104.5)
    );
    assert!(!Local.due_at(42, Some(&json!(300042.1)), true));
    assert!(Hub.due_at(42, Some(&Value::Null), false));
    assert!(!Hub.due_at(42, Some(&json!("bad")), true));
    assert!(Forced.due_at(42, Some(&json!("bad")), false));
    assert!(Local.due_at(42, Some(&json!(300_042)), false));
    assert!(!Local.due_at(42, Some(&json!(300_043)), true));
    assert!(Hub.due_at(42, Some(&json!(300_043)), true));
    assert!(!Hub.due_at(42, None, false));
    assert!(Hub.due_at(42, None, true));
    assert!(Forced.due_at(42, None, false));
    assert!(Forced.due_at(42, Some(&json!(i64::MAX)), false));
}
