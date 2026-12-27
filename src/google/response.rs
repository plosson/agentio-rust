// Bun exposes the failing property or callback in SDK response errors.
// Keep these as provider failures so the caller adds its operation context.
use super::*;
use serde_json::value::RawValue;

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

// Bun prints a standalone console argument differently from a value
// interpolated into a template string. Docs exports and task notes use it.
pub(super) fn console(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => inspect_json(value, 0),
    }
}

fn inspect_json(value: &Value, depth: usize) -> String {
    let indent = "  ".repeat(depth);
    match value {
        Value::Object(_) if depth > 2 => "[Object ...]".into(),
        Value::Object(map) if map.is_empty() => "{}".into(),
        Value::Object(map) => {
            let mut out = String::from("{\n");
            let mut fields = map.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(key, _)| js_index(key));
            for (key, item) in fields {
                let plain = !key.is_empty()
                    && key.chars().enumerate().all(|(i, c)| {
                        c.is_ascii_alphabetic()
                            || matches!(c, '_' | '$')
                            || (i > 0 && c.is_ascii_digit())
                    });
                let name = if plain {
                    key.clone()
                } else {
                    Value::String(key.clone()).to_string()
                };
                out.push_str(&format!(
                    "{indent}  {name}: {},\n",
                    inspect_json(item, depth + 1)
                ));
            }
            format!("{out}{indent}}}")
        }
        Value::Array(_) if depth > 2 => "[Array ...]".into(),
        Value::Array(items) if items.is_empty() => "[]".into(),
        Value::Array(items) => {
            // Bun chooses the outer layout by length and the first element.
            // Nested values retain their own indentation.
            let multiline = items.len() > 10 || items[0].is_array() || items[0].is_object();
            let parts = items
                .iter()
                .map(|v| inspect_json(v, depth + 1))
                .collect::<Vec<_>>()
                .join(", ");
            if multiline {
                format!("[\n{indent}  {parts}\n{indent}]")
            } else {
                format!("[ {parts} ]")
            }
        }
        Value::String(_) => value.to_string(),
        _ => js_label(value),
    }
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
    /// Keep a successful response as JSON source for non-recursive readers.
    JsonSource,
    ErrorEnvelope,
    Object(&'a [&'a str]),
    Items(&'a [&'a str]),
    Calendar(calendar::View),
    Gmail(gmail::View),
    Editor(services::fields::Fields),
    Drive(services::fields::Fields),
    Chat(services::fields::Fields),
    Tasks(services::fields::Fields),
    Inspection(fn(&str) -> Option<Value>),
    Rows {
        key: &'a str,
        columns: &'a [&'a str],
        fields: &'a [&'a str],
    },
}

// Preserve provider order for maps with user-visible keys, such as free/busy calendars.
pub(super) type RawObject<'a> = indexmap::IndexMap<String, &'a RawValue>;

impl SdkFields<'_> {
    pub(super) fn decode_error(self) -> Error {
        let message = match self {
            Self::Items(_) => "Could not decode the Google response items",
            Self::Calendar(_) => "Could not decode the Calendar response",
            Self::Gmail(_) => "Could not decode the Gmail response",
            Self::Editor(_) => "Could not decode the Google editor response",
            Self::Drive(_) => "Could not decode the Drive response",
            Self::Chat(_) => "Could not decode the Chat response",
            Self::Tasks(_) => "Could not decode the Tasks response",
            Self::Inspection(_)
            | Self::Rows {
                key: "comments", ..
            } => "Could not decode the document inspection response",
            Self::Rows { .. } => "Could not decode the Google response file list",
            _ => "Could not decode the Google response needed for this edit",
        };
        Error("API_ERROR", message.into())
    }

    pub(super) fn select(self, object: &RawObject<'_>, keys: &[&str]) -> Result<Value> {
        let mut data = json!({});
        for &key in keys {
            if let Some(raw) = object.get(key) {
                // Only display fields may replace isolated UTF-16 surrogates.
                data[key] = if matches!(self, Self::Calendar(_) | Self::Items(_))
                    && raw.get().starts_with('"')
                {
                    JsonDocument::for_display(raw.get())
                } else {
                    parse_bounded(raw.get().as_bytes())
                }
                .map_err(|_| self.decode_error())?;
            }
        }
        Ok(data)
    }

    pub(super) fn object(
        self,
        raw: &RawValue,
        project: impl FnOnce(&RawObject<'_>) -> Result<Value>,
    ) -> Result<Value> {
        if !raw.get().starts_with('{') {
            return parse_bounded(raw.get().as_bytes()).map_err(|_| self.decode_error());
        }
        let fields = serde_json::from_str(raw.get()).map_err(|_| self.decode_error())?;
        project(&fields)
    }

    pub(super) fn rows(
        self,
        raw: &RawValue,
        project: impl Fn(&RawObject<'_>) -> Result<Value>,
    ) -> Result<Value> {
        if !raw.get().starts_with('[') {
            return parse_bounded(raw.get().as_bytes()).map_err(|_| self.decode_error());
        }
        let rows: Vec<&RawValue> =
            serde_json::from_str(raw.get()).map_err(|_| self.decode_error())?;
        rows.into_iter()
            .map(|row| self.object(row, &project))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }

    // Keep service codes, messages and permission reasons even when the
    // provider includes unrelated diagnostic data beyond the decoder's range.
    fn error_envelope(self, object: &RawObject<'_>) -> Result<Value> {
        let mut data = json!({});
        if let Some(raw) = object.get("error") {
            data["error"] = self.object(raw, |error| {
                let mut selected = self.select(error, &["code", "message"])?;
                if let Some(details) = error.get("errors") {
                    selected["errors"] = self.rows(details, |detail| {
                        self.select(detail, &["message", "reason"])
                    })?;
                }
                Ok(selected)
            })?;
        }
        Ok(data)
    }

    pub(super) fn recover(self, text: &str) -> Result<Option<Value>> {
        if matches!(self, Self::All) || !text.trim_start().starts_with('{') {
            return Ok(None);
        }
        if let Self::Inspection(decode) = self {
            return decode(text).map(Some).ok_or_else(|| self.decode_error());
        }
        if let Self::Editor(fields)
        | Self::Drive(fields)
        | Self::Chat(fields)
        | Self::Tasks(fields) = self
        {
            // Gaxios returns malformed JSON as text. For a valid object,
            // never substitute empty cells or a zero count for a decode error.
            let Ok(raw) = serde_json::from_str::<&RawValue>(text) else {
                return Ok(None);
            };
            return services::fields::Shape::Object(fields)
                .read(raw.get())
                .map(Some)
                .map_err(|_| self.decode_error());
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
            Self::All
            | Self::JsonSource
            | Self::Inspection(_)
            | Self::Editor(_)
            | Self::Drive(_)
            | Self::Chat(_)
            | Self::Tasks(_) => {
                return Ok(None);
            }
            Self::ErrorEnvelope => return self.error_envelope(&object).map(Some),
            Self::Object(keys) => return self.select(&object, keys).map(Some),
            Self::Items(columns) => ("items", columns, &["nextPageToken"][..]),
            Self::Calendar(view) => return view.recover(&object).map(Some),
            Self::Gmail(view) => return view.recover(&object).map(Some),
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
        data[key] = self.rows(raw, |row| self.select(row, columns))?;
        Ok(Some(data))
    }
}
