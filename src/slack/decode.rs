//! Slack uses null and absent lists for empty results. A malformed list
//! must stop pagination before the caller acts on a partial result.
use super::*;
use crate::services::fields::{
    Fields,
    Shape::{Keep, Object, Rows},
};
use chrono::{DateTime, Utc};

// Keep error details on every write. Slack often echoes the entire posted
// message or channel, even when the caller only consumes a timestamp or ID.
fn receipt(method: &str) -> Option<crate::services::fields::Fields> {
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

// Slack uses files.info for both downloadable attachments and canvases.
// Keep canvas-only metadata out of attachments and fetch the download
// URL only for commands that need the canvas body.
macro_rules! canvas_fields {
    ($($extra:expr),*) => {
        &[
            ("id", Keep),
            ("name", Keep),
            ("title", Keep),
            ("filetype", Keep),
            ("permalink", Keep),
            ("user", Keep),
            ("created", Keep),
            ("updated", Keep),
            ("linked_channel_id", Keep),
            $($extra),*
        ]
    };
}

macro_rules! fields {
    ($($entry:expr),+ $(,)?) => {
        &[("ok", Keep), ("error", Keep), ("needed", Keep), $($entry),+]
    };
}

// Each caller of auth.test uses a different part of the workspace identity.
pub(super) const SETUP: Fields = fields!(("user", Keep), ("team", Keep), ("team_id", Keep));
pub(super) const STATUS: Fields = fields!(("user", Keep), ("team", Keep));
pub(super) const OWNER: Fields = fields!(("user_id", Keep));
pub(super) const DIRECTORY: Fields = fields!(("user_id", Keep), ("team_id", Keep), ("url", Keep));

pub(super) fn canvas_info(with_body: bool) -> Fields {
    const DETAILS: Fields = canvas_fields!();
    const CONTENT: Fields = canvas_fields!(("url_private_download", Keep));
    if with_body {
        fields!(("file", Object(CONTENT)))
    } else {
        fields!(("file", Object(DETAILS)))
    }
}

// Read responses can include message blocks, user custom fields and sharing
// details. Include every pagination field so recovery cannot silently end an export.
pub(super) fn read_fields(method: &str) -> Option<Fields> {
    const FILE: Fields = &[
        ("id", Keep),
        ("name", Keep),
        ("title", Keep),
        ("mode", Keep),
        ("size", Keep),
        ("mimetype", Keep),
        ("url_private_download", Keep),
        ("permalink", Keep),
    ];
    const MESSAGE: Fields = &[
        ("ts", Keep),
        ("text", Keep),
        ("user", Keep),
        ("username", Keep),
        ("bot_profile", Object(&[("name", Keep)])),
        ("thread_ts", Keep),
        ("reply_count", Keep),
        ("permalink", Keep),
        ("files", Rows(FILE)),
        ("channel", Object(&[("id", Keep)])),
    ];
    const USER: Fields = &[
        ("id", Keep),
        ("name", Keep),
        ("real_name", Keep),
        ("is_admin", Keep),
        ("is_owner", Keep),
        ("is_bot", Keep),
        ("is_restricted", Keep),
        ("deleted", Keep),
        (
            "profile",
            Object(&[
                ("real_name", Keep),
                ("display_name", Keep),
                ("email", Keep),
                ("title", Keep),
            ]),
        ),
    ];
    const CHANNEL: Fields = &[
        ("id", Keep),
        ("name", Keep),
        ("is_private", Keep),
        ("is_archived", Keep),
        ("is_member", Keep),
        ("num_members", Keep),
        ("created", Keep),
        ("topic", Object(&[("value", Keep)])),
        ("purpose", Object(&[("value", Keep)])),
        (
            "properties",
            Object(&[
                ("canvas", Object(&[("file_id", Keep)])),
                (
                    "tabs",
                    Rows(&[("type", Keep), ("data", Object(&[("file_id", Keep)]))]),
                ),
            ]),
        ),
    ];
    const CURSOR: Fields = &[("next_cursor", Keep)];
    const PAGING: Fields = &[("pages", Keep)];
    Some(match method {
        "files.info" => fields!(("file", Object(FILE))),
        "files.list" => fields!(
            ("files", Rows(canvas_fields!())),
            ("paging", Object(PAGING))
        ),
        "users.info" | "users.lookupByEmail" => fields!(("user", Object(USER))),
        "users.list" => fields!(
            ("members", Rows(USER)),
            ("response_metadata", Object(CURSOR))
        ),
        "users.conversations" => fields!(
            (
                "channels",
                Rows(&[
                    ("id", Keep),
                    ("name", Keep),
                    ("user", Keep),
                    ("is_im", Keep),
                    ("is_mpim", Keep),
                    ("is_private", Keep),
                ])
            ),
            ("response_metadata", Object(CURSOR))
        ),
        "conversations.list" => fields!(
            ("channels", Rows(CHANNEL)),
            ("response_metadata", Object(CURSOR))
        ),
        "conversations.info" => fields!(("channel", Object(CHANNEL))),
        "conversations.members" => {
            fields!(("members", Keep), ("response_metadata", Object(CURSOR)))
        }
        "conversations.history" | "conversations.replies" => fields!(
            ("messages", Rows(MESSAGE)),
            ("response_metadata", Object(CURSOR))
        ),
        "search.messages" => fields!((
            "messages",
            Object(&[("matches", Rows(MESSAGE)), ("paging", Object(PAGING))])
        )),
        _ => return None,
    })
}

pub(super) fn response(
    body: &mut ureq::Body,
    method: &str,
    status: u16,
    fields: Option<Fields>,
) -> Option<Value> {
    const LIMIT: u64 = 32 * 1024 * 1024;
    let write = receipt(method);
    let fields = write.or(fields);
    let bytes = match fields {
        Some(fields) => crate::services::response::read_fields(body, LIMIT, "Slack", fields),
        None => crate::services::response_bytes(body, LIMIT, "Slack"),
    }
    .ok()?;
    // Bun fetch parses a zero-length HTTP body as null. No-content
    // responses have no body reader, so JSON parsing fails instead.
    if bytes.is_empty() && !matches!(status, 204 | 205 | 304) {
        return Some(Value::Null);
    }
    let raw = crate::services::fetch_text(&bytes);
    if write.is_none()
        && let Ok(value) = crate::cli::parse_bounded(raw.as_bytes())
    {
        return Some(value);
    }
    let raw = raw.trim_start_matches([' ', '\t', '\r', '\n']);
    Object(fields?).read(raw).ok().or_else(|| rejection(raw))
}

// A rejection can echo an unusable channel, timestamp or file. Validate the
// complete document but only decode the strings consumed by errorFor in Bun.
// As in JSON.parse, the last occurrence of a duplicate field wins.
fn rejection(raw: &str) -> Option<Value> {
    use serde_json::value::RawValue;
    let fields: std::collections::HashMap<String, &RawValue> = serde_json::from_str(raw).ok()?;
    if fields.get("ok").is_some_and(|value| value.get() == "true") {
        return None;
    }
    let mut result = json!({"ok":false});
    for key in ["error", "needed"] {
        if let Some(value) = fields.get(key)
            && value.get().starts_with('"')
        {
            result[key] = crate::cli::JsonDocument::for_display(value.get()).ok()?;
        }
    }
    Some(result)
}

#[test]
fn rejected_writes_require_a_complete_unsuccessful_response() {
    let decode = |raw: &str| {
        let mut body = ureq::Body::builder().data(raw.as_bytes().to_vec());
        response(&mut body, "chat.postMessage", 200, None)
    };
    let raw = r#"{"ok":true,"ok":false,"ts":1e400,"error":"missing_scope","needed":"chat:write"}"#;
    assert_eq!(
        decode(raw).unwrap(),
        json!({"ok":false,"error":"missing_scope","needed":"chat:write"})
    );
    assert!(decode(&raw.replace("true,\"ok\":false", "false,\"ok\":true")).is_none());
    assert!(decode(&format!("{raw} trailing")).is_none());
    assert!(decode(&raw[..raw.len() - 1]).is_none());
}

#[test]
fn history_recovery_validates_every_page_before_use() {
    let decode = |raw: &str| {
        let mut body = ureq::Body::builder().data(raw.as_bytes().to_vec());
        let method = "conversations.history";
        response(&mut body, method, 200, read_fields(method))
    };
    let page = r#"{"ok":true,"messages":[{"ts":"7","blocks":[1e400],
        "files":[{"id":"F000001","extra":"\udfff"}]}],
        "response_metadata":{"next_cursor":"stale","next_cursor":"next","extra":1e400}}"#;
    let data = decode(page).unwrap();
    assert_eq!(data["messages"][0]["files"][0], json!({"id":"F000001"}));
    assert_eq!(data["response_metadata"]["next_cursor"], "next");
    assert!(decode(&format!("{page} trailing")).is_none());
    assert!(decode(&page.replace("[1e400]", "[1e400,]")).is_none());
    assert!(decode(&page[..page.len() - 1]).is_none());
    // Invalid success data cannot be recovered as a blank page. On a
    // rejection, Slack's error takes precedence over the same payload.
    assert!(decode(r#"{"ok":true,"messages":[{"ts":1e400}]}"#).is_none());
    let rejected = decode(r#"{"ok":false,"messages":[{"ts":1e400}],"error":"token_revoked"}"#);
    assert_eq!(rejected.unwrap(), json!({"ok":false,"error":"token_revoked"}));
    // A bad collection must still fail validation instead of looking empty.
    let bad = decode(&page.replace(r#""files":["#, r#""files":[null,"#)).unwrap();
    assert!(List::Files.read(&bad["messages"][0]["files"]).is_err());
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
