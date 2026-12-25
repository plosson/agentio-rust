use super::*;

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
    Ok((host, port))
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
