// Bun exposes the failing property or callback in SDK response errors.
// Keep these as provider failures so the caller adds its operation context.
use super::*;

pub(super) fn present(row: &Value, expression: &str) -> Result<()> {
    if row.is_null() {
        let Error(_, message) = js_missing_object(Some(row), expression);
        return Err(Error("API_ERROR", message));
    }
    Ok(())
}

pub(super) fn invalid_method(method: &str, callback: &str) -> Error {
    Error(
        "API_ERROR",
        format!("{method} is not a function. (In '{method}({callback})', '{method}' is undefined)"),
    )
}

// JS optional chaining skips only null and undefined. Other SDK calls
// explicitly default every falsy value to an empty array before mapping.
pub(super) fn optional<'a>(
    value: &'a Value,
    expression: &str,
    callback: &str,
) -> Result<&'a [Value]> {
    if value.is_null() {
        return Ok(&[]);
    }
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid_method(&format!("{expression}?.map"), callback))
}

pub(super) fn rows<'a>(
    data: &'a Value,
    key: &str,
    expression: &str,
    callback: &str,
) -> Result<&'a [Value]> {
    present(data, expression)?;
    let value = &data[key];
    if !js_truthy(value) {
        return Ok(&[]);
    }
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid_method(&format!("({expression} || []).map"), callback))
}

// Both previews slice the original value before interpolating it. String
// offsets count UTF-16 code units, while arrays count elements.
pub(super) fn preview(value: &Value, limit: usize, expression: &str) -> Result<String> {
    let (mut text, truncated) = match value {
        Value::String(s) => {
            let mut units = s.encode_utf16();
            let prefix = units.by_ref().take(limit).collect::<Vec<_>>();
            (String::from_utf16_lossy(&prefix), units.next().is_some())
        }
        Value::Array(values) => (
            js_join(&values[..values.len().min(limit)], ","),
            values.len() > limit,
        ),
        _ if numeric_value(&value["length"]).is_some_and(|n| n > limit as f64) => {
            let err = invalid_method(&format!("{expression}.slice"), &format!("0, {limit}"));
            return Err(Error("UNKNOWN_ERROR", err.1));
        }
        _ => return Ok(js_label(value)),
    };
    if truncated {
        text.push_str("...");
    }
    Ok(text)
}

// A response may contain unrelated metadata outside the decoder's range.
// Most calls use full SDK decoding. An edit that relies on specific fields
// can recover those fields independently without reissuing the request.
#[derive(Clone, Copy)]
pub(super) enum SdkFields<'a> {
    All,
    Object(&'a [&'a str]),
    GmailMessage,
    GmailAttachment,
    Inspection(fn(&str) -> Option<Value>),
    Rows {
        key: &'a str,
        columns: &'a [&'a str],
        fields: &'a [&'a str],
    },
}

type RawObject<'a> = std::collections::HashMap<String, &'a serde_json::value::RawValue>;

impl SdkFields<'_> {
    pub(super) fn decode_error(self) -> Error {
        let message = match self {
            Self::GmailMessage | Self::GmailAttachment => {
                "Could not decode the Gmail attachment response"
            }
            Self::Inspection(_)
            | Self::Rows {
                key: "comments", ..
            } => "Could not decode the document inspection response",
            Self::Rows { .. } => "Could not decode the Google response file list",
            _ => "Could not decode the Google response needed for this edit",
        };
        Error("API_ERROR", message.into())
    }

    fn select(self, object: &RawObject<'_>, keys: &[&str]) -> Result<Value> {
        let mut data = json!({});
        for &key in keys {
            if let Some(raw) = object.get(key) {
                data[key] = parse_bounded(raw.get().as_bytes()).map_err(|_| self.decode_error())?;
            }
        }
        Ok(data)
    }

    // Attachment discovery only needs filenames, IDs and child order. Skip
    // unrelated headers and inline body data when full SDK decoding fails.
    fn gmail_part(self, text: &str, depth: usize) -> Result<Value> {
        if depth >= 256 {
            // Each MIME level adds a parts array and an object.
            return Err(self.decode_error());
        }
        let invalid = |_| self.decode_error();
        if !text.starts_with('{') {
            return parse_bounded(text.as_bytes()).map_err(invalid);
        }
        let object = serde_json::from_str::<RawObject<'_>>(text).map_err(invalid)?;
        let mut part = self.select(&object, &["filename"])?;
        if let Some(body) = object.get("body").filter(|v| v.get().starts_with('{')) {
            let body = serde_json::from_str::<RawObject<'_>>(body.get()).map_err(invalid)?;
            part["body"] = self.select(&body, &["attachmentId"])?;
        }
        if let Some(parts) = object.get("parts") {
            part["parts"] = if parts.get().starts_with('[') {
                let children =
                    serde_json::from_str::<Vec<&serde_json::value::RawValue>>(parts.get())
                        .map_err(invalid)?;
                Value::Array(
                    children
                        .into_iter()
                        .map(|child| self.gmail_part(child.get(), depth + 1))
                        .collect::<Result<_>>()?,
                )
            } else {
                parse_bounded(parts.get().as_bytes()).map_err(invalid)?
            };
        }
        Ok(part)
    }

    pub(super) fn recover(self, text: &str) -> Result<Option<Value>> {
        use serde_json::value::RawValue;
        if matches!(self, Self::All) || !text.trim_start().starts_with('{') {
            return Ok(None);
        }
        if let Self::Inspection(decode) = self {
            return decode(text).map(Some).ok_or_else(|| self.decode_error());
        }
        let Ok(object) = serde_json::from_str::<RawObject<'_>>(text) else {
            // Preserve the SDK fallback for malformed JSON, but never silently
            // discard valid object keys that cannot be represented in Rust.
            if serde_json::from_str::<&RawValue>(text).is_ok() {
                return Err(self.decode_error());
            }
            return Ok(None);
        };
        let (key, columns, fields) = match self {
            Self::All | Self::Inspection(_) => return Ok(None),
            Self::Object(keys) => return self.select(&object, keys).map(Some),
            Self::GmailAttachment => return self.select(&object, &["data"]).map(Some),
            Self::GmailMessage => {
                let mut message = json!({});
                if let Some(payload) = object.get("payload") {
                    message["payload"] = self.gmail_part(payload.get(), 0)?;
                }
                return Ok(Some(message));
            }
            Self::Rows {
                key,
                columns,
                fields,
            } => (key, columns, fields),
        };
        let mut data = self.select(&object, fields)?;
        let Some(raw) = object.get(key) else {
            return Ok(Some(data));
        };
        if !raw.get().starts_with('[') {
            // Preserve each service's own null and malformed-list handling.
            data[key] = parse_bounded(raw.get().as_bytes()).map_err(|_| self.decode_error())?;
            return Ok(Some(data));
        }
        // RawValue validates each complete row without materializing unused
        // metadata. Retain duplicates and reject the entire snapshot if even
        // one of the selected fields cannot be decoded.
        let rows =
            serde_json::from_str::<Vec<&RawValue>>(raw.get()).map_err(|_| self.decode_error())?;
        let mut projected = Vec::with_capacity(rows.len());
        for row in rows {
            let item = if row.get().starts_with('{') {
                let item = serde_json::from_str::<RawObject<'_>>(row.get())
                    .map_err(|_| self.decode_error())?;
                self.select(&item, columns)?
            } else {
                parse_bounded(row.get().as_bytes()).map_err(|_| self.decode_error())?
            };
            projected.push(item);
        }
        data[key] = Value::Array(projected);
        Ok(Some(data))
    }
}
