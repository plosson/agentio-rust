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

// Bun prints a standalone console argument differently from a value
// interpolated into a template string.
pub(crate) fn bun_console(value: &Value) -> String {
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
