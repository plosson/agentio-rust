use super::*;
use std::{io::ErrorKind, net::ToSocketAddrs};

pub(super) fn resolve(a: &Args) -> Result<(String, u16)> {
    let option = |flag: &str, var: &str, default: &str| {
        a.get(flag)
            .map(str::to_owned)
            .or_else(|| env::var(var).ok().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| default.to_owned())
            .trim_matches(js_space)
            .to_owned()
    };
    let host = option("host", "AGENTIO_DAEMON_HOST", "0.0.0.0");
    if host.is_empty() {
        return Err(invalid(
            "The daemon host is empty\nSuggestion: Use --host 127.0.0.1 to listen on this machine only",
        ));
    }
    let raw = option("port", "AGENTIO_DAEMON_PORT", "7890");
    let port = raw.parse::<u16>().ok()
        .filter(|_| raw.len() <= 5 && raw.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(format!(
            "Invalid daemon port: {raw}\nSuggestion: Use a number from 0 to 65535; 0 lets the system pick a free port"
        )))?;
    // Accept the IPv6 URL spelling, but bracket the address only once
    // when recording the URL for local clients.
    let host = match host.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        Some(ip) if ip.parse::<std::net::Ipv6Addr>().is_ok() => ip.to_owned(),
        _ => host,
    };
    Ok((host, port))
}

pub(super) fn listen(host: &str, port: u16) -> Result<Server> {
    let failed = |reason: String| {
        config(format!(
            "Cannot listen on {host}:{port}: {reason}\nSuggestion: Pick another port with --port (0 picks a free one), or stop what is using it"
        ))
    };
    // Bind only the first resolved address, as Bun does. Falling back to
    // another interface could publish a URL pointing at the existing listener.
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|e| {
            let message = e.to_string();
            failed(match crate::services::lookup_error_code(&message) {
                Some(code) => format!("getaddrinfo {code} {host}"),
                None => message,
            })
        })?
        .next()
        .ok_or_else(|| failed(format!("getaddrinfo ENOTFOUND {host}")))?;
    Server::http(addr).map_err(|e| {
        failed(match e.kind() {
            ErrorKind::AddrInUse => format!("Failed to start server. Is port {port} in use?"),
            ErrorKind::AddrNotAvailable => "EADDRNOTAVAIL: address not available, listen".into(),
            _ => e.to_string(),
        })
    })
}

pub(super) fn url(host: &str, port: u16) -> String {
    match host {
        "0.0.0.0" | "::" => format!("http://127.0.0.1:{port}"),
        h if h.contains(':') => format!("http://[{h}]:{port}"),
        _ => format!("http://{host}:{port}"),
    }
}

#[test]
fn client_urls() {
    assert_eq!(url("0.0.0.0", 7890), "http://127.0.0.1:7890");
    assert_eq!(url("::", 7890), "http://127.0.0.1:7890");
    assert_eq!(url("::1", 5000), "http://[::1]:5000");
    assert_eq!(url("localhost", 80), "http://localhost:80");
}
