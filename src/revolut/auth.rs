use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use chrono::Utc;
use ring::{rand::SystemRandom, signature};
use zeroize::Zeroizing;
fn signing_key(c: &Value) -> Result<signature::RsaKeyPair> {
    let pem = text(c, "privateKey").trim_matches(js_space);
    let bad = || {
        Error(
            "AUTH_FAILED",
            "A matching RSA private key in PEM format is required".into(),
        )
    };
    let rsa = pem.starts_with("-----BEGIN RSA PRIVATE KEY-----");
    let tag = if rsa {
        "RSA PRIVATE KEY"
    } else {
        "PRIVATE KEY"
    };
    let body = pem
        .strip_prefix(&format!("-----BEGIN {tag}-----"))
        .and_then(|s| s.strip_suffix(&format!("-----END {tag}-----")))
        .ok_or_else(bad)?;
    let bytes = Zeroizing::new(
        STANDARD
            .decode(Zeroizing::new(body.split_whitespace().collect::<String>()).as_bytes())
            .map_err(|_| bad())?,
    );
    let key = if rsa {
        signature::RsaKeyPair::from_der(&bytes)
    } else {
        signature::RsaKeyPair::from_pkcs8(&bytes)
    }
    .map_err(|_| bad())?;
    Ok(key)
}
fn issuer(c: &Value) -> Result<String> {
    let redirect = js_field(c, "redirectUri");
    let uri = url::Url::parse(&redirect).map_err(|_| invalid(format!(
        "Redirect URI \"{redirect}\" is not a valid URL\nSuggestion: Use the full URI registered with Revolut, e.g. https://example.com/callback"
    )))?;
    // URL.hostname is empty for a hostless custom scheme.
    Ok(uri.host_str().unwrap_or_default().into())
}

fn assertion(c: &Value) -> Result<String> {
    let host = issuer(c)?;
    let key = signing_key(c).map_err(|e| {
        let reason = if !js_truthy(&c["privateKey"]) {
            "No key provided to sign"
        } else if !text(c, "privateKey").contains("-----BEGIN ") {
            "error:0900006e:PEM routines:OPENSSL_internal:NO_START_LINE"
        } else {
            e.message()
        };
        Error("AUTH_FAILED", format!("Failed to sign the client assertion: {reason}\nSuggestion: Check the stored private key is a valid PEM matching the certificate uploaded to Revolut"))
    })?;
    let claims = json!({"iss":host,"sub":c["clientId"],"aud":"https://revolut.com","exp":Utc::now().timestamp()+3600});
    let data = format!(
        "{}.{}",
        B64.encode(br#"{"alg":"RS256","typ":"JWT"}"#),
        B64.encode(claims.to_string())
    );
    let mut sig = vec![0; key.public().modulus_len()];
    key.sign(
        &signature::RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        data.as_bytes(),
        &mut sig,
    )
    .map_err(|_| Error("AUTH_FAILED", "Failed to sign the client assertion".into()))?;
    Ok(format!("{data}.{}", B64.encode(sig)))
}
fn exchange(c: &Value, code: Option<&str>) -> Result<Value> {
    let jwt = assertion(c)?;
    let refresh;
    let (grant, k, value) = if let Some(s) = code {
        ("authorization_code", "code", s)
    } else {
        refresh = interpolate_field(c, "refreshToken")?;
        ("refresh_token", "refresh_token", refresh.as_ref())
    };
    let fields = [
        ("grant_type", grant),
        (k, value),
        ("client_id", text(c, "clientId")),
        (
            "client_assertion_type",
            "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
        ),
        ("client_assertion", jwt.as_str()),
    ];
    let mut res = services::follow_redirects(
        "POST",
        &format!("{}/auth/token", base(c)?),
        REQUEST_TIMEOUT,
        services::FETCH_REDIRECT_LIMIT,
        |method, url, authorized, remaining| {
            if !authorized {
                return Err(Error(
                    "NETWORK_ERROR",
                    "Cross-origin token redirect refused".into(),
                ));
            }
            let agent = services::http_agent(remaining);
            match method {
                "POST" => agent
                    .post(url)
                    .header("Accept", "application/json")
                    .send_form(fields),
                _ => agent.get(url).header("Accept", "application/json").call(),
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
    .map_err(|Error(code, msg)| {
        Error(
            code,
            format!("Could not reach the Revolut token endpoint: {msg}"),
        )
    })?;
    let status = res.status().as_u16();
    let keys = &["access_token", "refresh_token", "expires_in"];
    let raw = services::response::read(
        res.body_mut(),
        1024 * 1024,
        "Revolut token",
        if (200..300).contains(&status) {
            keys
        } else {
            &[]
        },
    )?;
    let raw = services::fetch_text(&raw);
    // Never echo credentials reflected by a proxy or an error response.
    let diagnostic = || {
        if code.is_none() && !c["refreshToken"].is_string() {
            return "[redacted]".to_string();
        }
        let msg = crate::oauth::token_diagnostic(
            &raw,
            [
                value,
                jwt.as_str(),
                text(c, "accessToken"),
                text(c, "refreshToken"),
                text(c, "privateKey"),
            ],
        );
        if msg.contains("access_token") || msg.contains("refresh_token") {
            return "[redacted]".to_string();
        }
        msg
    };
    if !res.status().is_success() {
        let hint = if status == 401 {
            "\nSuggestion: Check the client ID, the private key, and that the JWT issuer matches your registered redirect URI host"
        } else {
            ""
        };
        return Err(Error(
            services::http_code(status),
            format!(
                "Revolut token request failed ({status}): {}{hint}",
                diagnostic()
            ),
        ));
    }
    let bad = || Error("AUTH_FAILED", "Incomplete Revolut token response".into());
    let v: Value = crate::oauth::parse_grant(&raw, keys).map_err(|_| {
        Error(
            "API_ERROR",
            format!(
                "Revolut returned an unexpected token response: {}",
                diagnostic()
            ),
        )
    })?;
    if code.is_some() && text(&v, "refresh_token").is_empty() {
        return Err(Error("AUTH_FAILED","Revolut did not return a refresh token\nSuggestion: Authorisation codes are single-use and expire within two minutes - request a fresh one".into()));
    }
    if text(&v, "access_token").is_empty() {
        return Err(bad());
    }
    let mut out = c.clone();
    out["accessToken"] = v["access_token"].clone();
    out["expiryDate"] = crate::lifecycle::token_expiry(&v);
    if code.is_some() {
        out["refreshToken"] = v["refresh_token"].clone()
    }
    Ok(out)
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if !js_truthy(&c["refreshToken"]) || !policy.due(c.get("expiryDate"), true) {
        return Ok(None);
    }
    exchange(c, None).map(Some)
}
pub fn signin(c: &Value, renew: Option<&str>, manual: bool) -> Result<Value> {
    sign_in_with(c, renew, manual, &mut setup::Questions::default())
}
fn sign_in_with(
    c: &Value,
    renew: Option<&str>,
    manual: bool,
    questions: &mut setup::Questions,
) -> Result<Value> {
    if let Some(id) = renew {
        if !js_truthy(c) {
            return Err(Error(
                "AUTH_FAILED",
                "Revolut client configuration is missing".into(),
            ));
        }
        if text(c, "privateKey").is_empty() {
            return Err(invalid(format!(
                "revolut cannot be signed in again from this machine yet\nSuggestion: Run on the hub: agentio profile reauth revolut {id}"
            )));
        }
    }
    base(c)?;
    if text(c, "privateKey").is_empty() {
        return Err(invalid("Renew Revolut on the vault host"));
    }
    let prefix = if c["environment"] == "sandbox" {
        "sandbox-"
    } else {
        ""
    };
    let mut url =
        url::Url::parse(&format!("https://{prefix}business.revolut.com/app-confirm")).unwrap();
    url.query_pairs_mut()
        .append_pair("client_id", &js_field(c, "clientId"))
        .append_pair("redirect_uri", &js_field(c, "redirectUri"))
        .append_pair("response_type", "code");
    let url = url.as_str();
    if let Some(id) = renew {
        eprintln!("\nRe-authenticating revolut / {id}...\n  {url}\n");
    } else {
        eprintln!("\nAuthorise the app in your browser:\n  {url}\n");
        eprintln!(
            "After approving, the browser is redirected to {} with a \"code\" parameter.",
            text(c, "redirectUri")
        );
        eprintln!("That page does not need to load - copy the address bar contents.\n");
        eprintln!("The code expires about two minutes after it is issued.\n");
    }
    if !manual {
        crate::oauth::launch_browser(url);
    }
    use std::io::IsTerminal;
    let label = "? Paste the redirect URL (or just the code)";
    let answer = if std::io::stdin().is_terminal() {
        prompt(label, true)?
    } else {
        questions.visible(&format!("{label}: "))?
    };
    let code = authorization_code(&answer)?;
    if renew.is_none() {
        eprintln!("\nExchanging the authorisation code...");
    }
    let c = exchange(c, Some(&code))?;
    if renew.is_none() {
        eprintln!("Validating access...");
    }
    let info = validate("revolut", &c).map_err(|e| {
        Error(
            "AUTH_FAILED",
            format!(
                "Could not read accounts: {}",
                e.1.split("\nSuggestion: ").next().unwrap_or_default()
            ),
        )
    })?;
    if renew.is_some() {
        eprintln!("  Done ({info})")
    } else {
        eprintln!(
            "\nConnected to Revolut {}\n{info}\n",
            text(&c, "environment")
        );
    }
    Ok(c)
}
fn authorization_code(input: &str) -> Result<String> {
    let s = input.trim_matches(js_space);
    if s.is_empty() {
        return Err(invalid("Authorisation code is required"));
    }
    if !s.starts_with("http://") && !s.starts_with("https://") {
        return Ok(s.into());
    }
    let u = url::Url::parse(s).map_err(|_| invalid("Could not parse the pasted redirect URL"))?;
    if let Some((_, error)) = u
        .query_pairs()
        .find(|(k, _)| k == "error")
        .filter(|(_, v)| !v.is_empty())
    {
        return Err(Error(
            "AUTH_FAILED",
            format!("Revolut denied the authorisation: {error}"),
        ));
    }
    u.query_pairs()
        .find(|(k, _)| k == "code")
        .filter(|(_, v)| !v.is_empty())
        .map(|(_, code)| code.into_owned())
        .ok_or_else(|| {
            invalid(concat!(
                "No \"code\" parameter found in the pasted redirect URL\n",
                "Suggestion: Copy the full URL from the browser address bar after approving access"
            ))
        })
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    eprintln!("\nRevolut Business Setup\n");
    eprintln!("Prerequisite: in the Revolut Business app, go to Settings > APIs > Business API,");
    eprintln!("upload your X.509 public certificate, and register an OAuth redirect URI.\n");
    let mut questions = setup::Questions::default();
    let env = match a.get("environment").filter(|v| !v.is_empty()) {
        Some(s) => s.to_owned(),
        None => {
            let input = questions.visible("? Environment (production/sandbox) [production]: ")?;
            if input.is_empty() {
                "production".into()
            } else {
                input
            }
        }
    };
    let env = match env.trim_matches(js_space).to_ascii_lowercase().as_str() {
        "prod" | "production" => "production",
        "sandbox" => "sandbox",
        _ => {
            return Err(invalid(format!(
                "Unknown environment \"{env}\"\nSuggestion: Use production or sandbox"
            )));
        }
    };
    let mut c = json!({"environment":env});
    base(&c)?;
    let mut field = |key: &str, label: &str, message: &str| -> Result<String> {
        let value = match a.get(key).filter(|v| !v.is_empty()) {
            Some(s) if key == "private-key" => s.to_owned(),
            Some(s) => s.trim_matches(js_space).to_owned(),
            None => questions.visible(&format!("{label}: "))?,
        };
        if value.is_empty() {
            return Err(invalid(format!("{message} is required")));
        }
        Ok(value)
    };
    c["clientId"] = field("client-id", "? Client ID", "Client ID")?.into();
    let f = field(
        "private-key",
        "? Path to private key (PEM)",
        "Private key path",
    )?;
    let path = if f == "~" || f.starts_with("~/") {
        let mut home = paths::home()
            .ok_or_else(|| config("Missing home directory"))?
            .into_os_string();
        // Concatenate the suffix so a second slash cannot replace HOME.
        home.push(&f[1..]);
        std::path::PathBuf::from(home)
    } else {
        f.clone().into()
    };
    c["privateKey"] = paths::input_file(&path)
        .map_err(|e| invalid(format!("Could not read the private key: {}", e.1)))?
        .into();
    signing_key(&c).map_err(|_|invalid(format!("The file \"{f}\" is not a valid PEM private key\nSuggestion: Point --private-key at the key you generated alongside the certificate uploaded to Revolut")))?;
    c["redirectUri"] = field("redirect-uri", "? OAuth redirect URI", "Redirect URI")?.into();
    issuer(&c)?;

    Ok(profiles::SetupResult::new(
        env,
        sign_in_with(&c, None, a.has("no-browser"), &mut questions)?,
        Some(r#"Test with: agentio revolut accounts"#),
    ))
}
#[test]
fn signed_client_assertion() {
    use std::process::Command;
    let key = Command::new("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
        ])
        .output()
        .unwrap();
    assert!(key.status.success());
    let key = String::from_utf8(key.stdout).unwrap();
    let v = json!({"privateKey":key,"clientId":"fixture","redirectUri":"https://example.test:8080/oauth/callback"});
    let jwt = assertion(&v).unwrap();
    let (signed, sig) = jwt.rsplit_once('.').unwrap();
    let claims: Value =
        serde_json::from_slice(&B64.decode(signed.split_once('.').unwrap().1).unwrap()).unwrap();
    assert_eq!(claims["iss"], "example.test");
    assert_eq!(claims["sub"], "fixture");
    assert_eq!(claims["aud"], "https://revolut.com");
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("key.pem", key.as_bytes()),
        ("payload", signed.as_bytes()),
        ("signature", &B64.decode(sig).unwrap()),
    ] {
        std::fs::write(dir.path().join(name), bytes).unwrap()
    }
    assert!(
        Command::new("openssl")
            .current_dir(dir.path())
            .args([
                "dgst",
                "-sha256",
                "-prverify",
                "key.pem",
                "-signature",
                "signature",
                "payload"
            ])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn pasted_code_or_redirect() {
    assert_eq!(authorization_code(" code ").unwrap(), "code");
    assert_eq!(
        authorization_code("https://example.test/?code=a%2Bb").unwrap(),
        "a+b"
    );
    assert_eq!(
        authorization_code("https://example.test/?code=x&error=denied")
            .unwrap_err()
            .0,
        "AUTH_FAILED"
    );
    for input in ["", "http://", "https://example.test/"] {
        assert_eq!(authorization_code(input).unwrap_err().0, "INVALID_PARAMS")
    }
}
