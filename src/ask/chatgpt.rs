//! Account authorization and renewal for the isolated Codex adapter.
//! The hub owns refresh tokens. Only short-lived access and account details
//! cross the boundary to an agent or to the Codex process.
use super::*;
use crate::{google::text, profiles};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::time::Duration;

const CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const AUTHORIZE: &str = "https://auth.openai.com/oauth/authorize";
const TOKEN: &str = "https://auth.openai.com/oauth/token";

enum Grant<'a> {
    SignIn {
        code: &'a str,
        redirect: &'a str,
        verifier: &'a str,
    },
    Refresh(&'a str),
}
fn exchange(endpoint: &str, grant: Grant<'_>) -> Result<Value> {
    #[cfg(test)]
    let endpoint = &crate::oauth::account_fixture(endpoint);
    let (body, content_type, secrets, help) = match grant {
        Grant::SignIn {
            code,
            redirect,
            verifier,
        } => {
            let form = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs([
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", redirect),
                    ("client_id", CLIENT),
                    ("code_verifier", verifier),
                ])
                .finish();
            (
                form,
                "application/x-www-form-urlencoded",
                [code, verifier],
                "Run: agentio chatgpt profile add --method chatgpt again",
            )
        }
        Grant::Refresh(token) => {
            let data = json!({
                "client_id": CLIENT, "grant_type": "refresh_token",
                "refresh_token": token, "scope": "openid profile email"
            });
            (
                data.to_string(),
                "application/json",
                [token, ""],
                "Run: agentio profile reauth chatgpt <profile>",
            )
        }
    };
    let offline = || {
        Error(
            "NETWORK_ERROR",
            "Cannot reach auth.openai.com\nSuggestion: Check your network and retry".into(),
        )
    };
    let mut response = crate::services::follow_redirects(
        "POST",
        endpoint,
        Duration::from_secs(30),
        crate::services::FETCH_REDIRECT_LIMIT,
        |method, url, _, remaining| {
            let agent = crate::services::http_agent(remaining);
            if method == "GET" {
                agent.get(url).header("Accept", "application/json").call()
            } else {
                agent
                    .post(url)
                    .header("Accept", "application/json")
                    .header("Content-Type", content_type)
                    .send(body.as_bytes())
            }
            .map_err(|_| offline())
        },
    )
    .map_err(|_| offline())?;
    let status = response.status();
    let data = crate::oauth::account_tokens(
        &mut response,
        &[
            "access_token",
            "refresh_token",
            "id_token",
            "error",
            "error_description",
        ],
        "data.error_description",
    )?;
    if status.is_success() {
        return Ok(data);
    }
    let reason = ["error_description", "error"]
        .iter()
        .find_map(|k| data[*k].as_str())
        .filter(|s| !s.is_empty())
        .map(|s| {
            format!(
                ": {}",
                crate::oauth::redact_with(s.to_owned(), secrets, "[token]")
            )
        })
        .unwrap_or_default();
    if matches!(status.as_u16(), 400 | 401) {
        return Err(Error(
            "AUTH_EXPIRED",
            format!("OpenAI refused the ChatGPT sign-in{reason}\nSuggestion: {help}"),
        ));
    }
    Err(Error(
        "API_ERROR",
        format!("auth.openai.com answered {}{reason}", status.as_u16()),
    ))
}

// Only extract metadata from the provider's token response. No access
// decisions rely on decoding the payload.
fn claims(raw: &str) -> Value {
    raw.split('.')
        .nth(1)
        .and_then(|s| URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok())
        .and_then(|bytes| parse_bounded(&bytes).ok())
        .unwrap_or_default()
}
fn credentials(tokens: &Value, previous: &Value) -> Result<Value> {
    let access = text(tokens, "access_token");
    if access.is_empty() {
        return Err(Error(
            "API_ERROR",
            "OpenAI answered without an access token".into(),
        ));
    }
    // Only an absent or null replacement retains the previous grant.
    // As in the Bun lifecycle, only strings are eligible for later refresh.
    let refresh = tokens
        .get("refresh_token")
        .filter(|value| !value.is_null())
        .unwrap_or(&previous["refreshToken"]);
    if !js_truthy(refresh) {
        return Err(Error(
            "API_ERROR",
            "OpenAI answered without a refresh token".into(),
        ));
    }
    let id = tokens["id_token"].as_str().or(previous["idToken"].as_str());
    let info = claims(id.unwrap_or_default());
    let account = info["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .unwrap_or_else(|| text(previous, "accountId"));
    if account.is_empty() {
        return Err(Error(
            "API_ERROR",
            "OpenAI's answer names no ChatGPT account".into(),
        ));
    }
    let expires = claims(access)["exp"]
        .as_f64()
        .map(|exp| exp * 1000.)
        .map(crate::lifecycle::expiry_millis)
        .unwrap_or_else(|| json!(chrono::Utc::now().timestamp_millis() + 3600000));
    let mut c = previous.clone();
    c["kind"] = "chatgpt".into();
    c["accessToken"] = access.into();
    c["refreshToken"] = refresh.clone();
    c["expiresAt"] = expires;
    c["accountId"] = account.into();
    if let Some(id) = id {
        c["idToken"] = id.into()
    }
    if let Some(email) = info["email"].as_str() {
        c["email"] = email.into()
    }
    Ok(c)
}
fn authorize_params(challenge: String) -> Vec<(&'static str, String)> {
    vec![
        ("response_type", "code".into()),
        ("client_id", CLIENT.into()),
        ("scope", "openid profile email offline_access".into()),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".into()),
        ("id_token_add_organizations", "true".into()),
        ("codex_cli_simplified_flow", "true".into()),
        ("originator", "codex_cli_rs".into()),
    ]
}
fn sign_in(manual: bool, model: Option<Value>) -> Result<Value> {
    let (verifier, challenge) = crate::oauth::pkce();
    let (code, redirect) = crate::oauth::authorize(
        "ChatGPT",
        manual,
        1455,
        AUTHORIZE,
        authorize_params(challenge),
    )?;
    let tokens = exchange(
        TOKEN,
        Grant::SignIn {
            code: &code,
            redirect: &redirect,
            verifier: &verifier,
        },
    )?;
    let mut c = credentials(&tokens, &Value::Null)?;
    if let Some(model) = model {
        c["model"] = model
    }
    Ok(c)
}
fn refresh_at(c: &Value, policy: crate::lifecycle::Refresh, url: &str) -> Result<Option<Value>> {
    if c["kind"] != "chatgpt" || !policy.due(c.get("expiresAt"), true) {
        return Ok(None);
    }
    let Some(token) = c["refreshToken"].as_str() else {
        return Ok(None);
    };
    let updated = exchange(url, Grant::Refresh(token))?;
    credentials(&updated, c).map(Some)
}
pub(crate) fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    refresh_at(c, policy, TOKEN)
}
pub(crate) fn renew(a: &Args, id: &str, existing: &Value) -> Result<Value> {
    if existing["kind"] == "apiKey" {
        return Err(invalid(format!(
            "chatgpt / {id} uses an API key; there is no sign-in to renew\nSuggestion: Run: agentio chatgpt profile add --profile {id}"
        )));
    }
    eprintln!("\nSigning in to ChatGPT again for chatgpt / {id}...");
    sign_in(
        a.has("no-browser"),
        existing.get("model").filter(|v| js_truthy(v)).cloned(),
    )
}
pub(crate) fn setup(a: &Args) -> Result<profiles::SetupResult> {
    let method = sign_in_method(
        a,
        &json!({
            "label":"Sign in with","kind":"choice","default":"chatgpt",
            "choices":[
                {"value":"chatgpt","label":"ChatGPT account (subscription)"},
                {"value":"apiKey","label":"OpenAI API key"}
            ]
        }),
        "api-key",
        "apiKey",
    )?;
    let mut questions = setup::Questions::default();
    let model = default_model(&mut questions, a, "Blank for Codex's default")?;
    let (c, summary) = if method == "apiKey" {
        let api_key = questions.answer_or_ask(
            &json!({"label":"OpenAI API key","kind":"secret"}),
            a.get("api-key"),
        )?;
        let mut c = json!({"kind":"apiKey","apiKey":api_key});
        if let Some(m) = model {
            c["model"] = m.into()
        }
        (c, String::from("OpenAI API key saved"))
    } else {
        let c = sign_in(a.has("no-browser"), model.map(Value::from))?;
        let who = c["email"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| format!(" as {s}"))
            .unwrap_or_default();
        (c, format!("Signed in to ChatGPT{who}"))
    };

    Ok(profiles::SetupResult::new(
        "default",
        c,
        Some(&format!("{summary}; prompts run through codex")),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_http::{Response, Server};

    #[test]
    #[ignore = "Uses pinned Bun reference in the Docker dev image"]
    fn compare_bun() {
        let output = std::process::Command::new("bun")
            .arg("tests/chatgpt.ts")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut initial = credentials(&data["first"], &Value::Null).unwrap();
        initial["model"] = "fixture".into();
        assert_eq!(initial, data["initial"]);
        let next = credentials(&data["next"], &initial).unwrap();
        assert_eq!(next, data["refresh"]);
        assert_eq!(
            credentials(&data["replacement"], &next).unwrap(),
            data["replaced"]
        );
        let mut params = authorize_params(crate::oauth::pkce_challenge("sample-verifier"));
        params.push(("state", "fixture".into()));
        params.push(("redirect_uri", "http://localhost:1455/auth/callback".into()));
        let parsed = url::Url::parse(&crate::google::query(AUTHORIZE, &params)).unwrap();
        let actual: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(json!(actual), data["params"]);
    }

    #[test]
    fn code_exchange_rotating_refresh_and_errors() {
        let server = Server::http("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/oauth/token", server.server_addr());
        let peer = std::thread::spawn(move || {
            for step in 0..4 {
                let mut req = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                assert_eq!(req.url(), "/oauth/token");
                assert_eq!(req.method().as_str(), "POST");
                let mut raw = String::new();
                req.as_reader().read_to_string(&mut raw).unwrap();
                let content = req
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Content-Type"))
                    .unwrap()
                    .value
                    .as_str();
                let reply = if step == 0 {
                    assert!(content.starts_with("application/x-www-form-urlencoded"));
                    let form: std::collections::HashMap<_, _> =
                        url::form_urlencoded::parse(raw.as_bytes())
                            .into_owned()
                            .collect();
                    assert_eq!(
                        json!(form),
                        json!({"client_id":CLIENT,"grant_type":"authorization_code","code":"demo+code","redirect_uri":"http://localhost:1455/auth/callback","code_verifier":"verifier"})
                    );
                    let payload = URL_SAFE_NO_PAD.encode(
                        json!({"https://api.openai.com/auth":{"chatgpt_account_id":"acct"}})
                            .to_string(),
                    );
                    json!({"access_token":"opaque","refresh_token":"synthetic","id_token":format!("a.{payload}.c")})
                } else {
                    assert!(content.starts_with("application/json"));
                    assert_eq!(
                        serde_json::from_str::<Value>(&raw).unwrap(),
                        json!({"client_id":CLIENT,"scope":"openid profile email","grant_type":"refresh_token","refresh_token":match step{1=>"synthetic",2=>"replacement",_=>""}})
                    );
                    if step == 1 {
                        json!({"access_token":"new","refresh_token":"replacement"})
                    } else if step == 2 {
                        json!({"error_description":"invalid replacement"})
                    } else {
                        json!({"error":"missing token"})
                    }
                };
                req.respond(
                    Response::from_string(reply.to_string()).with_status_code(if step >= 2 {
                        401
                    } else {
                        200
                    }),
                )
                .unwrap();
            }
        });
        let result = exchange(
            &endpoint,
            Grant::SignIn {
                code: "demo+code",
                redirect: "http://localhost:1455/auth/callback",
                verifier: "verifier",
            },
        )
        .unwrap();
        let mut initial = credentials(&result, &Value::Null).unwrap();
        assert!(
            refresh_at(&initial, crate::lifecycle::Refresh::Local, &endpoint)
                .unwrap()
                .is_none()
        );
        initial["expiresAt"] = (chrono::Utc::now().timestamp_millis() + 500000).into();
        initial["model"] = "model".into();
        assert!(
            refresh_at(&initial, crate::lifecycle::Refresh::Local, &endpoint)
                .unwrap()
                .is_none()
        );
        let renewed = refresh_at(&initial, crate::lifecycle::Refresh::Hub, &endpoint)
            .unwrap()
            .unwrap();
        assert_eq!(renewed["accountId"], "acct");
        assert_eq!(renewed["model"], "model");
        assert_eq!(renewed["refreshToken"], "replacement");
        let plugin = crate::plugins::lookup("chatgpt").unwrap();
        assert!(plugin.refresh.is_some());
        let remote = plugin.public_credentials(&renewed);
        assert!(remote.get("refreshToken").is_none());
        assert_eq!(remote["accessToken"], "new");
        let err = refresh_at(&renewed, crate::lifecycle::Refresh::Forced, &endpoint).unwrap_err();
        assert_eq!(err.0, "AUTH_EXPIRED");
        assert!(err.1.contains("[token]") && !err.1.contains("replacement"));
        let err = refresh_at(
            &json!({"kind":"chatgpt","refreshToken":""}),
            crate::lifecycle::Refresh::Local,
            &endpoint,
        )
        .unwrap_err();
        assert_eq!(err.0, "AUTH_EXPIRED");
        assert!(
            err.1
                .starts_with("OpenAI refused the ChatGPT sign-in: missing token\n")
        );
        peer.join().unwrap();
    }
}
