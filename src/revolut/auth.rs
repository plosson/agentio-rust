use super::*;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use chrono::Utc;
use ring::{rand::SystemRandom, signature};
use zeroize::Zeroizing;
fn assertion(c: &Value) -> Result<String> {
    let uri = url::Url::parse(text(c, "redirectUri"))
        .map_err(|_| invalid("Invalid OAuth redirect URI"))?;
    let host = uri
        .host_str()
        .ok_or_else(|| invalid("Missing redirect host"))?;
    let pem = text(c, "privateKey").trim();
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
    .map_err(|_| bad())?;
    Ok(format!("{data}.{}", B64.encode(sig)))
}
fn exchange(c: &Value, code: Option<&str>) -> Result<Value> {
    let jwt = assertion(c)?;
    let (grant, k, value) = if let Some(s) = code {
        ("authorization_code", "code", s)
    } else {
        ("refresh_token", "refresh_token", text(c, "refreshToken"))
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build()
        .into();
    let mut res = agent
        .post(format!("{}/auth/token", base(c)?))
        .header("Accept", "application/json")
        .send_form([
            ("grant_type", grant),
            (k, value),
            ("client_id", text(c, "clientId")),
            (
                "client_assertion_type",
                "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
            ),
            ("client_assertion", &jwt),
        ])
        .map_err(|_| Error("AUTH_FAILED", "Revolut token exchange failed".into()))?;
    let bad = || Error("AUTH_FAILED", "Incomplete Revolut token response".into());
    let v: Value = res.body_mut().read_json().map_err(|_| bad())?;
    let ttl = v["expires_in"]
        .as_i64()
        .filter(|n| (1..=31536000).contains(n))
        .ok_or_else(bad)?;
    if text(&v, "access_token").is_empty() || code.is_some() && text(&v, "refresh_token").is_empty()
    {
        return Err(bad());
    }
    let mut out = c.clone();
    out["accessToken"] = v["access_token"].clone();
    out["expiryDate"] = json!(Utc::now().timestamp_millis() + ttl * 1000);
    if code.is_some() {
        out["refreshToken"] = v["refresh_token"].clone()
    }
    Ok(out)
}
pub fn refresh(c: &Value, buffer: i64) -> Result<Option<Value>> {
    if text(c, "refreshToken").is_empty()
        || c["expiryDate"]
            .as_i64()
            .is_some_and(|t| t > Utc::now().timestamp_millis() + buffer)
    {
        return Ok(None);
    }
    exchange(c, None).map(Some)
}
pub fn signin(c: &Value) -> Result<Value> {
    base(c)?;
    if text(c, "privateKey").is_empty() {
        return Err(invalid("Renew Revolut on the vault host"));
    }
    let prefix = if c["environment"] == "sandbox" {
        "sandbox-"
    } else {
        ""
    };
    eprintln!(
        "Approve access at {}",
        query(
            &format!("https://{prefix}business.revolut.com/app-confirm"),
            &[
                ("client_id", text(c, "clientId").into()),
                ("redirect_uri", text(c, "redirectUri").into()),
                ("response_type", "code".into())
            ]
        )
    );
    let mut code = prompt("Paste the redirect URL or code", true)?;
    if code.starts_with("https://") || code.starts_with("http://") {
        let u = url::Url::parse(&code).map_err(|_| invalid("Invalid redirect URL"))?;
        if u.query_pairs().any(|(k, _)| k == "error") {
            return Err(Error("AUTH_FAILED", "Revolut denied authorization".into()));
        }
        code = u
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    }
    if code.is_empty() {
        return Err(invalid("Missing authorization code"));
    }
    let c = exchange(c, Some(&code))?;
    validate("revolut", &c)?;
    Ok(c)
}
pub fn setup(t: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let env = match a.get("environment") {
        Some(s) => s.to_owned(),
        None => prompt("Environment [production]", false)?,
    };
    let env = if env.is_empty() {
        "production"
    } else {
        env.trim()
    };
    let mut c = json!({"environment":env});
    base(&c)?;
    c["clientId"] = json!(answer(a, "client-id", "Client ID", false)?);
    let f = answer(a, "private-key", "Private key path", false)?;
    let path = match f.strip_prefix("~/") {
        Some(s) => std::path::PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| config("Missing home directory"))?,
        )
        .join(s),
        None => f.into(),
    };
    c["privateKey"] = json!(std::fs::read_to_string(path)?);
    c["redirectUri"] = json!(answer(a, "redirect-uri", "OAuth redirect URI", false)?);
    assertion(&c)?;
    profiles::add(t, a, "revolut", env, signin(&c)?)?;
    Ok(())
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
