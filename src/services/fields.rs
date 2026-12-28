//! Select parts of an already received provider response when unrelated
//! fields exceed the normal JSON decoder's numeric or nesting limits.
use crate::cli::parse_bounded;
use serde_json::{Result, Value, value::RawValue};

pub(crate) type Fields = &'static [(&'static str, Shape)];
pub(crate) enum Shape {
    Keep,
    /// Only a complete, non-null JSON response is required.
    Acknowledgement,
    /// The caller serializes the whole value back to JSON.
    Output,
    /// Values used only for plain-text display, such as Sheets cells.
    Display,
    /// The caller uses only the JavaScript boolean conversion of a field.
    Truthy,
    /// The caller only reads the length of a collection.
    Length,
    Object(Fields),
    Rows(Fields),
}
use Shape::*;

// Inspect a validated token before JSON output conversion turns infinity
// into null. Objects and arrays are truthy regardless of their contents.
pub(crate) fn raw_truthy(item: &RawValue) -> bool {
    match item.get() {
        "null" | "false" | "\"\"" => false,
        number if matches!(number.as_bytes()[0], b'-' | b'0'..=b'9') => {
            number.parse::<f64>().is_ok_and(|n| n != 0.)
        }
        _ => true,
    }
}

impl Shape {
    pub(crate) fn read(&self, raw: &str) -> Result<Value> {
        match self {
            Acknowledgement => {
                let value: &RawValue = serde_json::from_str(raw)?;
                Ok(if value.get() == "null" {
                    Value::Null
                } else {
                    Value::Bool(true)
                })
            }
            Truthy => Ok(Value::Bool(raw_truthy(serde_json::from_str(raw)?))),
            Output => crate::cli::json_for_output(raw),
            Display => crate::cli::JsonDocument::for_display(raw),
            Length if raw.starts_with('[') => {
                let rows: Vec<serde::de::IgnoredAny> = serde_json::from_str(raw)?;
                Ok(serde_json::json!({"length": rows.len()}))
            }
            Length if raw.starts_with('{') => Object(&[("length", Keep)]).read(raw),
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

#[test]
fn length_validates_skipped_replies_and_preserves_non_arrays() {
    use serde_json::json;
    let deep = format!("[{},null,1e400]", "[".repeat(540) + "0" + &"]".repeat(540));
    assert_eq!(Length.read(&deep).unwrap(), json!({"length":3}));
    assert!(Length.read(&format!("{deep}x")).is_err());
    assert!(Length.read("[{},1e400,]").is_err());
    assert_eq!(
        Length.read(r#"{"length":"4","other":1e400}"#).unwrap(),
        json!({"length":"4"})
    );
    assert_eq!(Length.read(r#""A😀""#).unwrap(), json!("A😀"));
    assert_eq!(Output.read("[{},1e400]").unwrap(), json!([{}, null]));
    assert!(Output.read(&deep).is_err());
}

#[test]
fn boolean_fields_validate_the_entire_value() {
    for raw in ["null", "false", "\"\"", "-0", "1e-400"] {
        assert_eq!(Truthy.read(raw).unwrap(), false);
    }
    for raw in ["true", "1e400", "-1e400", "[]", "{}", "\"0\""] {
        assert_eq!(Truthy.read(raw).unwrap(), true);
    }
    for raw in ["[false,]", "{", "0e", "true false"] {
        assert!(Truthy.read(raw).is_err());
    }
}
