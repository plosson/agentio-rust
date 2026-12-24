//! Keep only public identifiers for an operation. In particular a queued
//! session job must never retain a key record, a request body or a token here.
use super::*;
use std::io::Write;

pub(super) struct Audit {
    json: bool,
    fields: String,
}

fn label(value: &str) -> &str {
    if value.is_empty()
        || value.chars().count() > 128
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        "invalid"
    } else {
        value
    }
}

impl Audit {
    pub fn new(json: bool, key: &Value, action: &str, service: &str, name: &str) -> Self {
        let id = label(key["id"].as_str().unwrap_or_default());
        let owner = label(key["name"].as_str().unwrap_or_default());
        let fields = format!(
            "action={action} key={id} ({owner}) profile={}/{}",
            label(service),
            label(name)
        );
        Self { json, fields }
    }
    pub fn finish<T>(self, result: &Result<T>) {
        self.log(
            match result {
                Ok(_) => "ok",
                Err(e) => e.0,
            },
            None,
        );
    }
    pub fn log(self, outcome: &str, refreshed: Option<bool>) {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let suffix = refreshed
            .map(|v| format!(" refreshed={v}"))
            .unwrap_or_default();
        let line = format!(
            "{now} v1 {} outcome={}{suffix}",
            self.fields,
            outcome.to_ascii_lowercase()
        );
        if self.json {
            let _ = writeln!(std::io::stderr(), "{line}");
        } else {
            let _ = writeln!(std::io::stdout(), "{line}");
        }
    }
}
