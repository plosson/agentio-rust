//! Slack uses null and absent lists for empty results. A malformed list
//! must stop pagination before the caller acts on a partial result.
use super::*;
use chrono::{DateTime, SecondsFormat, Utc};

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

pub(super) fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    let ms = provider_number(value) * 1000.;
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    DateTime::from_timestamp_millis(ms as i64)
}

pub(super) fn iso(t: DateTime<Utc>) -> String {
    use chrono::Datelike;
    if (0..=9999).contains(&t.year()) {
        t.to_rfc3339_opts(SecondsFormat::Millis, true)
    } else {
        format!("{:+07}{}", t.year(), t.format("-%m-%dT%H:%M:%S%.3fZ"))
    }
}
pub(super) fn optional_date(raw: &Value) -> Result<Option<String>> {
    if !js_truthy(raw) {
        return Ok(None);
    }
    timestamp(raw)
        .map(iso)
        .map(Some)
        .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))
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
