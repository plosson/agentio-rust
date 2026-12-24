use super::*;
const AUTH: &str = "https://accounts.horus-software.be";
fn credentials(mut c: Value, v: &Value) -> Result<Value> {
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
        return Err(Error("TOKEN_EXPIRED", "Falco refresh token expired".into()));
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
        .post(format!("{AUTH}/oauth2/token"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .send(body.as_bytes())
        .map_err(|_| Error("NETWORK_ERROR", "Falco refresh failed".into()))?;
    if !r.status().is_success() {
        return Err(Error("AUTH_FAILED", "Renew your Falco profile".into()));
    }
    credentials(
        c.clone(),
        &r.body_mut().read_json().map_err(|_| malformed())?,
    )
    .map(Some)
}
fn signin(existing: &Value) -> Result<(Value, String)> {
    let email = if existing.is_object() {
        text(existing, "userEmail").to_owned()
    } else {
        prompt("Falco email", false)?
    };
    let password = zeroize::Zeroizing::new(prompt("Falco password", true)?);
    if email.is_empty() || password.is_empty() {
        return Err(invalid("Email and password are required"));
    }
    let mut code = None;
    let mut c = loop {
        let mut res=http().post(format!("{AUTH}/login")).send_json(json!({"userName":email,"password":password.as_str(),"twoFaCode":code,"brand":"falco","impersonate":null,"scopes":["myhorus","billing","falco","oclaf"]})).map_err(|_|Error("NETWORK_ERROR","Could not contact Falco".into()))?;
        let v: Value = res.body_mut().read_json().map_err(|_| malformed())?;
        if res.status().is_success() {
            break credentials(existing.clone(), &v)?;
        }
        if v["error"] == "two_factor_required" && code.is_none() {
            code = Some(prompt("Two-factor code", true)?)
        } else {
            return Err(Error("AUTH_FAILED", "Falco sign-in failed".into()));
        }
    };
    let me = services::request(
        "GET",
        &format!("{API}/user/me"),
        Some(text(&c, "accessToken")),
        Value::Null,
    )?;
    let orgs = items(&me, "organizations");
    let org = if existing.is_object() {
        orgs.iter()
            .find(|o| o["id"] == existing["organizationId"])
            .ok_or_else(|| config("Falco organization unavailable"))?
    } else {
        match orgs {
            [] => return Err(config("No Falco organizations")),
            [o] => o,
            _ => {
                for (i, o) in orgs.iter().enumerate() {
                    eprintln!("{}  {}", i + 1, text(o, "name"))
                }
                prompt("Organization number", false)?
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| orgs.get(n))
                    .ok_or_else(|| invalid("Invalid organization"))?
            }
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
    let (next, _) = signin(c)?;
    if let Some(old) = c["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != text(&next, "refreshToken"))
    {
        let _ = http()
            .post(format!("{AUTH}/revoke-refresh-token"))
            .send_json(json!({"RefreshToken":old}));
    }
    eprintln!(
        "  Done ({} — {})",
        text(&next, "userEmail"),
        text(&next, "organizationName")
    );
    Ok(next)
}
pub fn setup(t: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let (c, info) = signin(&Value::Null)?;
    let mut name = text(&c, "organizationName")
        .to_lowercase()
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
