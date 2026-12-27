use super::*;
pub(super) const CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CALLBACK: &str = "https://platform.claude.com/oauth/code/callback";
const AGAIN: &str = "Run: agentio claude profile add --method account again";
const RENEW: &str = "Run: agentio profile reauth claude <profile>";
const ENDPOINT: &str = "https://platform.claude.com/v1/oauth/token";

fn authorize(challenge: &str, state: &str) -> String {
    let mut url = url::Url::parse("https://claude.com/cai/oauth/authorize").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("code","true"),("client_id",CLIENT),("response_type","code"),("redirect_uri",CALLBACK),
        ("scope","user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload user:plugins"),
        ("code_challenge",challenge),("code_challenge_method","S256"),("state",state)
    ]);
    url.into()
}
fn parse_code<'a>(reply: &'a str, state: &str) -> Result<&'a str> {
    let (code,returned)=reply.trim_matches(js_space).split_once('#')
        .filter(|(code,s)|!code.is_empty()&&!s.is_empty()&&!s.contains('#'))
        .ok_or_else(||invalid("This is not the code platform.claude.com shows\nSuggestion: Paste the whole code, including the part after #"))?;
    if returned != state {
        return Err(Error(
            "AUTH_FAILED",
            format!("The pasted code belongs to another sign-in\nSuggestion: {AGAIN}"),
        ));
    }
    Ok(code)
}

fn credentials(mut c: Value, v: &Value, now: i64) -> Result<Value> {
    if !text(v, "access_token").starts_with("sk-ant-oat") {
        return Err(Error(
            "API_ERROR",
            "Claude answered without an account access token".into(),
        ));
    }
    if !v["refresh_token"].is_null() {
        c["refreshToken"] = v["refresh_token"].clone()
    }
    if text(&c, "refreshToken").is_empty() {
        return Err(Error(
            "API_ERROR",
            "Claude answered without a refresh token".into(),
        ));
    }
    c["kind"] = "account".into();
    c["token"] = v["access_token"].clone();
    if !text(&v["account"], "email_address").is_empty() {
        c["email"] = v["account"]["email_address"].clone()
    }
    let seconds = v["expires_in"]
        .as_f64()
        .filter(|n| *n > 0.)
        .unwrap_or(3600.);
    c["expiresAt"] = crate::lifecycle::expiry_millis(now as f64 + seconds * 1000.);
    Ok(c)
}

fn rejected(status: u16, v: &Value, body: &Value) -> Error {
    let (secret, suggestion) = if body["grant_type"] == "refresh_token" {
        (text(body, "refresh_token"), RENEW)
    } else {
        (text(body, "code"), AGAIN)
    };
    let reason = v["error_description"]
        .as_str()
        .or_else(|| v["error"]["message"].as_str())
        .or_else(|| v["error"].as_str())
        .filter(|msg| !msg.is_empty())
        .map(|msg| {
            format!(
                ": {}",
                crate::oauth::redact_with(
                    msg.to_owned(),
                    [secret, text(body, "code_verifier")],
                    "[token]"
                )
            )
        })
        .unwrap_or_default();
    match status {
        400 | 401 => Error(
            "AUTH_EXPIRED",
            format!("Claude refused the sign-in{reason}\nSuggestion: {suggestion}"),
        ),
        429 => Error(
            "RATE_LIMITED",
            format!(
                "platform.claude.com is rate limiting sign-ins{reason}\nSuggestion: Wait a few minutes and retry"
            ),
        ),
        _ => Error(
            "API_ERROR",
            format!("platform.claude.com answered {status}{reason}"),
        ),
    }
}
pub(super) fn exchange(c: Value, body: Value) -> Result<Value> {
    let offline = || {
        Error(
            "NETWORK_ERROR",
            "Cannot reach platform.claude.com\nSuggestion: Check your network and retry".into(),
        )
    };
    #[cfg(test)]
    let endpoint = crate::oauth::account_fixture(ENDPOINT);
    #[cfg(not(test))]
    let endpoint = ENDPOINT;
    let mut res = crate::services::http_agent(std::time::Duration::from_secs(30))
        .post(endpoint)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send_json(&body)
        .map_err(|_| offline())?;
    if matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return Err(offline());
    }
    let v = crate::oauth::token_json(
        &mut res,
        10 * 1024 * 1024,
        &[
            "access_token",
            "refresh_token",
            "expires_in",
            "account",
            "error",
            "error_description",
        ],
    )
    .unwrap_or_default();
    if !res.status().is_success() {
        return Err(rejected(res.status().as_u16(), &v, &body));
    }
    credentials(c, &v, chrono::Utc::now().timestamp_millis())
}
pub(super) fn sign_in(c: Value, manual: bool) -> Result<Value> {
    let (verifier, challenge) = crate::oauth::pkce();
    let state = crate::keys::random::<32>();
    let auth = authorize(&challenge, &state);
    if !manual && crate::oauth::launch_browser(&auth) {
        eprintln!(
            "\nA browser opened to sign in to Claude. Authorize, then copy the code it shows."
        );
    } else {
        eprintln!(
            "\nOpen this address to sign in to Claude, authorize, then copy the code it shows:\n\n  {auth}\n"
        );
    }
    let reply =
        crate::cli::setup::ask(&json!({"label":"Code shown after signing in","kind":"secret"}))?;
    let code = parse_code(&reply, &state)?;
    exchange(
        c,
        json!({"grant_type":"authorization_code","code":code,"state":state,"client_id":CLIENT,"redirect_uri":CALLBACK,"code_verifier":verifier}),
    )
}

#[test]
#[ignore = "uses the pinned Bun reference in Docker"]
fn compare_bun_claude_oauth() {
    let out = Command::new("bun")
        .arg("tests/claude-oauth.ts")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let suite: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(suite["url"], authorize("test", "state"));
    for case in suite["values"].as_array().unwrap() {
        let result = if let Some(code) = case["code"].as_str() {
            parse_code(code, "state").map(Value::from)
        } else if let Some(status) = case["status"].as_u64() {
            assert_eq!(case["url"], ENDPOINT);
            assert_eq!(case["body"]["client_id"], CLIENT);
            Err(rejected(status as u16, &case["data"], &case["body"]))
        } else {
            let previous = case.get("previous").cloned().unwrap_or(json!({}));
            credentials(previous, &case["tokens"], 500)
        };
        match result {
            Ok(v) => assert_eq!(case["ok"], v, "{case}"),
            Err(Error(code, msg)) => assert_eq!(case["error"], json!([code, msg]), "{case}"),
        }
    }
    println!(
        "Matched {} Claude OAuth cases and authorization URL",
        suite["values"].as_array().unwrap().len()
    );
}
