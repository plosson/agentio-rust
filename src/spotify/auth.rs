//! Spotify PKCE setup, reauthentication and refresh-token rotation.
use super::*;
const READ: &str = "user-read-private user-library-read user-follow-read playlist-read-private playlist-read-collaborative user-top-read user-read-recently-played user-read-playback-state user-read-currently-playing user-read-playback-position";
const WRITE: &str = "user-library-modify user-follow-modify playlist-modify-public playlist-modify-private ugc-image-upload user-modify-playback-state";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
fn expired() -> Error {
    Error("AUTH_EXPIRED","Spotify sign-in has expired (Spotify requires signing in again every 6 months).\nSuggestion: Re-authenticate with: agentio profile reauth spotify".into())
}
fn tokens(endpoint: &str, mut c: Value, fields: &[(&str, &str)]) -> Result<Value> {
    #[cfg(test)]
    let fixture = fixture_url(endpoint);
    #[cfg(test)]
    let endpoint = fixture.as_str();
    let mut res = http()
        .post(endpoint)
        .header("Accept", "application/json")
        .send_form(fields.iter().copied())
        .map_err(|e| errors::network("the Spotify token endpoint", endpoint, e))?;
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
        let code = crate::services::http_code(status.as_u16());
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
        c["scopes"] = json!(
            scope
                .split(' ')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        )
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
        || !policy.due(c.get("expiryDate"), true)
    {
        return Ok(None);
    }
    if expiry(c).is_ok_and(|end| SignIn::at(end, Utc::now()) == SignIn::Expired) {
        return Err(expired());
    }
    tokens(
        endpoint,
        c.clone(),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", text(c, "refreshToken")),
            ("client_id", text(c, "clientId")),
        ],
    )
    .map(Some)
}
const PORT: u16 = 3010;
const AUTHORIZE_URL: &str = "https://accounts.spotify.com/authorize";
// Setup with --no-browser takes a pasted code without binding a port.
// Renewal always uses the shared OAuth callback, even on a headless host.
fn signin(client: &str, ro: bool, manual: bool, setup: bool) -> Result<Value> {
    let scope = if ro {
        READ.into()
    } else {
        format!("{READ} {WRITE}")
    };
    let (verifier, challenge) = crate::oauth::pkce();
    let redirect = format!("http://127.0.0.1:{PORT}/callback");
    let state = &crate::crypto::random_key()[..32];
    let auth = query(
        AUTHORIZE_URL,
        &[
            ("client_id", client.to_owned()),
            ("response_type", "code".into()),
            ("redirect_uri", redirect.clone()),
            ("code_challenge_method", "S256".into()),
            ("code_challenge", challenge),
            ("state", state.to_owned()),
            ("scope", scope),
        ],
    );
    let parse =
        |raw: &str, pasted| crate::oauth::parse_redirect("Spotify", raw, &redirect, state, pasted);
    let code = if manual && setup {
        eprintln!("\nOpen this URL in a browser on any machine:\n\n  {auth}\n");
        eprintln!(
            "After approving, the browser is redirected to a 127.0.0.1 address that may fail to load.\nCopy the full address bar contents and paste them here.\n"
        );
        let raw = setup::ask(
            &json!({"label":"Address the browser was sent to (or just the code)", "kind":"text"}),
        )?;
        parse(&raw, true)?
    } else {
        let listener = crate::oauth::listen("Spotify", "127.0.0.1", PORT)?;
        crate::oauth::wait(&listener, &redirect, "Spotify", &auth, manual, parse)?
    };
    let mut c = tokens(
        TOKEN_URL,
        json!({}),
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", client),
            ("code_verifier", &verifier),
        ],
    )?;
    c["authorizedAt"] = Utc::now()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
        .into();
    if setup {
        c["clientId"] = client.into();
        c["readOnly"] = ro.into();
        if c.get("scopes").is_none() {
            c["scopes"] = json!([]);
        }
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
    // An empty OAuth scope list leaves the old grant unchanged, including
    // legacy profiles that don't store scopes or a read-only flag.
    if next["scopes"].as_array().is_some_and(Vec::is_empty) {
        next.as_object_mut().unwrap().remove("scopes");
    }
    eprintln!("  Done ({})", text(&next, "displayName"));
    Ok(profiles::merge_renewal(c, next))
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    eprintln!("\nSpotify Setup\n");
    eprintln!(
        "\nCreate a Spotify app (Development Mode; Premium required for the app owner):\n\n  1. Go to https://developer.spotify.com/dashboard and click Create app.\n  2. Under Redirect URIs, add http://127.0.0.1:3010/callback exactly.\n  3. Under Which API/SDKs are you planning to use, select Web API.\n  4. Copy the Client ID. agentio does not need the client secret.\n  5. To let another person use the app, add their Spotify email under User Management (max 5).\n"
    );
    let id = setup::answer_or_ask(
        &json!({
            "kind":"text", "label":"Client ID",
            "help":"From your app at https://developer.spotify.com/dashboard (redirect URI http://127.0.0.1:3010/callback)"
        }),
        a.get("client-id"),
    )?;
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
    Ok(profiles::SetupResult::new(&name, c, Some(&info)))
}
// The six-month lifetime starts when the user signs in. Access-token
// rotation has its own, much shorter lifetime and never resets this clock.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignIn {
    Fresh,
    Warning,
    Expired,
}
impl SignIn {
    pub(crate) fn at(end: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let remaining = end.signed_duration_since(now);
        if remaining <= chrono::Duration::zero() {
            Self::Expired
        } else if remaining <= chrono::Duration::days(14) {
            Self::Warning
        } else {
            Self::Fresh
        }
    }
}
pub(crate) fn expiry(c: &Value) -> Result<DateTime<Utc>> {
    crate::cli::dates::absolute_time(text(c, "authorizedAt"))
        .and_then(DateTime::from_timestamp_millis)
        .and_then(|d| d.checked_add_days(Days::new(182)))
        .ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()))
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    validate_with(&Api::new(c), c)
}

pub(super) fn validate_with(api: &Api, c: &Value) -> Result<String> {
    let end = expiry(c);
    // An invalid timestamp is only formatted after /me succeeds. Provider
    // failures take precedence, while known expired logins skip /me.
    let now = Utc::now();
    if let Ok(expires) = &end
        && SignIn::at(*expires, now) == SignIn::Expired
    {
        return Err(Error(
            "AUTH_EXPIRED",
            format!(
                "Spotify sign-in expired on {} — reauth required",
                expires.to_rfc3339_opts(SecondsFormat::Millis, true)
            ),
        ));
    }
    let v = api.get("/me")?;
    let expires = end?;
    let mut name = v["display_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(text(&v, "id"))
        .to_owned();
    if SignIn::at(expires, now) == SignIn::Warning {
        name.push_str(&format!(
            " ⚠ sign-in expires {}",
            expires.to_rfc3339_opts(SecondsFormat::Millis, true)
        ))
    }
    Ok(name)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) fn fixture_url(raw: &str) -> String {
    if let Ok(base) = std::env::var("SPOTIFY_AUTH_FIXTURE") {
        assert!(base.starts_with("http://127.0.0.1:"));
        if raw == TOKEN_URL {
            return format!("{base}/token");
        }
        if let Some(path) = raw.strip_prefix(BASE) {
            return format!("{base}{path}");
        }
    }
    raw.into()
}
