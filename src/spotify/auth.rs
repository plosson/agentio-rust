//! Spotify PKCE setup, reauthentication and refresh-token rotation.
use super::*;
const READ: &str = "user-read-private user-library-read user-follow-read playlist-read-private playlist-read-collaborative user-top-read user-read-recently-played user-read-playback-state user-read-currently-playing user-read-playback-position";
const WRITE: &str = "user-library-modify user-follow-modify playlist-modify-public playlist-modify-private ugc-image-upload user-modify-playback-state";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
fn expired() -> Error {
    Error("AUTH_EXPIRED","Spotify sign-in has expired (Spotify requires signing in again every 6 months).\nSuggestion: Re-authenticate with: agentio profile reauth spotify".into())
}
fn tokens(endpoint: &str, mut c: Value, fields: &[(&str, &str)]) -> Result<Value> {
    let mut res = http()
        .post(endpoint)
        .header("Accept", "application/json")
        .send_form(fields.iter().copied())
        .map_err(|_| Error("NETWORK_ERROR", "Cannot connect to Spotify".into()))?;
    let status = res.status();
    let raw = res
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_string()
        .map_err(|_| config("Invalid Spotify token response"))?;
    let parsed = serde_json::from_str::<Value>(&raw);
    let valid_json = parsed.is_ok();
    let v = parsed.unwrap_or_default();
    if !valid_json || !status.is_success() || !text(&v, "error").is_empty() {
        let reason = ["error_description", "error"]
            .into_iter()
            .map(|k| text(&v, k))
            .find(|s| !s.is_empty())
            .unwrap_or(&raw);
        if valid_json
            && (v["error"] == "invalid_grant"
                || reason.to_ascii_lowercase().contains("invalid_grant"))
        {
            return Err(expired());
        }
        let mut detail = reason.to_owned();
        for (key, value) in fields {
            if matches!(*key, "code" | "refresh_token" | "code_verifier") && !value.is_empty() {
                detail = detail.replace(value, "[redacted]");
            }
        }
        for key in ["access_token", "refresh_token"] {
            let value = text(&v, key);
            if !value.is_empty() {
                detail = detail.replace(value, "[redacted]")
            }
        }
        let code = match status.as_u16() {
            401 => "AUTH_FAILED",
            403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            429 => "RATE_LIMITED",
            _ => "API_ERROR",
        };
        let hint = if valid_json && status.as_u16() == 400 {
            "\nSuggestion: Authorisation codes are single-use and short-lived — request a fresh one"
        } else {
            ""
        };
        return Err(Error(
            code,
            format!(
                "Spotify token request failed ({}): {detail}{hint}",
                status.as_u16()
            ),
        ));
    }
    if text(&v, "access_token").is_empty() {
        return Err(config("Missing Spotify access token"));
    }
    c["accessToken"] = v["access_token"].clone();
    if !text(&v, "refresh_token").is_empty() {
        c["refreshToken"] = v["refresh_token"].clone()
    }
    if text(&c, "refreshToken").is_empty() {
        return Err(Error("AUTH_FAILED","Spotify did not return a refresh token\nSuggestion: Retry: agentio spotify profile add".into()));
    }
    let now = Utc::now().timestamp_millis();
    c["expiryDate"] = v["expires_in"]
        .as_i64()
        .unwrap_or(3600)
        .checked_mul(1000)
        .and_then(|ms| now.checked_add(ms))
        .ok_or_else(|| config("Invalid Spotify token lifetime"))?
        .into();
    if let Some(scope) = v["scope"].as_str().filter(|s| !s.is_empty()) {
        c["scopes"] = json!(scope.split_whitespace().collect::<Vec<_>>())
    }
    Ok(c)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh_at(c, policy, TOKEN_URL)
}
fn refresh_at(
    c: &Value,
    policy: crate::lifecycle::Refresh,
    endpoint: &str,
) -> Result<Option<Value>> {
    if text(c, "clientId").is_empty()
        || text(c, "refreshToken").is_empty()
        || !policy.due(c["expiryDate"].as_i64(), true)
    {
        return Ok(None);
    }
    if expiry(c).is_ok_and(|end| Utc::now() >= end) {
        return Err(expired());
    }
    tokens(
        endpoint,
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("client_id", text(c, "clientId")),
            ("refresh_token", text(c, "refreshToken")),
        ],
    )
    .map(Some)
}
const PORT: u16 = 3010;
const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
// Headless Spotify approval uses the registered callback address without
// opening a local port. The browser may be on another machine.
fn manual_authorization(mut params: Vec<(&str, String)>) -> Result<(String, String)> {
    let redirect = format!("http://127.0.0.1:{PORT}/callback");
    let state = crate::crypto::random_key();
    params.push(("redirect_uri", redirect.clone()));
    params.push(("state", state.clone()));
    eprintln!(
        "\nOpen this URL in a browser on any machine:\n\n  {}\n",
        query(AUTHORIZE_URL, &params)
    );
    eprintln!(
        "After approving, the browser is redirected to a 127.0.0.1 address that may fail to load.\nCopy the full address bar contents and paste them here.\n"
    );
    let raw = prompt(
        "? Address the browser was sent to (or just the code)",
        false,
    )?;
    if raw.is_empty() {
        return Err(invalid(
            "Address the browser was sent to (or just the code) is required",
        ));
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        let parsed=url::Url::parse(&raw).map_err(|_|invalid("Could not parse the pasted redirect URL\nSuggestion: Copy the whole address bar, starting with http://"))?;
        let param = |name: &str| {
            parsed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        if let Some(err) = param("error") {
            let detail = param("error_description")
                .map(|v| format!(" - {v}"))
                .unwrap_or_default();
            return Err(Error(
                "AUTH_FAILED",
                format!("Spotify denied the authorization: {err}{detail}"),
            ));
        }
        if param("state").as_deref() != Some(&state) {
            return Err(Error(
                "AUTH_FAILED",
                "OAuth state mismatch - possible CSRF attack".into(),
            ));
        }
        return Ok((crate::oauth::callback(&raw, &redirect, &state)?, redirect));
    }
    Ok((raw, redirect))
}
fn signin(client: &str, ro: bool, manual: bool, validate_setup: bool) -> Result<Value> {
    let scope = if ro {
        READ.into()
    } else {
        format!("{READ} {WRITE}")
    };
    let verifier = crate::keys::random::<48>();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let params = vec![
        ("client_id", client.to_owned()),
        ("response_type", "code".into()),
        ("scope", scope),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".into()),
    ];
    let (code, redirect) = if manual {
        manual_authorization(params)?
    } else {
        crate::oauth::authorize("Spotify", false, PORT, AUTHORIZE_URL, params)?
    };
    let mut c = tokens(
        TOKEN_URL,
        json!({"clientId":client,"readOnly":ro,"scopes":[]}),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("client_id", client),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
        ],
    )?;
    c["authorizedAt"] = Utc::now()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .into();
    if validate_setup {
        eprintln!("Validating access...")
    }
    let user = Api::new(&c).get("/me")?;
    c["userId"] = user["id"].clone();
    c["displayName"] = user["display_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(text(&user, "id"))
        .into();
    Ok(c)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    let client = text(c, "clientId");
    if client.is_empty() {
        return Err(Error("AUTH_FAILED","Spotify client ID is missing\nSuggestion: Re-add the profile: agentio spotify profile add".into()));
    }
    eprintln!("\nRe-authenticating spotify / {id}...");
    let mut next = signin(client, c["readOnly"] == true, a.has("no-browser"), false)?;
    if next["scopes"].as_array().is_some_and(Vec::is_empty) && c["scopes"].is_array() {
        next["scopes"] = c["scopes"].clone();
    }
    eprintln!("  Done ({})", text(&next, "displayName"));
    Ok(profiles::merge_renewal(c, next))
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    eprintln!("\nSpotify Setup\n");
    eprintln!(
        "\nCreate a Spotify app (Development Mode; Premium required for the app owner):\n\n  1. Go to https://developer.spotify.com/dashboard and click Create app.\n  2. Under Redirect URIs, add http://127.0.0.1:3010/callback exactly.\n  3. Under Which API/SDKs are you planning to use, select Web API.\n  4. Copy the Client ID. agentio does not need the client secret.\n  5. To let another person use the app, add their Spotify email under User Management (max 5).\n"
    );
    let id = match a.get("client-id") {
        Some(value) => value.trim().to_owned(),
        None => prompt("? Client ID", false)?,
    };
    if id.is_empty() {
        return Err(invalid("Client ID is required"));
    }
    if a.has("read-only") {
        eprintln!("\nRequesting read scopes only (--read-only).\n")
    } else {
        eprintln!("\nRequesting read and write scopes (including playback control).\n")
    }

    let c = signin(&id, a.has("read-only"), a.has("no-browser"), true)?;
    let name = text(&c, "userId").to_owned();
    let info = format!(
        "Account: {} ({name})\nSign-in expires: {}\nTest with: agentio spotify account",
        text(&c, "displayName"),
        expiry(&c)?.to_rfc3339_opts(SecondsFormat::Millis, true)
    );
    profiles::add(store, a, "spotify", &name, c, Some(&info))?;
    Ok(())
}
pub(crate) fn expiry(c: &Value) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text(c, "authorizedAt"))
        .ok()
        .and_then(|d| d.with_timezone(&Utc).checked_add_days(Days::new(182)))
        .ok_or_else(|| config("Invalid Spotify sign-in date"))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    let expires = expiry(c)?;
    let days = expires.signed_duration_since(Utc::now());
    if days <= chrono::Duration::zero() {
        return Err(Error(
            "AUTH_EXPIRED",
            format!(
                "Spotify sign-in expired on {} — reauth required",
                expires.to_rfc3339_opts(SecondsFormat::Millis, true)
            ),
        ));
    }
    let v = Api::new(c).get("/me")?;
    let mut name = v["display_name"]
        .as_str()
        .unwrap_or(text(&v, "id"))
        .to_owned();
    if days <= chrono::Duration::days(14) {
        name.push_str(&format!(
            " ⚠ sign-in expires {}",
            expires.to_rfc3339_opts(SecondsFormat::Millis, true)
        ))
    }
    Ok(name)
}

#[cfg(test)]
mod tests;
