use crate::cli::*;
use serde_json::{Value, json};
use std::time::Duration;

fn segment(s: &str) -> Result<String> {
    if matches!(s.trim(), "" | "." | "..") {
        return Err(invalid("Invalid path segment"));
    }
    const ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'*');
    Ok(percent_encoding::utf8_percent_encode(s, ESCAPE).to_string())
}
fn read(s: &str) -> Result<String> {
    if s == "-" {
        Ok(std::io::read_to_string(std::io::stdin())?)
    } else {
        Ok(s.into())
    }
}
fn send(
    endpoint: &Value,
    kibana: bool,
    method: &str,
    path: &str,
    body: Option<String>,
) -> Result<String> {
    let base = endpoint["url"]
        .as_str()
        .ok_or_else(|| config("Missing Elastic endpoint"))?
        .trim_end_matches('/');
    let key = endpoint["apiKey"]
        .as_str()
        .ok_or_else(|| config("Missing API key"))?;
    if !path.starts_with('/') || path.starts_with("//") || path.contains(['\\', '#']) {
        return Err(invalid("Expected an API path"));
    }
    let url = format!("{base}{path}");
    if crate::keys::origin(base)? != crate::keys::origin(&url)? {
        return Err(invalid("Invalid API path"));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    let content = if path.contains("/_bulk") || path.contains("/_msearch") {
        "application/x-ndjson"
    } else {
        "application/json"
    };
    macro_rules! headers {
        ($req:expr) => {{
            let req = $req
                .header("Authorization", format!("ApiKey {key}"))
                .header("Accept", "application/json");
            if kibana {
                req.header("kbn-xsrf", "true")
            } else {
                req
            }
        }};
    }
    macro_rules! with_body {
        ($req:expr) => {{
            let req = headers!($req);
            if let Some(b) = body {
                req.header("Content-Type", content).send(b.as_bytes())
            } else {
                req.send_empty()
            }
        }};
    }
    let mut res = match method {
        "GET" if body.is_none() => headers!(agent.get(url)).call(),
        "GET" => with_body!(agent.get(url).force_send_body()),
        "HEAD" => headers!(agent.head(url)).call(),
        "DELETE" => with_body!(agent.delete(url).force_send_body()),
        "POST" => with_body!(agent.post(url)),
        "PUT" => with_body!(agent.put(url)),
        "PATCH" => with_body!(agent.patch(url)),
        _ => return Err(invalid("Invalid HTTP method")),
    }
    .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Elastic endpoint".into()))?;
    let status = res.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(Error(
            match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            },
            format!("Elastic returned HTTP {status}"),
        ));
    }
    res.body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| Error("API_ERROR", "Cannot read response".into()))
}
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let mut credentials = json!({});
    let mut labels = Vec::new();
    for (flag, k, path) in [
        ("es", "elasticsearch", "/_security/_authenticate"),
        ("kibana", "kibana", "/api/status"),
        ("cloud", "cloud", "/api/v1/deployments"),
    ] {
        let url = a.get(&format!("{flag}-url"));
        let key = a.get(&format!("{flag}-api-key"));
        if url.is_none() && key.is_none() {
            continue;
        }
        let url = url
            .or_else(|| (flag == "cloud").then_some("https://api.elastic-cloud.com"))
            .ok_or_else(|| invalid("Missing endpoint URL"))?;
        let key = key
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("Missing API key"))?;
        credentials[k] = json!({"url":url,"apiKey":key});
        send(&credentials[k], k == "kibana", "GET", path, None)?;
        let label = match k {
            "elasticsearch" => "Elasticsearch",
            "kibana" => "Kibana",
            _ => "Elastic Cloud",
        };
        labels.push(label);
        eprintln!("{label} answers at {url}");
    }
    if credentials == json!({}) {
        return Err(invalid("Provide at least one endpoint"));
    }

    crate::profiles::add(
        store,
        a,
        "elastic",
        "default",
        credentials,
        Some(&format!("Elastic profile saved: {}", labels.join(", "))),
    )?;
    Ok(())
}
fn object(raw: &str) -> Result<Value> {
    serde_json::from_str::<Value>(&read(raw)?)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Expected a JSON object"))
}
fn query(a: &Args) -> Result<String> {
    let mut q = object(a.get("body").unwrap_or("{}"))?;
    if let Some(s) = a.get("query") {
        if s.trim().is_empty() {
            return Err(invalid("Empty query"));
        }
        q["query"] = json!({"query_string":{"query":s}});
    }
    if let Some(s) = a.get("size") {
        q["size"] = s
            .parse::<u32>()
            .ok()
            .filter(|v| *v <= 10000)
            .ok_or_else(|| invalid("Invalid size"))?
            .into();
    }
    if let Some(s) = a.get("fields") {
        let fields = s
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if fields.is_empty() {
            return Err(invalid("Missing fields"));
        }
        q["_source"] = json!(fields);
    }
    if let Some(sorts) = a.flags.get("sort") {
        let mut order = vec![];
        for s in sorts {
            let (field, direction) = s.split_once(':').unwrap_or((s, "asc"));
            let direction = direction.to_ascii_lowercase();
            if field.is_empty() || !matches!(direction.as_str(), "asc" | "desc") {
                return Err(invalid("Invalid --sort"));
            }
            order.push(json!({(field):{"order":direction}}));
        }
        q["sort"] = json!(order);
    }
    Ok(q.to_string())
}
pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    let c = ctx.credentials;
    let endpoint = match op {
        "kb" => "kibana",
        "cloud" => "cloud",
        _ => "elasticsearch",
    };
    let credentials = &c[endpoint];
    let method = match op {
        "es" | "kb" | "cloud" => a.arg(0)?.to_ascii_uppercase(),
        "search" | "esql" => "POST".into(),
        "index" => if a.pos.len() == 1 { "POST" } else { "PUT" }.into(),
        "delete" => "DELETE".into(),
        _ => "GET".into(),
    };
    if ctx.read_only
        && !matches!(op, "search" | "esql")
        && !matches!(method.as_str(), "GET" | "HEAD")
    {
        return Err(Error("PERMISSION_DENIED", "Read-only profile".into()));
    }
    let suffix = |n: usize| -> Result<String> {
        match a.pos.get(n) {
            Some(s) => Ok(format!("/{}", segment(s)?)),
            None => Ok(String::new()),
        }
    };
    let mut body = None;
    let path = match op {
        "info" => "/".into(),
        "health" => "/_cluster/health".into(),
        "indices" => format!("/_cat/indices{}?format=json&s=index", suffix(0)?),
        "mapping" => format!("{}/_mapping", suffix(0)?),
        "esql" => {
            body = Some(json!({"query":read(a.arg(0)?)?}).to_string());
            "/_query?format=json".into()
        }
        "search" => {
            body = Some(query(a)?);
            format!("{}/_search", suffix(0)?)
        }
        "index" | "get" | "delete" => {
            if op == "delete" && !a.has("force") {
                return Err(invalid("Use --force to confirm deletion"));
            }
            if op == "index" {
                body = Some(object(a.get("body").unwrap_or("-"))?.to_string());
            }
            format!("{}/_doc{}", suffix(0)?, suffix(1)?)
        }
        "es" | "kb" | "cloud" => {
            body = a.get("body").map(read).transpose()?;
            a.arg(1)?.into()
        }
        _ => return Err(invalid("Unknown Elastic operation")),
    };
    let raw = send(credentials, endpoint == "kibana", &method, &path, body)?;
    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
        if a.has("json") {
            println!("{v}");
        } else {
            println!("{v:#}");
        }
    } else if !raw.is_empty() {
        println!("{}", raw.trim_end_matches('\n'));
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    for (k, path) in [
        ("elasticsearch", "/_security/_authenticate"),
        ("kibana", "/api/status"),
        ("cloud", "/api/v1/deployments"),
    ] {
        if c[k].is_object() {
            send(&c[k], k == "kibana", "GET", path, None)?;
            return Ok(crate::google::text(&c[k], "url").into());
        }
    }
    Err(config(
        "The profile has no Elasticsearch, Kibana or Elastic Cloud connection",
    ))
}
