use crate::{cli::*, google::query};
pub fn authorize(
    svc: &str,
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
    let redirect = format!("http://localhost:{}/callback", addr.port());
    let state = crate::crypto::random_key();
    params.push(("redirect_uri", redirect.clone()));
    params.push(("state", state.clone()));
    let auth = query(base, &params);
    eprintln!("Open this URL to authorize {svc}:\n{auth}");
    let req = listener
        .recv_timeout(std::time::Duration::from_secs(300))?
        .ok_or_else(|| Error("AUTH_FAILED", "Sign-in timed out".into()))?;
    let (path, params) = req.url().split_once('?').unwrap_or_default();
    let p = url::form_urlencoded::parse(params.as_bytes())
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    if path != "/callback" || p.get("state") != Some(&state) || !p.contains_key("code") {
        req.respond(tiny_http::Response::from_string("Sign-in failed").with_status_code(400))?;
        return Err(Error("AUTH_FAILED", "Invalid OAuth callback".into()));
    }
    req.respond(tiny_http::Response::from_string(
        "Return to Agentio to finish signing in.",
    ))?;
    Ok((p["code"].clone(), redirect))
}
