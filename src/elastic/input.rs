use super::*;
use std::io::IsTerminal;

pub(super) fn segment(value: &str, what: &str) -> Result<String> {
    let s = value.trim();
    if s.is_empty() {
        return Err(invalid(format!("The {what} cannot be empty")));
    }
    if matches!(s, "." | "..") {
        return Err(invalid(format!("\"{s}\" is not a valid {what}")));
    }
    Ok(crate::services::encode_component(s))
}

fn read(value: &str) -> Result<String> {
    if value != "-" {
        return Ok(value.into());
    }
    let mut raw = Vec::new();
    if !std::io::stdin().is_terminal() {
        use std::io::Read;
        std::io::stdin().read_to_end(&mut raw)?;
    }
    let body = String::from_utf8_lossy(&raw);
    if body.trim().is_empty() {
        return Err(invalid("--body - reads stdin, and nothing was piped"));
    }
    Ok(body.into_owned())
}

fn json_error(raw: &str, e: &serde_json::Error) -> String {
    let s = raw.trim();
    let msg = e.to_string();
    let mut chars = s.chars();
    let ch = chars.next();
    if msg.starts_with("trailing characters") {
        "Unable to parse JSON string".into()
    } else if msg.starts_with("trailing comma") && s.ends_with('}') {
        "Property name must be a string literal".into()
    } else if msg.starts_with("key must be a string") || s == "{" {
        "Expected '}'".into()
    } else if ch.is_some_and(|c| c.is_ascii_alphabetic()) {
        let word = s
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        format!("Unexpected identifier \"{word}\"")
    } else if s == "-" || msg.starts_with("invalid number") {
        "Invalid number".into()
    } else if e.is_eof() {
        "Unexpected EOF".into()
    } else if let Some(c) = raw
        .lines()
        .nth(e.line().saturating_sub(1))
        .and_then(|line| line.chars().nth(e.column().saturating_sub(1)))
    {
        format!("Unexpected token '{c}'")
    } else {
        "Unable to parse JSON string".into()
    }
}

fn object(raw: &str, source: &str) -> Result<Value> {
    let value: Value = serde_json::from_str(raw).map_err(|e| {
        invalid(format!(
            "{source} is not valid JSON: JSON Parse error: {}",
            json_error(raw, &e)
        ))
    })?;
    if !value.is_object() {
        return Err(invalid(format!("{source} must be a JSON object")));
    }
    Ok(value)
}
fn query(a: &Args) -> Result<Value> {
    let mut q = object(&read(a.get("body").unwrap_or("{}"))?, "--body")?;
    if let Some(s) = a.get("query") {
        if s.trim().is_empty() {
            return Err(invalid("--query cannot be empty"));
        }
        q["query"] = json!({"query_string":{"query":s}});
    }
    if let Some(s) = a.get("size") {
        let n = s
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= 10000 && s.trim().bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| {
                invalid(format!(
                    "--size must be a whole number from 0 to 10000, not \"{s}\""
                ))
            })?;
        q["size"] = n.into()
    }
    if let Some(sorts) = a.flags.get("sort") {
        let mut order = vec![];
        for raw in sorts {
            let s = raw.trim();
            let (field, direction) = s.split_once(':').unwrap_or((s, "asc"));
            let direction = direction.to_ascii_lowercase();
            if field.is_empty() || !matches!(direction.as_str(), "asc" | "desc") {
                return Err(invalid(format!(
                    "--sort must be field or field:asc or field:desc, not \"{raw}\""
                )));
            }
            order.push(json!({(field):{"order":direction}}))
        }
        q["sort"] = json!(order)
    }
    if let Some(s) = a.get("fields") {
        let fields = s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if fields.is_empty() {
            return Err(invalid("--fields needs at least one field name"));
        }
        q["_source"] = json!(fields)
    }
    Ok(q)
}

pub fn prepare(a: &mut Args) -> Result<()> {
    let body = match a.path.get(1).map(String::as_str) {
        Some("search") => Some(query(a)?.to_string()),
        Some("index") => {
            let arg = a.get("body").unwrap_or("-");
            let source = if arg == "-" { "stdin" } else { "--body" };
            Some(object(&read(arg)?, source)?.to_string())
        }
        Some("esql") => {
            let s = read(a.arg(0)?)?;
            if s.trim().is_empty() {
                return Err(invalid("The ES|QL query cannot be empty"));
            }
            Some(json!({"query":s}).to_string())
        }
        Some("es" | "kb" | "cloud") => {
            let arg = a.arg(0)?;
            let method = arg.trim().to_ascii_uppercase();
            if !matches!(
                method.as_str(),
                "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) {
                return Err(invalid(format!(
                    "Unknown HTTP method \"{arg}\"\nSuggestion: Use one of: GET, HEAD, POST, PUT, PATCH, DELETE"
                )));
            }
            let raw = a.arg(1)?;
            let path = raw.trim();
            if !path.starts_with('/') || path.starts_with("//") {
                return Err(invalid(format!(
                    "The path must start with a single /, not \"{raw}\"\nSuggestion: For example: /_cat/indices?format=json"
                )));
            }
            a.pos[1] = path.to_owned();
            a.pos[0] = method;
            a.get("body").map(read).transpose()?
        }
        _ => None,
    };
    if let Some(body) = body {
        a.flags.insert("body".into(), vec![body]);
    }
    Ok(())
}
