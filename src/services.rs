use crate::cli::*;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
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
/// Service clients handle status codes and redirects themselves so a
/// credential never follows an HTTP redirect implicitly.
pub(crate) fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

pub(crate) fn request_raw(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Value,
) -> Result<ureq::http::Response<ureq::Body>> {
    let agent = http_agent(Duration::from_secs(60));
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

/// Static fetch diagnostics shared by provider requests and the vault hub.
pub(crate) fn transport_detail(error: ureq::Error) -> &'static str {
    // Do not include raw errors which can contain bearer headers or paths.
    match error {
        ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            ": ECONNREFUSED: Unable to connect. Is the computer able to access the url?"
        }
        ureq::Error::Io(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            ": ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch()"
        }
        ureq::Error::Timeout(_) => ": The operation timed out.",
        _ => "",
    }
}

pub(crate) fn http_code(status: u16) -> &'static str {
    match status {
        401 => "AUTH_FAILED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RATE_LIMITED",
        _ => "API_ERROR",
    }
}
