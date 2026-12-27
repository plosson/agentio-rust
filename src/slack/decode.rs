//! Slack uses null and absent lists for empty results. A malformed list
//! must stop pagination before the caller acts on a partial result.
use super::*;
use chrono::{DateTime, Utc};

// Keep error details on every write. Slack often echoes the entire posted
// message or channel, even when the caller only consumes a timestamp or ID.
fn receipt(method: &str) -> Option<crate::services::fields::Fields> {
    use crate::services::fields::Shape::{Keep, Object};
    Some(match method {
        "chat.postMessage" => &[
            ("ok", Keep),
            ("error", Keep),
            ("needed", Keep),
            ("channel", Keep),
            ("ts", Keep),
        ],
        "conversations.open" => &[
            ("ok", Keep),
            ("error", Keep),
            ("needed", Keep),
            ("channel", Object(&[("id", Keep)])),
        ],
        "conversations.create" | "conversations.rename" => &[
            ("ok", Keep),
            ("error", Keep),
            ("needed", Keep),
            (
                "channel",
                Object(&[
                    ("id", Keep),
                    ("name", Keep),
                    ("is_private", Keep),
                    ("is_archived", Keep),
                    ("is_member", Keep),
                    ("topic", Object(&[("value", Keep)])),
                    ("purpose", Object(&[("value", Keep)])),
                    ("num_members", Keep),
                    ("created", Keep),
                ]),
            ),
        ],
        "canvases.create" | "conversations.canvases.create" => &[
            ("ok", Keep),
            ("error", Keep),
            ("needed", Keep),
            ("canvas_id", Keep),
        ],
        "canvases.edit"
        | "canvases.delete"
        | "canvases.access.set"
        | "canvases.access.delete"
        | "conversations.setTopic"
        | "conversations.setPurpose"
        | "conversations.archive"
        | "conversations.unarchive"
        | "conversations.leave"
        | "conversations.invite"
        | "conversations.kick" => &[("ok", Keep), ("error", Keep), ("needed", Keep)],
        _ => return None,
    })
}

pub(super) fn response(body: &mut ureq::Body, method: &str, status: u16) -> Option<Value> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    if !matches!(status, 204 | 205 | 304)
        && let Some(fields) = receipt(method)
    {
        return crate::services::response::receipt(body, LIMIT, "Slack", fields);
    }
    let bytes = body.with_config().limit(LIMIT).read_to_vec().ok()?;
    // Bun fetch parses a zero-length HTTP body as null. No-content
    // responses have no body reader, so JSON parsing fails instead.
    if bytes.is_empty() && !matches!(status, 204 | 205 | 304) {
        return Some(Value::Null);
    }
    crate::cli::parse_bounded(crate::services::fetch_text(&bytes).as_bytes()).ok()
}

// Only absent and null results prevent property access in the Slack
// client. Check before dispatching any dependent operation.
pub(super) fn required<'a>(value: Option<&'a Value>, expression: &str) -> Result<&'a Value> {
    value
        .filter(|v| !v.is_null())
        .ok_or_else(|| js_missing_object(value, expression))
}

pub(super) fn lowercase(value: &Value, expression: &str) -> Result<String> {
    value.as_str().map(str::to_lowercase).ok_or_else(|| {
        Error(
            "UNKNOWN_ERROR",
            format!(
                "{expression} is not a function. (In '{expression}()', '{expression}' is undefined)"
            ),
        )
    })
}

fn millis(value: &Value) -> Option<i64> {
    let ms = provider_number(value) * 1000.;
    (ms.abs() <= dates::DATE_LIMIT_MS as f64).then_some(ms as i64)
}

pub(super) fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(millis(value)?)
}

pub(super) fn iso(t: DateTime<Utc>) -> String {
    dates::iso_millis(t.timestamp_millis()).expect("chrono dates fit the JavaScript date range")
}

pub(super) fn timestamp_iso(raw: &Value) -> Result<String> {
    millis(raw)
        .and_then(dates::iso_millis)
        .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))
}

pub(super) fn optional_date(raw: &Value) -> Result<Option<String>> {
    js_truthy(raw).then(|| timestamp_iso(raw)).transpose()
}

// Both files.list and search.messages report the total anew on each page.
// Slack caps these 100-item pages at 10,000 results.
pub(super) const MAX_PAGES: u64 = 100;
pub(super) fn page_count(data: &Value) -> (u64, bool) {
    let count = provider_number(&data["paging"]["pages"]);
    // The first page has already been fetched when the total is absent.
    ((count as u64).clamp(1, MAX_PAGES), count > MAX_PAGES as f64)
}

pub(super) enum List {
    Users,
    Channels,
    Conversations,
    History,
    Replies,
    Files,
    Canvases,
    Tabs,
}

impl List {
    pub(super) fn read(self, value: &Value) -> Result<&[Value]> {
        let (field, method, callback, access) = match self {
            Self::Users => ("data.members", "map", "toUser", "raw.profile"),
            Self::Channels => ("data.channels", "map", "toChannel", "raw.id"),
            Self::Conversations => ("data.channels", "map", "toConversation", "raw.is_im"),
            Self::History => (
                "data.messages",
                "map",
                r#"(m) => toMessage(m, "history")"#,
                "raw.ts",
            ),
            Self::Replies => (
                "data.messages",
                "filter",
                "(m) => m.ts !== threadTs",
                "m.ts",
            ),
            Self::Files => ("raw.files", "filter", "(f) => !!f.id", "f.id"),
            Self::Tabs => (
                "properties?.tabs",
                "filter",
                r#"(t) => t.type === "canvas""#,
                "t.type",
            ),
            Self::Canvases => (
                "data.files",
                "filter",
                "(f) => f.filetype === CANVAS_FILETYPE",
                "f.filetype",
            ),
        };
        match value {
            Value::Null => Ok(&[]),
            Value::Array(rows) => non_null(rows, access),
            _ => {
                let call = format!("({field} ?? []).{method}");
                Err(Error(
                    "UNKNOWN_ERROR",
                    format!(
                        "{call} is not a function. (In '{call}({callback})', '{call}' is undefined)"
                    ),
                ))
            }
        }
    }
}

fn non_null<'a>(rows: &'a [Value], access: &str) -> Result<&'a [Value]> {
    if rows.iter().any(Value::is_null) {
        return Err(Error(
            "UNKNOWN_ERROR",
            format!("null is not an object (evaluating '{access}')"),
        ));
    }
    Ok(rows)
}

pub(super) fn matches(value: &Value) -> Result<&[Value]> {
    match value {
        Value::Array(rows) => non_null(rows, "raw.channel"),
        // A string iterates over characters, none of which have a channel.
        Value::Null | Value::String(_) => Ok(&[]),
        Value::Object(_) => Err(Error("UNKNOWN_ERROR", "{} is not iterable".into())),
        _ => Err(Error("UNKNOWN_ERROR", format!("{value} is not iterable"))),
    }
}
