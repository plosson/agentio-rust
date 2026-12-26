use crate::{cli::*, profiles};
use serde_json::{Value, json};
pub(crate) const API: &str = "https://api.github.com";
mod client;
pub(crate) use client::Client;

pub fn validate(_: &str, c: &Value) -> Result<Option<Value>> {
    #[cfg(test)]
    let fixture = crate::status::fixture("");
    #[cfg(test)]
    let base = fixture.as_deref().unwrap_or(API);
    #[cfg(not(test))]
    let base = API;
    let user = Client::with_token(&js_field(c, "accessToken")).user(base)?;
    if user.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating '(await this.getUser()).login')".into(),
        ));
    }
    // Status preserves an omitted field separately from an explicit null.
    Ok(user.get("login").cloned())
}
fn sign_in(
    api: &str,
    endpoint: &str,
    id: &str,
    secret: &str,
    code: &str,
    redirect: &str,
) -> Result<Value> {
    let access = client::exchange(endpoint, id, secret, code, redirect)?;
    let user = Client::new(&access)?.user(api)?;
    if user.is_null() {
        return Err(Error(
            "UNKNOWN_ERROR",
            "null is not an object (evaluating 'user.login')".into(),
        ));
    }
    let mut credentials = json!({"accessToken":access});
    if let Some(login) = user.get("login") {
        credentials["username"] = login.clone();
    }
    if let Some(email) = user.get("email") {
        credentials["email"] = email.clone();
    }
    Ok(credentials)
}
pub fn renew(a: &Args, id: &str, _: &Value) -> Result<Value> {
    eprintln!("\nRe-authenticating github / {id}...");
    let next = profiles::renew_via_setup(a, id, &[])?;
    eprintln!("  Done ({})", js_field(&next, "username"));
    Ok(next)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    if !a.has("renewal") {
        eprintln!("\nGitHub Setup\n");
        eprintln!("This will open your browser to authorize agentio with GitHub.");
        eprintln!("You will need to grant access to repositories where you want to set secrets.\n");
    }
    let setting = |k: &str| {
        std::env::var(k)
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| config(format!("Set {k} for GitHub OAuth")))
    };
    let id = setting("AGENTIO_GITHUB_CLIENT_ID")?;
    let secret = setting("AGENTIO_GITHUB_CLIENT_SECRET")?;
    let (code, redirect) = crate::oauth::authorize(
        "GitHub",
        a.has("no-browser"),
        0,
        "https://github.com/login/oauth/authorize",
        vec![("client_id", id.clone()), ("scope", "repo".into())],
    )?;
    let endpoints = (API, "https://github.com/login/oauth/access_token");
    #[cfg(test)]
    let fixture = std::env::var("GH_FIXTURE").ok().map(|base| {
        assert!(base.starts_with("http://127.0.0.1:"));
        let url = format!("{base}/login/oauth/access_token");
        (base, url)
    });
    #[cfg(test)]
    let endpoints = fixture
        .as_ref()
        .map(|(api, token)| (api.as_str(), token.as_str()))
        .unwrap_or(endpoints);
    let credentials = sign_in(endpoints.0, endpoints.1, &id, &secret, &code, &redirect)?;
    let login = js_field(&credentials, "username");
    if !a.has("renewal") {
        let extra = if js_truthy(&credentials["email"]) {
            format!(" ({})", js_field(&credentials, "email"))
        } else {
            String::new()
        };
        eprintln!("\nAuthenticated as: {login}{extra}");
    }
    // Only the implicit profile name goes through Bun's string validation.
    if a.get("profile").is_none_or(|name| name.is_empty()) {
        match credentials.get("username") {
            Some(Value::String(_)) => {}
            missing @ (None | Some(Value::Null)) => {
                return Err(js_missing_object(missing, "profileName.trim"));
            }
            _ => return Err(Error(
                "UNKNOWN_ERROR",
                "profileName.trim is not a function. (In 'profileName.trim()', 'profileName.trim' is undefined)".into(),
            )),
        }
    }
    Ok(profiles::SetupResult::new(
        &login,
        credentials,
        Some(r#"Install secrets: agentio github install owner/repo"#),
    ))
}
#[cfg(test)]
mod comparison;
