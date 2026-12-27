//! Optional native profile hooks. Only these two public fields may reach
//! the dashboard. The host checks lengths and links after running a hook.
use crate::{
    cli::{js_field, js_index, js_label, js_truthy},
    google::text,
};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Description {
    pub account: String,
    pub url: String,
}

impl Description {
    pub const MAX_ACCOUNT: usize = 200;

    pub fn account(account: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            ..Self::default()
        }
    }

    pub fn link(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            ..Self::default()
        }
    }

    pub fn both(account: &str, url: &str) -> Self {
        Self {
            account: account.into(),
            url: url.into(),
        }
    }
}

// Bun drops a description if the hook throws. JSON objects can shadow
// Object.prototype.toString with a non-callable value. Array conversion
// recursively stringifies each element, but ordinary objects stay opaque.
fn can_interpolate(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().all(can_interpolate),
        Value::Object(fields) => !fields.contains_key("toString"),
        _ => true,
    }
}

fn joined(left: &Value, right: &Value, sep: &str) -> Description {
    if !can_interpolate(left) || !can_interpolate(right) {
        return Description::default();
    }
    Description::account(
        [left, right]
            .into_iter()
            .filter(|v| js_truthy(v))
            .map(js_label)
            .collect::<Vec<_>>()
            .join(sep),
    )
}

pub fn chatgpt(c: &Value) -> Description {
    let label = Value::from("API key");
    let account = if c["kind"] == "apiKey" {
        &label
    } else {
        &c["email"]
    };
    joined(account, &c["model"], " · ")
}

pub fn claude(c: &Value) -> Description {
    let account = match text(c, "kind") {
        "account" if !c["email"].is_null() => return joined(&c["email"], &c["model"], " · "),
        "account" => "Claude account",
        "oauth" => "subscription",
        _ => "API key",
    };
    joined(&Value::from(account), &c["model"], " · ")
}

pub fn github(c: &Value) -> Description {
    let name = text(c, "username");
    let mut result = Description::account(name);
    if js_truthy(&c["username"]) && can_interpolate(&c["username"]) {
        result.url = format!(
            "https://github.com/{}",
            crate::services::encode_component(&js_label(&c["username"]))
        );
    }
    result
}

pub fn higgsfield(c: &Value) -> Description {
    // Only the identifier before the delimiter is public.
    let Some((id, _)) = text(c, "key").split_once(':') else {
        return Description::default();
    };
    let units = id.encode_utf16().take(8).collect::<Vec<_>>();
    let suffix = if id.encode_utf16().nth(8).is_some() {
        "…"
    } else {
        ""
    };
    Description::account(format!("key {}{suffix}", String::from_utf16_lossy(&units)))
}

pub fn elastic(c: &Value) -> Description {
    // Object.keys also enumerates imported arrays and strings. Only
    // generate indices up to the dashboard limit, never copy their values.
    let indexed = |count: usize| {
        (0..count.min(Description::MAX_ACCOUNT + 1))
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let account = match c {
        Value::Array(values) => indexed(values.len()),
        Value::String(s) => indexed(s.encode_utf16().take(Description::MAX_ACCOUNT + 1).count()),
        Value::Object(fields) if fields.len() <= Description::MAX_ACCOUNT => {
            let mut keys = fields.keys().map(String::as_str).collect::<Vec<_>>();
            keys.sort_by_key(|key| js_index(key));
            keys.join(" · ")
        }
        _ => String::new(),
    };
    let service = if c["elasticsearch"]["url"].is_null() {
        "kibana"
    } else {
        "elasticsearch"
    };
    Description::both(&account, text(&c[service], "url"))
}

pub fn slack(c: &Value) -> Description {
    if c["type"] == "token" {
        joined(&c["userName"], &c["teamName"], " @ ")
    } else {
        Description::account(text(c, "channelName"))
    }
}

pub fn falco(c: &Value) -> Description {
    if js_truthy(&c["organizationName"]) {
        if !can_interpolate(&c["userEmail"]) || !can_interpolate(&c["organizationName"]) {
            return Description::default();
        }
        Description::account(format!(
            "{} · {}",
            js_field(c, "userEmail"),
            js_label(&c["organizationName"])
        ))
    } else {
        Description::account(text(c, "userEmail"))
    }
}

pub fn recommand(c: &Value) -> Description {
    joined(&c["environment"], &c["teamName"], " · ")
}

pub fn base_url(c: &Value) -> Description {
    Description::link(text(c, "baseUrl"))
}

pub fn fallback(c: &Value, first: &str, second: &str) -> Description {
    Description::account(text(c, if c[first].is_null() { second } else { first }))
}
