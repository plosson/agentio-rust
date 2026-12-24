use crate::{cli::*, google::query};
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
    let req = listener
        .recv_timeout(std::time::Duration::from_secs(300))?
        .ok_or_else(|| Error("AUTH_FAILED", "Sign-in timed out".into()))?;
    let origin = url::Url::parse(&redirect)
        .unwrap()
        .origin()
        .ascii_serialization();
    let code = callback(&format!("{origin}{}", req.url()), &redirect, &state);
    if code.is_err() {
        req.respond(tiny_http::Response::from_string("Sign-in failed").with_status_code(400))?;
    } else {
        req.respond(tiny_http::Response::from_string(
            "Return to Agentio to finish signing in.",
        ))?;
    }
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
    code.filter(|_| valid).ok_or_else(bad)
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
