//! Console values printed through Node-compatible util.inspect.
use super::{Value, js_index, js_label};

pub(crate) fn console(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => inspect(value, 0),
    }
}

fn inspect(value: &Value, depth: usize) -> String {
    match value {
        Value::String(s) => quoted(s),
        Value::Array(a) if a.is_empty() => "[]".into(),
        Value::Array(_) if depth > 2 => "[Array]".into(),
        Value::Array(a) => group(
            a.iter().map(|item| inspect(item, depth + 1)).collect(),
            depth,
            "[",
            "]",
        ),
        Value::Object(o) if o.is_empty() => "{}".into(),
        Value::Object(_) if depth > 2 => "[Object]".into(),
        Value::Object(o) => {
            let mut fields = o.iter().collect::<Vec<_>>();
            fields.sort_by_key(|(key, _)| js_index(key));
            let entries = fields
                .into_iter()
                .map(|(key, value)| {
                    let plain = !key.is_empty()
                        && key.chars().enumerate().all(|(i, c)| {
                            c.is_ascii_alphabetic()
                                || matches!(c, '_' | '$')
                                || (i > 0 && c.is_ascii_digit())
                        });
                    let key = if plain { key.clone() } else { quoted(key) };
                    format!("{key}: {}", inspect(value, depth + 1))
                })
                .collect();
            group(entries, depth, "{", "}")
        }
        _ => js_label(value),
    }
}

pub(crate) fn group(entries: Vec<String>, depth: usize, open: &str, close: &str) -> String {
    let flat = format!("{open} {} {close}", entries.join(", "));
    if !flat.contains('\n') && flat.encode_utf16().count() + 2 * depth < 72 {
        return flat;
    }
    let indent = "  ".repeat(depth);
    format!(
        "{open}\n{indent}  {}\n{indent}{close}",
        entries.join(&format!(",\n{indent}  "))
    )
}

pub(crate) fn quoted(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in value.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            _ if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c)
            }
            _ => out.push(c),
        }
    }
    out.push(quote);
    out
}
