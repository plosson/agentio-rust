use crate::{cli::*, plugins::Context, profiles};
use serde_json::{Value, json};
use std::time::Duration;
pub(crate) fn validate_url(url: &str) -> Result<()> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| invalid("Invalid pager URL"))?;
    if uri.authority().is_none_or(|a| a.as_str().contains('@'))
        || uri.query().is_some()
        || url.contains('#')
        || !matches!(
            (uri.scheme_str(), uri.host()),
            (Some("https"), Some(_)) | (Some("http"), Some("localhost" | "127.0.0.1" | "[::1]"))
        )
        || !uri
            .path()
            .strip_prefix("/p/")
            .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err(invalid("Invalid pager URL"));
    }
    Ok(())
}
pub(crate) fn post(url: &str, input: Option<Value>, key: Option<&str>) -> Result<Value> {
    validate_url(url)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut req = agent
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json");
    if let Some(key) = key {
        req = req.header("Idempotency-Key", key)
    }
    let check = input.is_none();
    let mut response = req
        .send(
            input
                .map(|v| v.to_string())
                .unwrap_or_else(|| "{".into())
                .as_str(),
        )
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach Pocket Pager".into()))?;
    let status = response.status().as_u16();
    match status {
        400 if check => Ok(Value::Null),
        400 | 413 => Err(invalid("Pocket Pager refused the page: invalid request")),
        404 => Err(Error(
            "NOT_FOUND",
            "Pocket Pager does not know this pager URL".into(),
        )),
        429 => Err(Error("RATE_LIMITED", "Pocket Pager: too many pages".into())),
        200..=299 if !check => response
            .body_mut()
            .read_json::<Value>()
            .ok()
            .filter(|v| v["id"].is_string() && v["view_url"].is_string())
            .ok_or_else(|| {
                Error(
                    "API_ERROR",
                    "Pocket Pager accepted the page but its answer could not be read".into(),
                )
            }),
        _ => Err(Error(
            "API_ERROR",
            format!("Pocket Pager answered {status}"),
        )),
    }
}
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let url = a.get("url").ok_or_else(|| invalid("Missing --url"))?.trim();
    post(url, None, None)?;
    let parsed = url::Url::parse(url).map_err(|_| invalid("Invalid pager URL"))?;
    let host = &parsed[url::Position::BeforeHost..url::Position::AfterPort];
    profiles::add(
        store,
        a,
        "pagerio",
        "default",
        json!({"url":url}),
        Some(&format!("Connected to Pocket Pager at {host}")),
    )?;
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let mut body = json!({});
    for (flag, k) in [
        ("message", "message"),
        ("title", "title"),
        ("details", "details"),
        ("link", "url"),
        ("group", "group"),
    ] {
        if let Some(s) = if flag == "message" {
            a.pos.first().map(String::as_str)
        } else {
            a.get(flag)
        } {
            if s.trim().is_empty() {
                return Err(invalid(format!("{flag} cannot be empty")));
            }
            body[k] = s.trim().into()
        }
    }
    let key = a.get("idempotency-key").map(str::trim);
    if key == Some("") {
        return Err(invalid("--idempotency-key cannot be empty"));
    }
    ctx.writable("send a page")?;
    let url = ctx.credentials["url"]
        .as_str()
        .ok_or_else(|| config("Missing pager URL"))?;
    let v = post(url, Some(body), key)?;
    if a.has("json") {
        println!("{v:#}")
    } else {
        println!(
            "Page sent\n  ID: {}\n  View: {}",
            v["id"].as_str().unwrap(),
            v["view_url"].as_str().unwrap()
        )
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let raw = crate::google::text(c, "url");
    post(raw, None, None)?;
    let url = url::Url::parse(raw).map_err(|_| invalid("Invalid pager URL"))?;
    Ok(url[url::Position::BeforeHost..url::Position::AfterPort].into())
}
