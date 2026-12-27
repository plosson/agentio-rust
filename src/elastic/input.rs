use super::*;

pub(super) fn segment(value: &str, what: &str) -> Result<String> {
    let s = value.trim_matches(js_space);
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
    read_stdin_raw()?
        .filter(|body| !body.trim_matches(js_space).is_empty())
        .ok_or_else(|| invalid("--body - reads stdin, and nothing was piped"))
}

fn object(raw: &str, source: &str) -> Result<Document> {
    let doc = Document::parse(raw, false).map_err(|e| {
        invalid(format!(
            "{source} is not valid JSON: JSON Parse error: {}",
            json_error(raw, &e)
        ))
    })?;
    if !doc.value.is_object() {
        return Err(invalid(format!("{source} must be a JSON object")));
    }
    Ok(doc)
}
fn query(a: &Args) -> Result<Document> {
    let mut body = object(&read(a.get("body").unwrap_or("{}"))?, "--body")?;
    let q = &mut body.value;
    if let Some(s) = a.get("query") {
        if s.trim_matches(js_space).is_empty() {
            return Err(invalid("--query cannot be empty"));
        }
        q["query"] = json!({"query_string":{"query":s}});
    }
    if let Some(s) = a.get("size") {
        let digits = s.trim_matches(js_space);
        let n = digits
            .parse::<u32>()
            .ok()
            .filter(|n| *n <= 10000 && digits.bytes().all(|b| b.is_ascii_digit()))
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
            let s = raw.trim_matches(js_space);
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
            .map(|s| s.trim_matches(js_space))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if fields.is_empty() {
            return Err(invalid("--fields needs at least one field name"));
        }
        q["_source"] = json!(fields)
    }
    Ok(body)
}

pub fn prepare(a: &mut Args) -> Result<()> {
    let body = match a.path.get(1).map(String::as_str) {
        Some("search") => Some(query(a)?.render(false)),
        Some("index") => {
            let arg = a.get("body").unwrap_or("-");
            let source = if arg == "-" { "stdin" } else { "--body" };
            Some(object(&read(arg)?, source)?.render(false))
        }
        Some("esql") => {
            let s = read(a.arg(0)?)?;
            if s.trim_matches(js_space).is_empty() {
                return Err(invalid("The ES|QL query cannot be empty"));
            }
            Some(json!({"query":s}).to_string())
        }
        Some("es" | "kb" | "cloud") => {
            let arg = a.arg(0)?;
            let method = arg.trim_matches(js_space).to_uppercase();
            if !matches!(
                method.as_str(),
                "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) {
                return Err(invalid(format!(
                    "Unknown HTTP method \"{arg}\"\nSuggestion: Use one of: GET, HEAD, POST, PUT, PATCH, DELETE"
                )));
            }
            let raw = a.arg(1)?;
            let path = raw.trim_matches(js_space);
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
