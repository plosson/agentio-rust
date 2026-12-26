use super::*;

// Gmail uses Buffer.from(data, "base64") for both MIME parts and
// attachments. Accept wrapped lines, either alphabet and omitted padding.
fn decode(s: &str) -> Vec<u8> {
    if let Ok(bytes) = URL64.decode(s.trim_end_matches('=')) {
        return bytes;
    }
    use base64::{
        alphabet,
        engine::general_purpose::{GeneralPurpose, NO_PAD},
    };
    const RELAXED: GeneralPurpose = GeneralPurpose::new(
        &alphabet::URL_SAFE,
        NO_PAD.with_decode_allow_trailing_bits(true),
    );
    let mut clean: Vec<_> = s
        .bytes()
        .take_while(|b| *b != b'=')
        .filter_map(|b| match b {
            b'+' => Some(b'-'),
            b'/' => Some(b'_'),
            b'-' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => Some(b),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    RELAXED.decode(clean).unwrap_or_default()
}

pub(super) fn api_error(e: Error) -> Error {
    mail_error(e, None, "Gmail API error")
}

pub(super) fn size(size: &Value) -> String {
    if !js_truthy(size) {
        return "0 B".into();
    }
    let n = numeric_value(size).unwrap_or(f64::NAN);
    // formatBytes tests for numeric zero before coercing its argument.
    if n == 0. {
        return "NaN undefined".into();
    }
    format_bytes(n)
}

pub(super) fn buffer(data: &Value) -> Result<Vec<u8>> {
    if let Some(s) = data.as_str() {
        return Ok(decode(s));
    }
    let array = if data["type"] == "Buffer" {
        &data["data"]
    } else {
        data
    };
    if let Some(values) = array.as_array() {
        return Ok(values
            .iter()
            .map(|v| (numeric_value(v).unwrap_or(0.).trunc() % 256.) as i16 as u8)
            .collect());
    }
    let received = match data {
        Value::Bool(_) => format!("type boolean ({data})"),
        Value::Number(_) => format!("type number ({})", js_label(data)),
        _ => "an instance of Object".into(),
    };
    Err(Error(
        "API_ERROR",
        format!(
            "The first argument must be of type string or an instance of Buffer, ArrayBuffer, or Array or an Array-like Object. Received {received}"
        ),
    ))
}

fn part(p: &Value, mime: &str) -> Result<Vec<u8>> {
    if p["mimeType"] == mime && js_truthy(&p["body"]["data"]) {
        return buffer(&p["body"]["data"]);
    }
    for child in items(p, "parts") {
        let bytes = part(child, mime)?;
        if !bytes.is_empty() {
            return Ok(bytes);
        }
    }
    Ok(vec![])
}

pub(super) fn body(m: &Value, format: &str) -> Result<Vec<u8>> {
    if format == "raw" {
        return if js_truthy(&m["raw"]) {
            buffer(&m["raw"])
        } else {
            Ok(vec![])
        };
    }
    let (main, fallback) = if format == "html" {
        ("text/html", "text/plain")
    } else {
        ("text/plain", "text/html")
    };
    let bytes = part(&m["payload"], main)?;
    if bytes.is_empty() {
        part(&m["payload"], fallback)
    } else {
        Ok(bytes)
    }
}

pub(super) fn attachments(payload: &Value) -> Result<Vec<&Value>> {
    fn visit<'a>(p: &'a Value, out: &mut Vec<&'a Value>) -> Result<()> {
        response::present(p, "part.filename")?;
        let name = &p["filename"];
        let named = match name {
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            _ => numeric_value(&name["length"]).is_some_and(|n| n > 0.),
        };
        if named && js_truthy(&p["body"]["attachmentId"]) {
            out.push(p)
        }
        let parts = &p["parts"];
        if js_truthy(parts) && !parts.is_array() && !parts.is_string() {
            return Err(js_not_iterable(parts));
        }
        for child in items(p, "parts") {
            visit(child, out)?
        }
        Ok(())
    }
    let mut out = vec![];
    if js_truthy(payload) {
        visit(payload, &mut out)?
    }
    Ok(out)
}
