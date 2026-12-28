//! Console values printed through Node-compatible util.inspect.
use super::{Value, js_index, js_label};

pub(crate) fn field(row: &Value, key: &str) -> String {
    row.get(key).map_or_else(|| "undefined".to_owned(), console)
}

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
        Value::Array(a) => {
            let entries = a.iter().map(|item| inspect(item, depth + 1)).collect();
            array(entries, depth, a.iter().all(Value::is_number))
        }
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

// util.format lays out longer arrays of short values in columns. Numeric
// columns are right aligned. Nested objects can already span multiple lines.
fn array(entries: Vec<String>, depth: usize, numeric: bool) -> String {
    if entries.len() <= 6 || entries.iter().any(|s| s.contains('\n')) {
        return group(entries, depth, "[", "]");
    }
    let widths: Vec<_> = entries.iter().map(|s| s.encode_utf16().count()).collect();
    let widest = widths.iter().copied().max().unwrap_or_default();
    let average = widths.iter().sum::<usize>() as f64 / entries.len() as f64;
    let weight = ((widest as f64 + average) / 2. - 1.).max(1.);
    let columns = ((2.5 * entries.len() as f64 / weight).sqrt().round() as usize)
        .min(12)
        .min((80 - 2 * depth) / (widest + 2));
    if columns < 2 || widest as f64 > average * 2. + 2. {
        return group(entries, depth, "[", "]");
    }
    let mut sizes = vec![0; columns];
    for (i, &width) in widths.iter().enumerate() {
        sizes[i % columns] = sizes[i % columns].max(width);
    }
    let indent = "  ".repeat(depth);
    let mut out = String::from("[");
    for (i, value) in entries.iter().enumerate() {
        let col = i % columns;
        if col == 0 {
            out.push_str(&format!("\n{indent}  "));
        }
        let padding = " ".repeat(sizes[col] - widths[i]);
        if numeric {
            out.push_str(&padding);
        }
        out.push_str(value);
        if i + 1 < entries.len() {
            out.push(',');
            if col + 1 < columns {
                out.push(' ');
                if !numeric {
                    out.push_str(&padding);
                }
            }
        }
    }
    format!("{out}\n{indent}]")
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
