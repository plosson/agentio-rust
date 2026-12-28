//! Spotify PKCE setup, reauthentication and refresh-token rotation.
use super::*;
// Only these two fields are stored or used to label a status check.
// Keep unrelated URI and link data out of the credential decoder.
fn identity(api: &Api, fields: services::fields::Fields) -> Result<Value> {
    let user = api.send_as(
        "GET",
        "/me",
        None,
        Some(Shape::Object(fields)),
        decode::response,
    )?;
    Api::nonempty("GET", "/me", user)
}

const READ: &str = "user-read-private user-library-read user-follow-read playlist-read-private playlist-read-collaborative user-top-read user-read-recently-played user-read-playback-state user-read-currently-playing user-read-playback-position";
const WRITE: &str = "user-library-modify user-follow-modify playlist-modify-public playlist-modify-private ugc-image-upload user-modify-playback-state";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
fn expired() -> Error {
    Error("AUTH_EXPIRED","Spotify sign-in has expired (Spotify requires signing in again every 6 months).\nSuggestion: Re-authenticate with: agentio profile reauth spotify".into())
}
fn tokens(endpoint: &str, existing: Option<&Value>, fields: &[(&str, &str)]) -> Result<Value> {
    #[cfg(test)]
    let fixture = fixture_url(endpoint);
    #[cfg(test)]
    let endpoint = fixture.as_str();
    let mut res = fetch(
        "the Spotify token endpoint",
        "POST",
        endpoint,
        |remaining, method, url, _| {
            let agent = services::http_agent(remaining);
            if method == "GET" {
                agent.get(url).header("Accept", "application/json").call()
            } else {
                agent
                    .post(url)
                    .header("Accept", "application/json")
                    .send_form(fields.iter().copied())
            }
        },
    )?;
    let status = res.status();
    let keys = &[
        "access_token",
        "refresh_token",
        "expires_in",
        "scope",
        "error",
        "error_description",
    ];
    let raw = response::read(res.body_mut(), 1024 * 1024, "Spotify token", keys)?;
    let raw = services::fetch_text(&raw);
    let parsed = crate::oauth::parse_grant(&raw, keys);
    // If a structured response is malformed or too deep, we cannot
    // reliably extract newly issued tokens to redact from diagnostics.
    // Keep ordinary plain-text provider errors, but never echo that body.
    if parsed.is_err() && raw.trim_start().starts_with(['{', '[']) {
        return Err(Error(
            crate::services::http_code(status.as_u16()),
            format!(
                "Spotify token request failed ({}): Invalid JSON response",
                status.as_u16()
            ),
        ));
    }
    let valid_json = parsed.is_ok();
    let v = parsed.unwrap_or_default();
    if valid_json && v.is_null() {
        let field = if status.is_success() {
            "data.error"
        } else {
            "data.error_description"
        };
        return Err(js_missing_object(Some(&v), field));
    }
    if !valid_json || !status.is_success() || js_truthy(&v["error"]) {
        let reason = ["error_description", "error"]
            .into_iter()
            .map(|k| &v[k])
            .find(|value| js_truthy(value))
            .map(js_label)
            .unwrap_or_else(|| crate::oauth::token_diagnostic(&raw, []));
        if valid_json
            && (v["error"] == "invalid_grant"
                || reason.to_ascii_lowercase().contains("invalid_grant"))
        {
            return Err(expired());
        }
        let detail = crate::oauth::redact(
            reason,
            crate::oauth::private_fields(fields)
                .chain([text(&v, "access_token"), text(&v, "refresh_token")]),
        );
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
    if existing.is_none() && !js_truthy(&v["refresh_token"]) {
        return Err(Error("AUTH_FAILED","Spotify did not return a refresh token\nSuggestion: Retry: agentio spotify profile add".into()));
    }
    if text(&v, "access_token").is_empty() {
        return Err(config("Missing Spotify access token"));
    }

    // Initial authorization defaults only a nullish scope to the empty
    // string. Rotation keeps previous scopes for any falsy response value.
    let scope = &v["scope"];
    if !scope.is_string() && !scope.is_null() && (existing.is_none() || js_truthy(scope)) {
        let expression = if existing.is_some() {
            "data.scope"
        } else {
            r#"(data.scope ?? "")"#
        };
        return Err(Error(
            "UNKNOWN_ERROR",
            format!(
                r#"{expression}.split is not a function. (In '{expression}.split(" ")', '{expression}.split' is undefined)"#
            ),
        ));
    }
    let mut c = existing.cloned().unwrap_or_else(|| json!({}));
    c["accessToken"] = v["access_token"].clone();
    // Rotation only falls back to the old grant for a missing or null field.
    // Preserve the returned JSON value until the next form is encoded.
    if !v["refresh_token"].is_null() {
        c["refreshToken"] = v["refresh_token"].clone();
    }
    c["expiryDate"] = crate::lifecycle::token_expiry(&v);
    if let Some(scope) = scope.as_str().filter(|s| !s.is_empty()) {
        c["scopes"] = json!(
            scope
                .split(' ')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        );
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
    if !js_truthy(&c["clientId"])
        || !js_truthy(&c["refreshToken"])
        || !policy.due(c.get("expiryDate"), true)
    {
        return Ok(None);
    }
    if parsed_expiry(c)?
        .is_some_and(|end| SignIn::at(end, Utc::now().timestamp_millis()) == SignIn::Expired)
    {
        return Err(expired());
    }
    tokens(
        endpoint,
        Some(c),
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &js_field(c, "refreshToken")),
            ("client_id", &js_field(c, "clientId")),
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
        crate::oauth::wait(listener, &redirect, "Spotify", &auth, manual, parse)?
    };
    let mut c = tokens(
        TOKEN_URL,
        None,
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
    let user = identity(
        &Api::new(&c),
        &[("id", Shape::Keep), ("display_name", Shape::Keep)],
    )?;
    if let Some(id) = user.get("id") {
        c["userId"] = id.clone()
    }
    if let Some(name) = display_name(&user) {
        c["displayName"] = name.clone()
    }
    Ok(c)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    if !js_truthy(&c["clientId"]) {
        return Err(Error("AUTH_FAILED","Spotify client ID is missing\nSuggestion: Re-add the profile: agentio spotify profile add".into()));
    }
    eprintln!("\nRe-authenticating spotify / {id}...");
    let mut next = signin(
        &js_field(c, "clientId"),
        js_truthy(&c["readOnly"]),
        a.has("no-browser"),
        false,
    )?;
    // An empty OAuth scope list leaves the old grant unchanged, including
    // legacy profiles that don't store scopes or a read-only flag.
    if next["scopes"].as_array().is_some_and(Vec::is_empty) {
        next.as_object_mut().unwrap().remove("scopes");
    }
    check_interpolation(&next["displayName"])?;
    eprintln!("  Done ({})", js_field(&next, "displayName"));
    // The new /me response owns both identity fields. An omitted field
    // must not be inherited from the previously authorized account.
    let mut previous = c.clone();
    if let Some(fields) = previous.as_object_mut() {
        fields.remove("userId");
        fields.remove("displayName");
    }
    Ok(profiles::merge_renewal(&previous, next))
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
    check_interpolation(&c["displayName"])?;
    check_interpolation(&c["userId"])?;
    let info = format!(
        "Account: {} ({})\nSign-in expires: {}\nTest with: agentio spotify account",
        js_field(&c, "displayName"),
        js_field(&c, "userId"),
        expiry(&c)?.iso()?
    );
    Ok(profiles::SetupResult::from_suggestion(
        c.get("userId").cloned(),
        c,
        Some(&info),
    ))
}
// The six-month lifetime starts when the user signs in. Access-token
// rotation has its own, much shorter lifetime and never resets this clock.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignIn {
    Fresh,
    Warning,
    Expired,
}
const DAY_MS: i64 = 86_400_000;

// Date.parse and Spotify's 182-day lifetime operate on epoch milliseconds.
// Only formatting applies the JavaScript Date range to the resulting sum.
#[derive(Clone, Copy)]
pub(crate) struct Expiry(i64);

impl Expiry {
    pub(crate) fn iso(self) -> Result<String> {
        dates::iso_millis(self.0).ok_or_else(invalid_date)
    }
}
impl SignIn {
    pub(crate) fn at(end: Expiry, now_ms: i64) -> Self {
        let remaining = end.0 - now_ms;
        if remaining <= 0 {
            Self::Expired
        } else if remaining <= 14 * DAY_MS {
            Self::Warning
        } else {
            Self::Fresh
        }
    }
}
fn invalid_date() -> Error {
    Error("UNKNOWN_ERROR", "Invalid Date".into())
}
// Date.parse first converts its input to text. A failed conversion throws
// immediately, while an unparseable date fails only when formatted as ISO.
fn parsed_expiry(c: &Value) -> Result<Option<Expiry>> {
    check_interpolation(&c["authorizedAt"])?;
    Ok(dates::date_millis(&js_field(c, "authorizedAt"))
        .map(|ms| Expiry(ms + 182 * DAY_MS)))
}
pub(crate) fn expiry(c: &Value) -> Result<Expiry> {
    parsed_expiry(c)?.ok_or_else(invalid_date)
}
pub fn validate(_: &str, c: &Value) -> Result<Option<Value>> {
    validate_with(&Api::new(c), c).map(|name| Some(Value::String(name)))
}

pub(super) fn validate_with(api: &Api, c: &Value) -> Result<String> {
    let end = parsed_expiry(c)?;
    // An invalid timestamp is only formatted after /me succeeds. Provider
    // failures take precedence, while known expired logins skip /me.
    let now = Utc::now().timestamp_millis();
    if let Some(expires) = &end
        && SignIn::at(*expires, now) == SignIn::Expired
    {
        return Err(Error(
            "AUTH_EXPIRED",
            format!(
                "Spotify sign-in expired on {} — reauth required",
                expires.iso()?
            ),
        ));
    }
    // Status renders these fields as text. It never saves the display
    // conversion into credentials or uses it to compare account IDs.
    let v = identity(
        api,
        &[("id", Shape::Display), ("display_name", Shape::Display)],
    )?;
    let expires = end.ok_or_else(invalid_date)?;
    let label = expires.iso()?;
    let mut name = match display_name(&v) {
        Some(value) => {
            check_interpolation(value)?;
            js_label(value)
        }
        None => "undefined".into(),
    };
    if SignIn::at(expires, now) == SignIn::Warning {
        name.push_str(&format!(" ⚠ sign-in expires {label}"))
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
