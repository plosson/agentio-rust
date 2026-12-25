use crate::cli::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::{fs, io::Read, time::Duration};

pub fn encode_component(r: &str) -> String {
    const ESC: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~')
        .remove(b'!')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')')
        .remove(b'*');
    utf8_percent_encode(r, ESC).to_string()
}
pub fn input(file: &str) -> Result<String> {
    if file != "-" {
        return Ok(fs::read_to_string(file)?);
    }
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s)
}
pub fn request(method: &str, url: &str, token: Option<&str>, body: Value) -> Result<Value> {
    request_meta(method, url, token, body).map(|(_, _, v)| v)
}
pub fn request_meta(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<(u16, ureq::http::HeaderMap, Value)> {
    let mut res = request_raw(method, url, token, body)?;
    let status = res.status().as_u16();
    let raw = res
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|_| Error("API_ERROR", "Cannot read response".into()))?;
    if !(200..300).contains(&status) {
        let code = match status {
            401 => "AUTH_FAILED",
            403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            429 => "RATE_LIMITED",
            _ => "API_ERROR",
        };
        return Err(Error(code, format!("Service returned HTTP {status}")));
    }
    if raw.trim() == "ok" || raw.is_empty() {
        return Ok((status, res.headers().clone(), json!({"ok":true})));
    }
    serde_json::from_str(&raw)
        .map(|v| (status, res.headers().clone(), v))
        .map_err(|_| Error("API_ERROR", "Invalid JSON response".into()))
}

pub(crate) fn request_raw(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<ureq::http::Response<ureq::Body>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    macro_rules! auth {
        ($req:expr) => {{
            let req = $req.header("Accept", "application/json");
            if let Some(token) = token {
                req.header("Authorization", format!("Bearer {token}"))
            } else {
                req
            }
        }};
    }
    match method {
        "GET" => auth!(agent.get(url)).call(),
        "PUT" => auth!(agent.put(url))
            .header("Content-Type", "application/json")
            .send_json(body),
        "POST" if body.is_null() => auth!(agent.post(url)).send_empty(),
        "POST" => auth!(agent.post(url))
            .header("Content-Type", "application/json")
            .send_json(body),
        "PATCH" if body.is_null() => auth!(agent.patch(url)).send_empty(),
        "PATCH" => auth!(agent.patch(url))
            .header("Content-Type", "application/json")
            .send_json(body),
        "DELETE" => auth!(agent.delete(url)).call(),
        _ => return Err(invalid("Unsupported HTTP method")),
    }
    .map_err(|_| Error("NETWORK_ERROR", "Service request failed".into()))
}
