use crate::{cli::*, google::query};
/// The printed URL remains usable on a headless machine. Never pass a URL
/// through a shell or open a local file supplied by an authorization server.
pub(crate) fn launch_browser(raw: &str) -> bool {
    use std::process::{Command, Stdio};
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut cmd = Command::new(opener);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("AGENTIO_") {
            cmd.env_remove(key);
        }
    }
    let Ok(mut child) = cmd
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

pub fn authorize(
    svc: &str,
    manual: bool,
    port: u16,
    base: &str,
    mut params: Vec<(&str, String)>,
) -> Result<(String, String)> {
    let listener =
        tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| config(e.to_string()))?;
    let addr = listener
        .server_addr()
        .to_ip()
        .ok_or_else(|| config("Missing callback address"))?;
    let redirect = if svc == "Spotify" {
        format!("http://{addr}/callback")
    } else if svc == "Google" {
        format!("http://{addr}/")
    } else {
        format!("http://localhost:{}/callback", addr.port())
    };
    let state = crate::crypto::random_key();
    params.push(("redirect_uri", redirect.clone()));
    params.push(("state", state.clone()));
    let auth = query(base, &params);
    eprintln!("Open this URL to authorize {svc}:\n{auth}");
    if manual {
        let raw = prompt("Paste the redirect URL", true)?;
        return Ok((callback(&raw, &redirect, &state)?, redirect));
    }
    launch_browser(&auth);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let expected = url::Url::parse(&redirect).map_err(|_| config("Invalid callback address"))?;
    let origin = expected.origin().ascii_serialization();
    let req = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let timeout = || Error("AUTH_FAILED", "OAuth flow timed out after 5 minutes".into());
        if remaining.is_zero() {
            return Err(timeout());
        }
        let req = listener.recv_timeout(remaining)?.ok_or_else(timeout)?;
        if req.url().split('?').next() == Some(expected.path()) && req.method().as_str() == "GET" {
            break req;
        }
        let _ = req.respond(tiny_http::Response::from_string("Not found").with_status_code(404));
    };
    let code = callback(&format!("{origin}{}", req.url()), &redirect, &state);
    let (status, html) = match &code {
        Ok(_) => (
            200,
            "<html><body><h1>Authorization Successful!</h1><p>You can close this window and return to the terminal.</p></body></html>",
        ),
        Err(Error(_, msg)) if msg.starts_with("OAuth state") => (
            400,
            "<html><body><h1>State Mismatch</h1><p>You can close this window.</p></body></html>",
        ),
        Err(Error(_, msg)) if msg.starts_with("Missing authorization") => (
            400,
            "<html><body><h1>Missing Authorization Code</h1><p>You can close this window.</p></body></html>",
        ),
        _ => (
            400,
            "<html><body><h1>Authorization Failed</h1><p>You can close this window.</p></body></html>",
        ),
    };
    req.respond(
        tiny_http::Response::from_string(html)
            .with_status_code(status)
            .with_header(tiny_http::Header::from_bytes("Content-Type", "text/html").unwrap()),
    )?;
    Ok((code?, redirect))
}
pub(crate) fn callback(raw: &str, redirect: &str, state: &str) -> Result<String> {
    let bad = || Error("AUTH_FAILED", "Invalid OAuth callback".into());
    let url = url::Url::parse(raw).map_err(|_| bad())?;
    if raw.split_once('?').map(|s| s.0) != Some(redirect) {
        return Err(bad());
    }
    let mut code = None;
    let mut valid = false;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "state" if !valid && v == state => valid = true,
            "code" if code.is_none() && !v.is_empty() => code = Some(v.into_owned()),
            "error" | "code" | "state" => return Err(bad()),
            _ => (),
        }
    }
    if !valid {
        return Err(Error(
            "AUTH_FAILED",
            "OAuth state mismatch - possible CSRF attack".into(),
        ));
    }
    code.ok_or_else(|| {
        Error(
            "AUTH_FAILED",
            "Missing authorization code in OAuth callback".into(),
        )
    })
}
#[test]
fn validate_redirect() {
    let redirect = "http://localhost:9000/callback";
    for suffix in [
        "?code=a",
        "?state=bad&code=x",
        "?state=ok&state=ok&code=x",
        "/more?state=ok&code=y",
        "?state=ok&code=x&error=denied",
    ] {
        assert!(callback(&format!("{redirect}{suffix}"), redirect, "ok").is_err())
    }
    assert_eq!(
        callback(&format!("{redirect}?code=a%2Bb&state=ok"), redirect, "ok").unwrap(),
        "a+b"
    )
}

#[test]
#[ignore = "Docker dev image with a fake browser on PATH"]
fn compare_browser() {
    assert!(!launch_browser("file:///example"));
    assert!(!launch_browser("https://user:pass@example.test"));
    assert!(!launch_browser("javascript:void(0)"));
    for svc in ["Google", "Spotify", "GitHub"] {
        let (code, redirect) = authorize(
            svc,
            false,
            0,
            "https://example.test/authorize",
            vec![("client_id", "demo".into())],
        )
        .unwrap();
        assert_eq!(code, "fixture+code");
        assert!(redirect.ends_with(if svc == "Google" { "/" } else { "/callback" }));
    }
}
