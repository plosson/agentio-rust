mod artifacts;
use crate::{
    ask,
    cli::*,
    google::{items, query, text},
    plugins::Context,
    profiles, services,
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    process::{Command, Stdio},
};
const CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CALLBACK: &str = "https://platform.claude.com/oauth/code/callback";
fn kind(token: &str) -> Result<&'static str> {
    if token.starts_with("sk-ant-oat") {
        Ok("oauth")
    } else if token.starts_with("sk-ant-api") {
        Ok("apiKey")
    } else {
        Err(invalid("This is not a Claude token or API key"))
    }
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    kind(text(c, "token"))?;
    Ok(match text(c, "kind") {
        "account" => "account sign-in",
        "oauth" => "subscription token",
        "apiKey" => "API key",
        _ => return Err(config("Invalid Claude profile")),
    }
    .into())
}
fn exchange(mut c: Value, body: Value) -> Result<Value> {
    let v = services::request(
        "POST",
        "https://platform.claude.com/v1/oauth/token",
        None,
        body,
    )?;
    if !text(&v, "access_token").starts_with("sk-ant-oat") {
        return Err(Error("AUTH_FAILED", "Missing Claude account token".into()));
    }
    c["kind"] = "account".into();
    c["token"] = v["access_token"].clone();
    if !text(&v, "refresh_token").is_empty() {
        c["refreshToken"] = v["refresh_token"].clone()
    }
    if text(&c, "refreshToken").is_empty() {
        return Err(Error("AUTH_FAILED", "Missing Claude refresh token".into()));
    }
    if v["account"]["email_address"].is_string() {
        c["email"] = v["account"]["email_address"].clone()
    }
    c["expiresAt"] = (chrono::Utc::now().timestamp_millis()
        + v["expires_in"].as_i64().filter(|n| *n > 0).unwrap_or(3600) * 1000)
        .into();
    Ok(c)
}
pub fn sign_in(c: Value, manual: bool) -> Result<Value> {
    let verifier = crate::keys::random::<48>();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = crate::keys::random::<32>();
    let auth=query("https://claude.com/cai/oauth/authorize",&[("code","true".into()),("client_id",CLIENT.into()),("response_type","code".into()),("redirect_uri",CALLBACK.into()),("scope","user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload user:plugins".into()),("code_challenge",challenge),("code_challenge_method","S256".into()),("state",state.clone())]);
    eprintln!("Open this address to sign in to Claude:\n{auth}");
    if !manual {
        crate::oauth::launch_browser(&auth);
    }
    let reply = prompt("Code shown after signing in", true)?;
    let (code, returned) = reply
        .split_once('#')
        .ok_or_else(|| invalid("Paste the whole code, including the part after #"))?;
    if returned != state || code.is_empty() {
        return Err(Error(
            "AUTH_FAILED",
            "The pasted code belongs to another sign-in".into(),
        ));
    }
    exchange(
        c,
        json!({"grant_type":"authorization_code","client_id":CLIENT,"code":code,"code_verifier":verifier,"redirect_uri":CALLBACK,"state":state}),
    )
}
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if c["kind"] != "account"
        || !c["refreshToken"].is_string()
        || !policy.due(c["expiresAt"].as_i64(), true)
    {
        return Ok(None);
    }
    exchange(
        c.clone(),
        json!({"grant_type":"refresh_token","client_id":CLIENT,"refresh_token":c["refreshToken"]}),
    )
    .map(Some)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    if !c.is_null() && c["kind"] != "account" {
        let kind = if c["kind"] == "apiKey" {
            "API key"
        } else {
            "setup token"
        };
        return Err(invalid(format!(
            "claude / {id} uses a {kind}; there is no sign-in to renew\nSuggestion: Run: agentio claude profile add --method account --profile {id}"
        )));
    }
    eprintln!("\nSigning in to Claude again for claude / {id}...");
    let mut next = json!({});
    if c["model"].is_string() {
        next["model"] = c["model"].clone();
    }
    sign_in(next, a.has("no-browser"))
}
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let method = match a.get("method") {
        Some(s) => s.to_owned(),
        None if a.has("token") => "paste".into(),
        None => prompt("Sign-in method (account, setupToken or paste)", false)?,
    };
    if a.has("token") && method != "paste" {
        return Err(invalid("--token requires --method paste"));
    }
    let mut c = match method.as_str() {
        "account" => sign_in(json!({}), a.has("no-browser"))?,
        "setupToken" | "paste" => {
            if method == "setupToken" {
                let status = Command::new("claude")
                    .arg("setup-token")
                    .env_clear()
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    .env("HOME", std::env::var_os("HOME").unwrap_or_default())
                    .status()?;
                if !status.success() {
                    return Err(config("claude setup-token failed"));
                }
            }
            let token = answer(a, "token", "Claude token or API key", true)?;
            json!({"kind":kind(&token)?,"token":token})
        }
        _ => return Err(invalid("Invalid Claude sign-in method")),
    };
    if let Some(model) = a.get("model").filter(|s| !s.trim().is_empty()) {
        c["model"] = model.trim().into()
    }
    let info = if c["kind"] == "account" {
        let who = c["email"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|e| format!(" as {e}"))
            .unwrap_or_default();
        format!(
            "Signed in to Claude{who}; prompts and artifacts use this sign-in, and agentio refreshes it"
        )
    } else {
        format!(
            "Claude {} saved; prompts run through the claude CLI",
            if c["kind"] == "oauth" {
                "subscription token"
            } else {
                "API key"
            }
        )
    };
    profiles::add(store, a, "claude", "default", c, Some(&info))?;
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    if ctx.args.path[1] == "artifacts" {
        return artifacts::run(ctx);
    }
    let a = ctx.args;
    let c = ctx.credentials;
    validate("claude", c)?;
    let prompt = a.arg(0)?.to_owned();
    let token = text(c, "token");
    let dir = tempfile::tempdir()?;
    let mut cmd = Command::new("claude");
    cmd.current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(
            if c["kind"] == "apiKey" {
                "ANTHROPIC_API_KEY"
            } else {
                "CLAUDE_CODE_OAUTH_TOKEN"
            },
            token,
        );
    cmd.args([
        "-p",
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--no-session-persistence",
        "--system-prompt",
        ask::optional(a, "system")?
            .unwrap_or("You are a helpful assistant. Answer the request directly."),
    ]);
    if let Some(m) = ask::optional(a, "model")?.or(c["model"].as_str()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = ask::optional(a, "effort")? {
        cmd.args(["--effort", e]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| config("Cannot start the claude CLI"))?;
    let mut stdin = child.stdin.take().unwrap();
    let sent = std::thread::spawn(move || stdin.write_all(prompt.as_bytes()));
    let output = child.wait_with_output()?;
    let sent = sent.join().map_err(|_| config("Cannot write prompt"))?;
    let v = serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default();
    if !output.status.success() || v["is_error"] == true {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = v["result"]
            .as_str()
            .unwrap_or(&stderr)
            .replace(token, "[token]")
            .chars()
            .take(500)
            .collect::<String>();
        let code = if v["api_error_status"] == 401
            || ["invalid api key", "oauth token", "authenticat", "/login"]
                .iter()
                .any(|s| msg.to_lowercase().contains(s))
        {
            "AUTH_FAILED"
        } else if v["api_error_status"] == 429 {
            "RATE_LIMITED"
        } else {
            "API_ERROR"
        };
        return Err(Error(code, format!("Claude Code failed: {msg}")));
    }
    sent?;
    let answer = v["result"]
        .as_str()
        .ok_or_else(|| Error("API_ERROR", "Claude Code answered without a result".into()))?;
    if a.has("json") {
        let model = v["modelUsage"].as_object().and_then(|o| o.keys().next());
        println!(
            "{}",
            json!({"answer":answer,"model":model,"usage":v["usage"],"costUsd":v["total_cost_usd"],"durationMs":v["duration_ms"].as_u64().unwrap_or(0)})
        )
    } else {
        print!("{answer}");
        if !answer.ends_with('\n') {
            println!()
        }
    }
    Ok(())
}
