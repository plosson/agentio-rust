//! Recover receipts from the original response. A write may already have
//! committed, so decoding must never issue a second request.
use crate::cli::parse_bounded;
use serde_json::{Result, Value, value::RawValue};

type Fields = &'static [(&'static str, Shape)];
enum Shape {
    Keep,
    Object(Fields),
    Rows(Fields),
}
use Shape::*;

const PATH: Fields = &[("path_display", Keep), ("path_lower", Keep)];
const ENTRY: Fields = &[
    (".tag", Keep),
    ("id", Keep),
    ("name", Keep),
    ("path_display", Keep),
    ("path_lower", Keep),
    ("size", Keep),
    ("server_modified", Keep),
    ("rev", Keep),
    ("content_hash", Keep),
];
const ACCOUNT: Fields = &[
    ("account_id", Keep),
    ("email", Keep),
    ("email_verified", Keep),
    ("country", Keep),
    ("name", Object(&[("display_name", Keep)])),
    ("account_type", Object(&[(".tag", Keep)])),
];

impl Shape {
    fn read(&self, raw: &str) -> Result<Value> {
        match self {
            Object(fields) if raw.starts_with('{') => {
                // RawValue validates skipped values too. Resolve duplicate
                // names before decoding so the last occurrence wins.
                let map: std::collections::HashMap<String, &RawValue> = serde_json::from_str(raw)?;
                let mut out = serde_json::json!({});
                for (key, shape) in *fields {
                    if let Some(value) = map.get(*key) {
                        out[*key] = shape.read(value.get())?;
                    }
                }
                Ok(out)
            }
            Rows(fields) if raw.starts_with('[') => {
                let rows: Vec<&RawValue> = serde_json::from_str(raw)?;
                rows.into_iter()
                    .map(|row| Object(fields).read(row.get()))
                    .collect::<Result<Vec<_>>>()
                    .map(Value::Array)
            }
            // Preserve explicit nulls, non-object rows and wrong types for
            // the same validation and diagnostics as an ordinary response.
            _ => parse_bounded(raw.as_bytes()),
        }
    }
}

fn recover(raw: &str, fields: Fields, original: serde_json::Error) -> Result<Value> {
    let text = raw.trim_start_matches([' ', '\n', '\r', '\t']);
    if !text.starts_with('{') {
        return Err(original);
    }
    Object(fields).read(text).map_err(|_| original)
}

pub(super) fn error(raw: &str) -> Result<Value> {
    parse_bounded(raw.as_bytes()).or_else(|e| recover(raw, &[("error_summary", Keep)], e))
}

pub(super) fn decode(op: &str, raw: &str) -> Result<Value> {
    parse_bounded(raw.as_bytes()).or_else(|e| {
        let fields: Fields = match op {
            "users/get_current_account" => ACCOUNT,
            "files/get_metadata" => ENTRY,
            "files/list_folder" | "files/list_folder/continue" => &[
                ("entries", Rows(ENTRY)),
                ("has_more", Keep),
                ("cursor", Keep),
            ],
            "files/search_v2" => &[(
                "matches",
                Rows(&[("metadata", Object(&[("metadata", Object(ENTRY))]))]),
            )],
            "files/create_folder_v2" | "files/move_v2" | "files/copy_v2" | "files/delete_v2" => {
                &[("metadata", Object(PATH))]
            }
            "files/upload" | "files/upload_session/finish" => &[
                ("id", Keep),
                ("path_display", Keep),
                ("size", Keep),
                ("rev", Keep),
            ],
            "files/upload_session/start" => &[("session_id", Keep)],
            "files/upload_session/append_v2" => &[],
            "files/get_temporary_link" => &[
                ("link", Keep),
                ("metadata", Object(&[("path_display", Keep)])),
            ],
            "sharing/create_shared_link_with_settings" => &[("url", Keep)],
            "sharing/list_shared_links" => &[("links", Rows(&[("url", Keep)]))],
            _ => return Err(e),
        };
        recover(raw, fields, e)
    })
}

#[test]
fn receipts_require_complete_json_and_decodable_paths() {
    let op = "files/move_v2";
    let receipt = r#" {"metadata":{"extra":1e400,"path_display":"/done"}} "#;
    assert_eq!(
        decode(op, receipt).unwrap()["metadata"]["path_display"],
        "/done"
    );
    assert!(decode(op, &format!("{receipt} false")).is_err());
    assert!(decode(op, r#"{"metadata":{"path_lower":"ok"},"extra":[1e400,]}"#).is_err());
    assert!(decode(op, r#"{"metadata":{"path_display":1e400}}"#).is_err());
    assert!(decode(op, r#"{"metadata":1e400,"metadata":null}"#).unwrap()["metadata"].is_null());
}

#[test]
fn recovery_keeps_null_rows_and_rejects_unreadable_cursors() {
    let page = "files/list_folder";
    let data = decode(
        page,
        r#"{"entries":[null,{"extra":1e400}],"has_more":true}"#,
    )
    .unwrap();
    assert!(super::page_items(&data, false).is_err());
    assert!(decode(page, r#"{"entries":[],"has_more":true,"cursor":1e400}"#).is_err());
}
