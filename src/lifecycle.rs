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
    pub fn due(self, expiry: Option<i64>, missing_is_stale: bool) -> bool {
        self.due_at(
            chrono::Utc::now().timestamp_millis(),
            expiry,
            missing_is_stale,
        )
    }
    fn due_at(self, now: i64, expiry: Option<i64>, missing_is_stale: bool) -> bool {
        self == Self::Forced
            || expiry.map_or(missing_is_stale, |t| {
                t <= now.saturating_add(self.buffer_ms())
            })
    }
}

pub fn supported(svc: &str, data: &Value, extensions: &Value) -> bool {
    extensions["external"][svc]["spec"]["profile"]["refresh"].is_array()
        || data["config"]["mcp"][svc].is_object()
        || crate::plugins::lookup(svc)
            .and_then(|p| p.refresh)
            .is_some()
}

pub fn exchange(
    service: &str,
    name: &str,
    credentials: &Value,
    mcp: bool,
    cat: &Value,
    policy: Refresh,
) -> Result<Option<Value>> {
    let result = if cat["external"][service].is_object() {
        crate::external::refresh(cat, service, credentials, policy)
    } else if let Some(update) = plugins::lookup(service).and_then(|p| p.refresh) {
        update(credentials, policy)
    } else if mcp {
        crate::mcp::refresh(credentials, policy)
    } else {
        return Ok(None);
    };
    result.map_err(|e| match e.0 {
        "TOKEN_EXPIRED" | "AUTH_EXPIRED" => e,
        _ => {
            let reason = e.1.split("\nSuggestion: ").next().unwrap_or_default();
            let message =
                format!("Token refresh failed for {service} profile \"{name}\": {reason}");
            let help =
                format!("Re-authenticate with: agentio {service} profile add --profile {name}");
            Error("TOKEN_EXPIRED", format!("{message}\nSuggestion: {help}"))
        }
    })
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
    if data["credentials"][svc][name] != *old
        || data["config"]["mcp"][svc] != *definition
        || !crate::google::items(&data["config"]["profiles"], svc)
            .iter()
            .any(|e| crate::vault::name(e) == Some(name))
    {
        return Err(Error("API_ERROR", "Profile changed during refresh".into()));
    }
    Ok(())
}

pub fn update(
    store: &mut crate::store::Store,
    service: &str,
    name: &str,
    cat: &Value,
    policy: Refresh,
) -> Result<bool> {
    let current = &store.data["credentials"][service][name];
    let mcp = store.data["config"]["mcp"][service].is_object();
    let Some(next) = exchange(service, name, current, mcp, cat, policy)? else {
        return Ok(false);
    };
    store.data["credentials"][service][name] = next;
    store.save()?;
    Ok(true)
}

#[test]
fn expiry_buffers_and_forced_refresh() {
    use Refresh::*;
    assert!(Local.due_at(42, Some(300_042), false));
    assert!(!Local.due_at(42, Some(300_043), true));
    assert!(Hub.due_at(42, Some(300_043), true));
    assert!(!Hub.due_at(42, None, false));
    assert!(Hub.due_at(42, None, true));
    assert!(Forced.due_at(42, None, false));
    assert!(Forced.due_at(42, Some(i64::MAX), false));
}
