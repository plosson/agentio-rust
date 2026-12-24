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
        .map_err(|_| {
            Error(
                "NETWORK_ERROR",
                "Could not reach the Dropbox token endpoint".into(),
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
                detail = detail.replace(value, "[redacted]")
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
    let expires = v["expires_in"]
        .as_i64()
        .unwrap_or(14400)
        .checked_mul(1000)
        .and_then(|ms| chrono::Utc::now().timestamp_millis().checked_add(ms))
        .ok_or_else(|| config("Invalid Dropbox token lifetime"))?;
    credentials["expiryDate"] = expires.into();
    Ok(credentials)
}

pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if !policy.due(c["expiryDate"].as_i64(), true) || text(c, "refreshToken").is_empty() {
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
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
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
    let app = match a.get("app-key") {
        Some(key) => key.trim().to_owned(),
        None => {
            eprintln!("From your app at https://www.dropbox.com/developers/apps (Settings tab)");
            prompt("? App key", false)?
        }
    };
    if app.is_empty() {
        return Err(invalid("App key is required"));
    }
    let verifier = crate::keys::random::<48>();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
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
    let code = prompt("? Code Dropbox shows after you allow access", true)?;
    if code.is_empty() {
        return Err(invalid(
            "Code Dropbox shows after you allow access is required",
        ));
    }
    if !renewal {
        eprintln!("\nExchanging the authorisation code...")
    }
    let mut c = initial_at(TOKEN_URL, &app, &code, &verifier)?;
    if !renewal {
        eprintln!("Validating access...")
    }
    let info = Api::new(&c)?.rpc("users/get_current_account", Value::Null)?;
    c["accountId"] = info["account_id"].clone();
    c["email"] = info["email"].clone();
    c["name"] = text(&info["name"], "display_name").into();
    let summary = format!(
        "Account: {} <{}>\nTest with: agentio dropbox list",
        text(&c, "name"),
        text(&c, "email")
    );
    profiles::add(store, a, "dropbox", text(&info, "email"), c, Some(&summary))?;
    Ok(())
}
