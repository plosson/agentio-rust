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
