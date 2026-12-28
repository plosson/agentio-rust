use super::*;
const AUTH: &str = "https://accounts.horus-software.be";
use unicode_normalization::UnicodeNormalization;
fn endpoint(path: &str) -> String {
    #[cfg(test)]
    if let Ok(origin) = std::env::var("FALCO_FIXTURE") {
        assert!(origin.starts_with("http://127.0.0.1:"));
        return format!("{origin}/{path}");
    }
    format!("{AUTH}/{path}")
}
// A login, token exchange or revocation carries private material. Replay
// only to the same origin, with one timeout covering the entire chain.
fn post(path: &str, content_type: &str, body: String) -> Result<ureq::http::Response<ureq::Body>> {
    let agent = services::http_agent(TIMEOUT);
    let payload = zeroize::Zeroizing::new(body);
    let accept = if content_type == "application/json" {
        "application/json"
    } else {
        "*/*"
    };
    services::follow_redirects(
        "POST",
        &endpoint(path),
        TIMEOUT,
        services::FETCH_REDIRECT_LIMIT,
        |method, url, authorized, remaining| {
            if !authorized {
                return Err(Error(
                    "NETWORK_ERROR",
                    "Refusing a cross-origin Falco redirect".into(),
                ));
            }
            if method == "GET" {
                agent
                    .get(url)
                    .config()
                    .timeout_global(Some(remaining))
                    .build()
                    .header("Accept", accept)
                    .call()
            } else {
                agent
                    .post(url)
                    .config()
                    .timeout_global(Some(remaining))
                    .build()
                    .header("Accept", accept)
                    .header("Content-Type", content_type)
                    .send(payload.as_bytes())
            }
            .map_err(|e| {
                Error(
                    "NETWORK_ERROR",
                    services::fetch_reason(url, e)
                        .unwrap_or_else(|| "Service request failed".into()),
                )
            })
        },
    )
    .map_err(|e| Error("NETWORK_ERROR", format!("Could not reach Falco: {}", e.1)))
}
// A login or refresh can issue a new grant before we receive the body.
// Read the response once, including a possible second-factor challenge.
const GRANT_FIELDS: &[&str] = &[
    "access_token",
    "refresh_token",
    "expires_in",
    "refresh_token_expires_in",
    "error",
    "id_token",
];
fn response_text(res: &mut ureq::http::Response<ureq::Body>) -> Result<String> {
    let bytes = services::response::read(
        res.body_mut(),
        4 * 1024 * 1024,
        "Falco authentication",
        GRANT_FIELDS,
    )?;
    Ok(services::fetch_text(&bytes).into_owned())
}
// Redact the complete response before taking Falco's 200-code-unit preview.
fn auth_detail(raw: &str, private: &[&str]) -> String {
    preview(&crate::oauth::token_diagnostic(
        raw,
        private.iter().copied(),
    ))
}
fn parse_grant(raw: &str) -> serde_json::Result<Value> {
    crate::oauth::parse_grant(raw, GRANT_FIELDS)
}
fn credentials(mut c: Value, v: &Value) -> Result<Value> {
    let missing = [
        "access_token",
        "refresh_token",
        "expires_in",
        "refresh_token_expires_in",
    ]
    .into_iter()
    .filter(|k| v[*k].is_null())
    .collect::<Vec<_>>();
    if !missing.is_empty() {
        return Err(Error(
            "API_ERROR",
            format!(
                "Falco returned an incomplete token response (missing {})\nSuggestion: Retry; if it persists the auth API has changed",
                missing.join(", ")
            ),
        ));
    }
    let now = chrono::Utc::now().timestamp_millis();
    for (key, src, expires, ttl) in [
        ("accessToken", "access_token", "expiryDate", "expires_in"),
        (
            "refreshToken",
            "refresh_token",
            "refreshExpiryDate",
            "refresh_token_expires_in",
        ),
    ] {
        if text(v, src).is_empty() {
            return Err(malformed());
        }
        c[key] = v[src].clone();
        c[expires] = crate::lifecycle::expiry_from_seconds(now, v.get(ttl));
    }
    Ok(c)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    let now = chrono::Utc::now().timestamp_millis();
    if !js_truthy(&c["refreshToken"]) || !policy.due(c.get("expiryDate"), true) {
        return Ok(None);
    }
    if c.get("refreshExpiryDate")
        .is_some_and(|t| crate::lifecycle::expired(t, now))
    {
        return Err(Error(
            "TOKEN_EXPIRED",
            "The Falco refresh token has expired\nSuggestion: Run: agentio reauth".into(),
        ));
    }
    let refresh = interpolate_field(c, "refreshToken")?;
    let boundary = crate::memory::uuid();
    let mut body = String::new();
    for (k, s) in [
        ("grant_type", "refresh_token"),
        ("scope", "myhorus billing oclaf"),
        ("refresh_token", refresh.as_ref()),
    ] {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{s}\r\n"
        ))
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    let mut r = post(
        "oauth2/token",
        &format!("multipart/form-data; boundary={boundary}"),
        body,
    )?;
    let status = r.status();
    if !status.is_success() {
        let raw = response_text(&mut r).unwrap_or_default();
        let reason = if c["refreshToken"].is_string() {
            auth_detail(&raw, &[text(c, "accessToken"), &refresh])
        } else {
            "[redacted]".into()
        };
        return Err(Error(
            "TOKEN_EXPIRED",
            format!(
                "Falco refresh failed (HTTP {}): {reason}\nSuggestion: Run: agentio reauth",
                status.as_u16()
            ),
        ));
    }
    let raw = response_text(&mut r)?;
    let payload: Value = if raw.is_empty() {
        if matches!(status.as_u16(), 204 | 205) {
            return Err(Error("API_ERROR", "Unexpected end of JSON input".into()));
        }
        Value::Null
    } else {
        parse_grant(&raw).map_err(|e| {
            // A parse diagnostic may quote an identifier from a malformed grant.
            if !c["refreshToken"].is_string() {
                return malformed();
            }
            let private = [text(c, "accessToken"), refresh.as_ref()];
            if private.iter().any(|s| !s.is_empty() && raw.contains(s)) {
                return malformed();
            }
            Error("API_ERROR", services::json_parse_error(&raw, &e))
        })?
    };
    if payload.is_null() {
        return Err(Error(
            "API_ERROR",
            "null is not an object (evaluating 'raw[field]')".into(),
        ));
    }
    credentials(c.clone(), &payload).map(Some)
}
fn login(existing: &Value, email: Option<&Value>) -> Result<Value> {
    let mut questions = setup::Questions::default();
    let password =
        zeroize::Zeroizing::new(questions.ask(&json!({"label":"Password","kind":"secret"}))?);
    let mut code: Option<String> = None;
    loop {
        let mut body = json!({"password":password.as_str(),"twoFaCode":code,"brand":"falco","impersonate":null,"scopes":["myhorus","billing","falco","oclaf"]});
        // An older profile can lack the account email. JSON.stringify
        // omits an undefined userName but preserves an explicit null.
        if let Some(email) = email {
            body["userName"] = email.clone();
        }
        let mut res = post("login", "application/json", body.to_string())?;
        let status = res.status();
        let raw = response_text(&mut res)?;
        let parsed = parse_grant(&raw);
        if !status.is_success() && matches!(parsed, Ok(Value::Null)) {
            return Err(missing_field("null", "parsed.error"));
        }
        let v = parsed.unwrap_or_default();
        if status.is_success() {
            if v.is_null() {
                return Err(Error("API_ERROR","Falco returned a login response that could not be read\nSuggestion: Retry; if it persists the login API has changed".into()));
            }
            return credentials(existing.clone(), &v);
        }
        let message=match text(&v,"error"){
            "two_factor_required" if code.is_none()=>{code=Some(questions.ask(&json!({"label":"Two-factor code","kind":"text"}))?);continue},
            "two_factor_required"=>"Falco is still asking for a two-factor code\nSuggestion: Re-run the command and enter a fresh code.".into(),
            "invalid_credentials"=>"Invalid Falco credentials\nSuggestion: Check the email and password".into(),
            "invalid_two_factor_code"=>"Falco rejected the two-factor code\nSuggestion: Codes expire quickly. Re-run the command and enter a fresh one.".into(),
            _=>format!("Falco login failed (HTTP {}): {}",status.as_u16(),auth_detail(&raw,&[password.as_str(),code.as_deref().unwrap_or_default()]))
        };
        return Err(Error("AUTH_FAILED", message));
    }
}
fn signin() -> Result<(Value, String)> {
    eprintln!("\nFalco Setup\n");
    let email = setup::ask(&json!({"label":"Email","kind":"email"}))?;
    let mut c = login(&json!({}), Some(&Value::String(email)))?;
    let me = Api::client(text(&c, "accessToken"), "").me()?;
    if me.is_null() {
        return Err(missing_field("null", "me.organizations"));
    }
    let org = match items(&me, "organizations") {
        [] => return Err(config("This Falco account has no organizations")),
        [org] => org,
        orgs => setup::select_by_id("Organization", orgs, |o| {
            if o.is_null() {
                return Err(missing_field("null", "org.id"));
            }
            Ok(if js_truthy(&o["vatNumber"]) {
                format!(
                    "{} — {}",
                    interpolate_field(o, "name")?,
                    interpolate_field(o, "vatNumber")?
                )
            } else if o["name"].is_null() {
                js_field(o, "id")
            } else {
                js_field(o, "name")
            })
        })?,
    };
    if org.is_null() {
        return Err(missing_field("null", "organization.id"));
    }
    for (field, key) in [("email", "userEmail"), ("id", "userId")] {
        if let Some(value) = me.get(field) {
            c[key] = value.clone();
        }
    }
    c["organizationId"] = org["id"].clone();
    c["organizationName"] = match org.get("name"){
        Some(Value::String(name))=>name.clone().into(),
        None=>return Err(missing_field("undefined","name.toLowerCase")),
        Some(Value::Null)=>return Err(missing_field("null","name.toLowerCase")),
        _=>return Err(Error("UNKNOWN_ERROR", "name.toLowerCase is not a function. (In 'name.toLowerCase()', 'name.toLowerCase' is undefined)".into())),
    };
    Api::from(&c)?;
    let info = format!(
        "{} {} <{}>\nOrganization: {} ({})",
        interpolate_field(&me, "firstName")?,
        interpolate_field(&me, "lastName")?,
        interpolate_field(&me, "email")?,
        text(org, "name"),
        text(org, "id")
    );
    Ok((c, info))
}
pub fn renew(_: &Args, id: &str, c: &Value) -> Result<Value> {
    if c.is_null() {
        return Err(Error(
            "AUTH_FAILED",
            format!(
                "Profile \"{id}\" has no stored Falco credentials\nSuggestion: Run: agentio falco profile add --profile {id}"
            ),
        ));
    }
    eprintln!(
        "\nRe-authenticating falco / {id} ({})",
        interpolate_field(c, "userEmail")?
    );
    let mut next = login(c, c.get("userEmail"))?;
    let info = validate("falco", &next).map_err(|e| {
        Error(
            "AUTH_FAILED",
            format!(
                "Could not use this profile: {}",
                e.1.split("\nSuggestion: ").next().unwrap_or_default()
            ),
        )
    })?;
    let me = Api::from(&next)?.me()?;
    if let Some(org) = membership(&me, &next, MembershipCheck::RefreshName)? {
        if let Some(name) = org.get("name") {
            next["organizationName"] = name.clone();
        } else if let Some(fields) = next.as_object_mut() {
            fields.remove("organizationName");
        }
    }
    if let Some(old) = c["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != text(&next, "refreshToken"))
    {
        let _ = post(
            "revoke-refresh-token",
            "application/json",
            json!({"RefreshToken":old}).to_string(),
        );
    }
    eprintln!("  Done ({info})");
    Ok(next)
}
pub fn setup(_: &Args) -> Result<profiles::SetupResult> {
    let (c, info) = signin()?;
    let mut name = text(&c, "organizationName")
        .to_lowercase()
        .nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect::<String>()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    name.truncate(64);
    let name = name.trim_matches('-');
    Ok(profiles::SetupResult::new(
        if name.is_empty() { "falco" } else { name },
        c,
        Some(&info),
    ))
}
