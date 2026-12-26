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
