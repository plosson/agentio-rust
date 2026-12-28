//! Dropbox displays a short-lived sign-in code instead of redirecting to localhost.
use super::*;

const ACCOUNT_FIELDS: [&str; 3] = ["accountId", "email", "name"];
const TOKEN_URL: &str = "https://api.dropboxapi.com/oauth2/token";
const SCOPES: &str = "account_info.read files.metadata.read files.content.read files.content.write sharing.read sharing.write";
pub(super) fn authorize_url(key: &str, challenge: &str) -> String {
    let mut url = url::Url::parse("https://www.dropbox.com/oauth2/authorize").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", key),
        ("response_type", "code"),
        ("token_access_type", "offline"),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("scope", SCOPES),
    ]);
    url.into()
}
fn exchange(
    endpoint: &str,
    mut credentials: Value,
    fields: &[(&str, &str)],
    initial: bool,
) -> Result<Value> {
    let mut response = post(&agent(), endpoint, None, &Value::Null, Body::Token(fields))?;
    let status = response.status();
    let keys = &["access_token", "refresh_token", "account_id", "expires_in"];
    let raw = crate::services::response::read(
        response.body_mut(),
        1024 * 1024,
        "Dropbox token",
        if status.is_success() { keys } else { &[] },
    )?;
    let raw = fetch_text(&raw);
    let parsed = crate::oauth::parse_grant(&raw, keys);
    if !status.is_success() || parsed.is_err() {
        let detail = crate::oauth::token_diagnostic(&raw, crate::oauth::private_fields(fields));
        if status.is_success() {
            return Err(Error(
                "API_ERROR",
                format!("Dropbox returned an unexpected token response: {detail}"),
            ));
        }
        let hint = if status.as_u16() == 400 {
            "\nSuggestion: Authorisation codes are single-use and short-lived - request a fresh one"
        } else {
            ""
        };
        return Err(Error(
            http_code(status.as_u16()),
            format!(
                "Dropbox token request failed ({}): {detail}{hint}",
                status.as_u16()
            ),
        ));
    }
    let v = parsed.unwrap();
    if v.is_null() {
        let field = if initial {
            "data.refresh_token"
        } else {
            "data.access_token"
        };
        return Err(js_missing_object(Some(&v), field));
    }
    if initial {
        if text(&v, "refresh_token").is_empty() {
            return Err(Error("AUTH_FAILED","Dropbox did not return a refresh token\nSuggestion: The authorisation URL must include token_access_type=offline - retry: agentio dropbox profile add".into()));
        }
        credentials["refreshToken"] = v["refresh_token"].clone();
        if let Some(id) = v.get("account_id") {
            credentials["accountId"] = id.clone()
        }
    }
    if text(&v, "access_token").is_empty() {
        return Err(Error("AUTH_FAILED", "Missing Dropbox access token".into()));
    }
    credentials["accessToken"] = v["access_token"].clone();
    credentials["expiryDate"] = crate::lifecycle::token_expiry(&v);
    Ok(credentials)
}

pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if !policy.due(c.get("expiryDate"), true) || !js_truthy(&c["refreshToken"]) {
        return Ok(None);
    }
    refresh_at(TOKEN_URL, c).map(Some)
}
pub(super) fn refresh_at(endpoint: &str, c: &Value) -> Result<Value> {
    // Dropbox keeps the original refresh token and account metadata.
    exchange(
        endpoint,
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &js_field(c, "refreshToken")),
            ("client_id", &js_field(c, "appKey")),
        ],
        false,
    )
}
pub(super) fn initial_at(endpoint: &str, app: &str, code: &str, verifier: &str) -> Result<Value> {
    exchange(
        endpoint,
        json!({"appKey":app}),
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", app),
            ("code_verifier", verifier),
        ],
        true,
    )
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    if !js_truthy(&c["appKey"]) {
        return Err(Error("AUTH_FAILED", "Dropbox app key is missing".into()));
    }
    eprintln!("\nRe-authenticating dropbox / {id}...");
    // A stored key is already configured. Coerce it only for the OAuth request.
    let mut next = sign_in(a, &js_field(c, "appKey"), true)?;
    next["appKey"] = c["appKey"].clone();
    eprintln!("  Done ({})", interpolate_field(&next, "email")?);
    // The new account replaces all identity fields, even if an old field
    // was omitted by the latest response. Preserve unrelated profile data.
    if let (Some(old), Some(new)) = (c.as_object(), next.as_object_mut()) {
        for (key, value) in old {
            if !ACCOUNT_FIELDS.contains(&key.as_str()) {
                new.entry(key).or_insert_with(|| value.clone());
            }
        }
    }
    Ok(next)
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    eprintln!("\nDropbox Setup\n");
    eprintln!("Prerequisite: create an app at https://www.dropbox.com/developers/apps");
    eprintln!("  1. Choose \"Scoped access\" and \"Full Dropbox\"");
    eprintln!("  2. On the Permissions tab enable: account_info.read, files.metadata.read,");
    eprintln!("     files.content.read, files.content.write, sharing.read, sharing.write");
    eprintln!("  3. Copy the App key from the Settings tab\n");
    eprintln!("No redirect URI is needed - Dropbox shows the code in the browser.\n");
    let app = setup::answer_or_ask(
        &json!({"label":"App key","kind":"text","help":"From your app at https://www.dropbox.com/developers/apps (Settings tab)"}),
        a.get("app-key"),
    )?;
    let c = sign_in(a, &app, false)?;
    let summary = format!(
        "Account: {} <{}>\nTest with: agentio dropbox list",
        interpolate_field(&c, "name")?,
        interpolate_field(&c, "email")?
    );
    Ok(profiles::SetupResult::from_suggestion(
        c.get("email").cloned(),
        c,
        Some(&summary),
    ))
}

fn sign_in(a: &Args, app: &str, renewal: bool) -> Result<Value> {
    #[cfg(test)]
    if let Ok(base) = std::env::var("DROPBOX_FIXTURE") {
        assert!(base.starts_with("http://127.0.0.1:"));
        return sign_in_at(
            a,
            app,
            renewal,
            &format!("{base}/oauth2/token"),
            &format!("{base}/2"),
        );
    }
    sign_in_at(a, app, renewal, TOKEN_URL, RPC)
}

fn sign_in_at(a: &Args, app: &str, renewal: bool, token_url: &str, rpc: &str) -> Result<Value> {
    let (verifier, challenge) = crate::oauth::pkce();
    let url = authorize_url(app, &challenge);
    if !renewal {
        eprintln!("\nAuthorise the app in your browser:")
    }
    eprintln!("  {url}\n");
    if !renewal {
        eprintln!("After approving, Dropbox displays an authorisation code to copy.\n")
    }
    if !a.has("no-browser") {
        crate::oauth::launch_browser(&url);
    }
    let code =
        setup::ask(&json!({"label":"Code Dropbox shows after you allow access","kind":"secret"}))?;
    if !renewal {
        eprintln!("\nExchanging the authorisation code...")
    }
    let mut c = initial_at(token_url, app, &code, &verifier)?;
    if !renewal {
        eprintln!("Validating access...")
    }
    let mut api = Api::new(&c)?;
    api.rpc = rpc;
    let info = api.account()?;
    for key in ACCOUNT_FIELDS {
        if let Some(value) = info.get(key) {
            c[key] = value.clone();
        } else if let Some(fields) = c.as_object_mut() {
            fields.remove(key);
        }
    }
    Ok(c)
}
