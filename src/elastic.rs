use crate::{
    cli::*,
    google::{items, text},
};
use serde_json::{Value, json};
use std::time::Duration;

mod input;
mod setup;
use crate::cli::JsonDocument as Document;
pub use input::prepare;
pub use setup::setup;

#[derive(Clone, Copy)]
enum Endpoint {
    Search,
    Kibana,
    Cloud,
}
const ENDPOINTS: [Endpoint; 3] = [Endpoint::Search, Endpoint::Kibana, Endpoint::Cloud];

fn reason(v: &Value) -> String {
    if let Some(raw) = v.as_str() {
        return raw.trim_matches(js_space).into();
    }
    let error = &v["error"];
    if let Some(msg) = error["reason"].as_str() {
        return match error["type"].as_str() {
            Some(kind) => format!("{kind}: {msg}"),
            None => msg.into(),
        };
    }
    if let Some(s) = error.as_str().or_else(|| v["message"].as_str()) {
        return s.into();
    }
    let messages = items(v, "errors")
        .iter()
        .filter_map(|v| v["message"].as_str())
        .collect::<Vec<_>>();
    if messages.is_empty() && v["found"] == false {
        return "not found".into();
    }
    messages.join("; ")
}

impl Endpoint {
    fn name(self) -> &'static str {
        match self {
            Self::Search => "elasticsearch",
            Self::Kibana => "kibana",
            Self::Cloud => "cloud",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Search => "Elasticsearch",
            Self::Kibana => "Kibana",
            Self::Cloud => "Elastic Cloud",
        }
    }
    fn check(self, c: &Value) -> Result<String> {
        let path = match self {
            Self::Search => "/_security/_authenticate",
            Self::Kibana => "/api/status",
            Self::Cloud => "/api/v1/deployments",
        };
        self.send(c, "GET", path, None, false, false)?;
        Ok(text(&c[self.name()], "url").into())
    }
    fn error(
        self,
        status: u16,
        origin: &str,
        data: &mut Document,
        key: &str,
        structured: bool,
    ) -> Error {
        let label = self.label();
        let mut reason = crate::oauth::redact_with(reason(&data.value), [key], "[api key]");
        // Mask a proxy's echoed key before truncation, even when the key
        // straddles the 300 UTF-16 code unit preview boundary.
        if data.value.is_string() {
            reason = data.preview(&reason, 300, structured);
        }
        let suffix = if reason.is_empty() {
            String::new()
        } else {
            format!(": {reason}")
        };
        if (300..400).contains(&status) {
            return Error(
                "API_ERROR",
                format!(
                    "{label} at {origin} answered with a redirect ({status})\nSuggestion: Check the profile URL: it should be the address the API answers on"
                ),
            );
        }
        if status == 401 {
            return Error(
                "AUTH_FAILED",
                format!(
                    "{label} refused the API key{suffix}\nSuggestion: Create a new API key, then add the profile again: agentio elastic profile add --profile <name>"
                ),
            );
        }
        let code = match status {
            403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            429 => "RATE_LIMITED",
            _ => "API_ERROR",
        };
        Error(code, format!("{label} answered {status}{suffix}"))
    }

    fn send(
        self,
        c: &Value,
        method: &str,
        path: &str,
        body: Option<&str>,
        raw: bool,
        structured: bool,
    ) -> Result<Document> {
        let endpoint = &c[self.name()];
        let label = self.label();
        if !js_truthy(endpoint) {
            let flag = match self {
                Self::Search => "--es-url <url>",
                Self::Kibana => "--kibana-url <url>",
                Self::Cloud => "--cloud-api-key <key>",
            };
            return Err(config(format!(
                "The profile has no {label} connection\nSuggestion: Add one: agentio elastic profile add --profile <name> {flag}"
            )));
        }
        // A stored profile may predate setup validation. Bun selects a
        // connection before parsing its URL and lets the server check the key.
        let base = text(endpoint, "url");
        let bad_url = |_| Error("UNKNOWN_ERROR", "Invalid URL".into());
        let origin = url::Url::parse(base).map_err(bad_url)?.origin();
        let base = base.trim_end_matches('/');
        let key = js_field(endpoint, "apiKey");
        let mut target = url::Url::parse(&format!("{base}{path}")).map_err(bad_url)?;
        if target.origin() != origin {
            return Err(invalid(format!(
                "The path \"{path}\" leaves {}",
                origin.ascii_serialization()
            )));
        }
        target.set_fragment(None);
        let url = target.as_str();
        let origin = origin.ascii_serialization();
        let agent: ureq::Agent = crate::services::http_agent(Duration::from_secs(60));
        let ndjson = path
            .split('/')
            .skip(1)
            .any(|segment| matches!(segment.split('?').next(), Some("_bulk" | "_msearch")));
        let content = if raw && ndjson {
            "application/x-ndjson"
        } else {
            "application/json"
        };
        let offline = || {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot reach {label} at {origin}\nSuggestion: Check the profile URL and your network"
                ),
            )
        };
        let auth = format!("ApiKey {key}");
        let auth = crate::services::fetch_header(&auth).ok_or_else(offline)?;
        macro_rules! headers {
            ($req:expr) => {{
                let req = $req
                    .header_raw("Authorization", &auth)
                    .header("Accept", "application/json");
                if matches!(self, Self::Kibana) {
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
        // A non-empty GET or HEAD body fails before sending a request.
        if matches!(method, "GET" | "HEAD") && body.is_some_and(|s| !s.is_empty()) {
            return Err(offline());
        }
        let response = if !auth.is_ascii() {
            let mut req = hyper::Request::builder()
                .method(method)
                .uri(url)
                .header("Authorization", auth.as_ref())
                .header("Accept", "application/json");
            if matches!(self, Self::Kibana) {
                req = req.header("kbn-xsrf", "true");
            }
            if body.is_some() {
                req = req.header("Content-Type", content);
            }
            crate::services::byte_auth::send(req, body, agent.config().timeouts().global)
        } else {
            match method {
                "GET" if body.is_none() => headers!(agent.get(url)).call(),
                "GET" => headers!(agent.get(url))
                    .header("Content-Type", content)
                    .call(),
                "HEAD" if body.is_some() => headers!(agent.head(url))
                    .header("Content-Type", content)
                    .call(),
                "HEAD" => headers!(agent.head(url)).call(),
                "DELETE" => with_body!(agent.delete(url).force_send_body()),
                "POST" => with_body!(agent.post(url)),
                "PUT" => with_body!(agent.put(url)),
                "PATCH" => with_body!(agent.patch(url)),
                _ => return Err(invalid("Invalid HTTP method")),
            }
        };
        let mut res = response.map_err(|e| {
            let msg = if matches!(e, ureq::Error::Timeout(_)) {
                format!("{label} at {origin} did not answer within 60 seconds")
            } else {
                format!("Cannot reach {label} at {origin}")
            };
            Error(
                "NETWORK_ERROR",
                format!("{msg}\nSuggestion: Check the profile URL and your network"),
            )
        })?;
        let status = res.status();
        let bytes =
            crate::services::response_bytes_or_empty(res.body_mut(), 128 * 1024 * 1024, label)?;
        let content = crate::services::fetch_text(&bytes);
        // The CLI prints a top-level string and diagnostic reasons directly.
        let as_text = if status.is_success() {
            content.trim_start().starts_with('"')
        } else {
            !structured
        };
        let mut data = Document::parse(&content, as_text)
            .unwrap_or_else(|_| Value::String(content.into_owned()).into());
        if !status.is_success() {
            let error = self.error(status.as_u16(), &origin, &mut data, &key, structured);
            return Err(data.report(error));
        }
        if method == "HEAD" {
            return Ok(json!({"status":status.as_u16()}).into());
        }
        Ok(data)
    }
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    ENDPOINTS
        .into_iter()
        .find(|e| js_truthy(&c[e.name()]))
        .ok_or_else(|| {
            config("The profile has no Elasticsearch, Kibana or Elastic Cloud connection")
        })?
        .check(c)
}

fn confirm_delete(index: &str, id: &str) -> Result<bool> {
    crate::cli::confirm(&format!("Delete document \"{id}\" from \"{index}\"?"))
}

pub fn run(ctx: &crate::plugins::Context<'_>) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    let endpoint = match op {
        "kb" => Endpoint::Kibana,
        "cloud" => Endpoint::Cloud,
        _ => Endpoint::Search,
    };
    let raw = matches!(op, "es" | "kb" | "cloud");
    let index = || input::segment(a.arg(0)?, "index");
    let doc = || input::segment(a.arg(1)?, "document id");
    let (method, path) = match op {
        "info" => ("GET", "/".into()),
        "health" => ("GET", "/_cluster/health".into()),
        "indices" => {
            let pattern = match a.pos.first() {
                Some(s) => format!("/{}", input::segment(s, "index pattern")?),
                None => String::new(),
            };
            ("GET", format!("/_cat/indices{pattern}?format=json&s=index"))
        }
        "mapping" => ("GET", format!("/{}/_mapping", index()?)),
        "search" => ("POST", format!("/{}/_search", index()?)),
        "esql" => ("POST", "/_query?format=json".into()),
        "index" => {
            ctx.writable("index a document")?;
            if a.pos.len() == 1 {
                ("POST", format!("/{}/_doc", index()?))
            } else {
                ("PUT", format!("/{}/_doc/{}", index()?, doc()?))
            }
        }
        "get" => ("GET", format!("/{}/_doc/{}", index()?, doc()?)),
        "delete" => {
            ctx.writable("delete a document")?;
            if !a.has("force") && !confirm_delete(a.arg(0)?, a.arg(1)?)? {
                eprintln!("Cancelled");
                return Ok(());
            }
            ("DELETE", format!("/{}/_doc/{}", index()?, doc()?))
        }
        _ if raw => {
            let method = a.arg(0)?;
            if !matches!(method, "GET" | "HEAD") {
                ctx.writable(&format!("send a {method} request"))?
            }
            (method, a.arg(1)?.into())
        }
        _ => return Err(invalid("Unknown Elastic operation")),
    };
    let data = endpoint.send(
        ctx.credentials,
        method,
        &path,
        a.get("body"),
        raw,
        a.has("json"),
    )?;
    if let Value::String(s) = &data.value {
        if s.is_empty() || s.ends_with('\n') {
            print!("{s}")
        } else {
            println!("{s}")
        }
    } else {
        println!("{}", data.render(!a.has("json")))
    }
    Ok(())
}
