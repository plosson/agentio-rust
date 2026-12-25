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
fn detail(body: &str, private: &[&str]) -> String {
    let mut msg = body.to_string();
    for secret in private.iter().filter(|s| !s.is_empty()) {
        msg = msg.replace(secret, "[redacted]");
    }
    msg.chars().take(200).collect()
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
        let ms = v[ttl]
            .as_i64()
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(1000))
            .and_then(|n| now.checked_add(n))
            .ok_or_else(malformed)?;
        if text(v, src).is_empty() {
            return Err(malformed());
        }
        c[key] = v[src].clone();
        c[expires] = json!(ms)
    }
    Ok(c)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    let now = chrono::Utc::now().timestamp_millis();
    if text(c, "refreshToken").is_empty() || !policy.due(c["expiryDate"].as_i64(), true) {
        return Ok(None);
    }
    if c["refreshExpiryDate"].as_i64().is_some_and(|t| t <= now) {
        return Err(Error(
            "TOKEN_EXPIRED",
            "The Falco refresh token has expired\nSuggestion: Run: agentio reauth".into(),
        ));
    }
    let boundary = crate::memory::uuid();
    let mut body = String::new();
    for (k, s) in [
        ("grant_type", "refresh_token"),
        ("scope", "myhorus billing oclaf"),
        ("refresh_token", text(c, "refreshToken")),
    ] {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{s}\r\n"
        ))
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    let mut r = http()
        .post(endpoint("oauth2/token"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .send(body.as_bytes())
        .map_err(|_| Error("NETWORK_ERROR", "Falco refresh failed".into()))?;
    let status = r.status();
    let raw = r.body_mut().read_to_string().map_err(|_| malformed())?;
    if !status.is_success() {
        let reason = detail(&raw, &[text(c, "accessToken"), text(c, "refreshToken")]);
        return Err(Error(
            "TOKEN_EXPIRED",
            format!(
                "Falco refresh failed (HTTP {}): {reason}\nSuggestion: Run: agentio reauth",
                status.as_u16()
            ),
        ));
    }
    credentials(
        c.clone(),
        &serde_json::from_str(&raw).map_err(|_| malformed())?,
    )
    .map(Some)
}
fn ask(label: &str, secret: bool) -> Result<String> {
    let s = prompt(&format!("? {label}"), secret)?;
    if s.is_empty() {
        return Err(invalid(format!("{label} is required")));
    }
    Ok(s)
}
fn login(existing: &Value, email: &str) -> Result<Value> {
    let password = zeroize::Zeroizing::new(ask("Password", true)?);
    let mut code: Option<String> = None;
    loop {
        let mut res=http().post(endpoint("login")).header("Accept","application/json")
          .send_json(json!({"userName":email,"password":password.as_str(),"twoFaCode":code,"brand":"falco","impersonate":null,"scopes":["myhorus","billing","falco","oclaf"]}))
          .map_err(|_|Error("NETWORK_ERROR","Could not contact Falco".into()))?;
        let status = res.status();
        let raw = res.body_mut().read_to_string().map_err(|_| malformed())?;
        let v: Value = serde_json::from_str(&raw).unwrap_or_default();
        if status.is_success() {
            if v.is_null() {
                return Err(Error("API_ERROR","Falco returned a login response that could not be read\nSuggestion: Retry; if it persists the login API has changed".into()));
            }
            return credentials(existing.clone(), &v);
        }
        let message=match text(&v,"error"){
            "two_factor_required" if code.is_none()=>{code=Some(ask("Two-factor code",false)?);continue},
            "two_factor_required"=>"Falco is still asking for a two-factor code\nSuggestion: Re-run the command and enter a fresh code.".into(),
            "invalid_credentials"=>"Invalid Falco credentials\nSuggestion: Check the email and password".into(),
            "invalid_two_factor_code"=>"Falco rejected the two-factor code\nSuggestion: Codes expire quickly. Re-run the command and enter a fresh one.".into(),
            _=>format!("Falco login failed (HTTP {}): {}",status.as_u16(),detail(&raw,&[password.as_str(),code.as_deref().unwrap_or_default()]))
        };
        return Err(Error("AUTH_FAILED", message));
    }
}
fn signin() -> Result<(Value, String)> {
    eprintln!("\nFalco Setup\n");
    let email = ask("Email", false)?;
    if email.contains(char::is_whitespace)
        || !email.split_once('@').is_some_and(|(user, domain)| {
            !user.is_empty() && !domain.is_empty() && !domain.contains('@')
        })
    {
        return Err(invalid("Email must be an email address"));
    }
    let mut c = login(&json!({}), &email)?;
    let me = Api::client(text(&c, "accessToken"), "").me()?;
    let org = match items(&me, "organizations") {
        [] => return Err(config("This Falco account has no organizations")),
        [org] => org,
        orgs => {
            let choices = orgs
                .iter()
                .map(|o| {
                    let mut label = text(o, "name").to_owned();
                    let vat = text(o, "vatNumber");
                    if !vat.is_empty() {
                        label.push_str(&format!(" — {vat}"))
                    }
                    label
                })
                .collect::<Vec<_>>();
            &orgs[select("Organization", &choices)?]
        }
    };
    c["userEmail"] = me["email"].clone();
    c["userId"] = me["id"].clone();
    c["organizationId"] = org["id"].clone();
    c["organizationName"] = org["name"].clone();
    Api::from(&c)?;
    let info = format!(
        "{} {} <{}>\nOrganization: {} ({})",
        text(&me, "firstName"),
        text(&me, "lastName"),
        text(&me, "email"),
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
        text(c, "userEmail")
    );
    let mut next = login(c, text(c, "userEmail"))?;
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
    if let Some(org) = items(&me, "organizations")
        .iter()
        .find(|o| o["id"] == next["organizationId"])
    {
        next["organizationName"] = org["name"].clone()
    }
    if let Some(old) = c["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != text(&next, "refreshToken"))
    {
        let _ = http()
            .post(endpoint("revoke-refresh-token"))
            .header("Accept", "application/json")
            .send_json(json!({"RefreshToken":old}));
    }
    eprintln!("  Done ({info})");
    Ok(next)
}
pub fn setup(t: &mut dyn profiles::Target, a: &Args) -> Result<()> {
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
    profiles::add(
        t,
        a,
        "falco",
        if name.is_empty() { "falco" } else { name },
        c,
        Some(&info),
    )?;
    Ok(())
}
