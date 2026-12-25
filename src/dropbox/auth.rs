//! Dropbox displays a short-lived sign-in code instead of redirecting to localhost.
use super::*;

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
    let mut response = agent()
        .post(endpoint)
        .header("Accept", "application/json")
        .send_form(fields.iter().copied())
        .map_err(|error| {
            let reason = crate::services::fetch_reason(endpoint, error)
                .unwrap_or_else(|| "Request failed".into());
            Error(
                "NETWORK_ERROR",
                format!("Could not reach the Dropbox token endpoint: {reason}"),
            )
        })?;
    let status = response.status();
    let raw = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .map_err(|_| Error("API_ERROR", "Invalid Dropbox token response".into()))?;
    let parsed = serde_json::from_str::<Value>(&raw);
    if !status.is_success() || parsed.is_err() {
        let mut detail = raw;
        for (key, value) in fields {
            if matches!(*key, "code" | "code_verifier" | "refresh_token") && !value.is_empty() {
                let encoded: String =
                    url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
                detail = detail
                    .replace(&encoded, "[redacted]")
                    .replace(value, "[redacted]")
            }
        }
        if let Ok(v) = &parsed {
            for key in ["access_token", "refresh_token"] {
                let value = text(v, key);
                if !value.is_empty() {
                    detail = detail.replace(value, "[redacted]")
                }
            }
        }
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
    if !policy.due(c.get("expiryDate"), true) || text(c, "refreshToken").is_empty() {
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
            ("refresh_token", text(c, "refreshToken")),
            ("client_id", text(c, "appKey")),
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
    let key = text(c, "appKey");
    if key.is_empty() {
        return Err(Error("AUTH_FAILED", "Dropbox app key is missing".into()));
    }
    eprintln!("\nRe-authenticating dropbox / {id}...");
    let next = profiles::renew_via_setup(a, id, &[("app-key", key)])?;
    eprintln!("  Done ({})", text(&next, "email"));
    Ok(profiles::merge_renewal(c, next))
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    #[cfg(test)]
    if let Ok(base) = std::env::var("DROPBOX_FIXTURE") {
        assert!(base.starts_with("http://127.0.0.1:"));
        return setup_at(a, &format!("{base}/oauth2/token"), &format!("{base}/2"));
    }
    setup_at(a, TOKEN_URL, RPC)
}

fn setup_at(a: &Args, token_url: &str, rpc: &str) -> Result<profiles::SetupResult> {
    let renewal = a.has("renewal");
    if !renewal {
        eprintln!("\nDropbox Setup\n");
        eprintln!("Prerequisite: create an app at https://www.dropbox.com/developers/apps");
        eprintln!("  1. Choose \"Scoped access\" and \"Full Dropbox\"");
        eprintln!("  2. On the Permissions tab enable: account_info.read, files.metadata.read,");
        eprintln!("     files.content.read, files.content.write, sharing.read, sharing.write");
        eprintln!("  3. Copy the App key from the Settings tab\n");
        eprintln!("No redirect URI is needed - Dropbox shows the code in the browser.\n");
    }
    let app = setup::answer_or_ask(
        &json!({"label":"App key","kind":"text","help":"From your app at https://www.dropbox.com/developers/apps (Settings tab)"}),
        a.get("app-key"),
    )?;
    let (verifier, challenge) = crate::oauth::pkce();
    let url = authorize_url(&app, &challenge);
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
    let mut c = initial_at(token_url, &app, &code, &verifier)?;
    if !renewal {
        eprintln!("Validating access...")
    }
    let mut api = Api::new(&c)?;
    api.rpc = rpc;
    let info = api.rpc("users/get_current_account", Value::Null)?;
    c["accountId"] = info["account_id"].clone();
    c["email"] = info["email"].clone();
    c["name"] = text(&info["name"], "display_name").into();
    let summary = format!(
        "Account: {} <{}>\nTest with: agentio dropbox list",
        text(&c, "name"),
        text(&c, "email")
    );
    Ok(profiles::SetupResult::new(
        text(&info, "email"),
        c,
        Some(&summary),
    ))
}
