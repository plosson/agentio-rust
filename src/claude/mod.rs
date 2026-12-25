mod lifecycle;
mod oauth;
pub use lifecycle::{refresh, renew};
use oauth::sign_in;
mod artifacts;
use crate::{
    ask,
    cli::*,
    google::{items, text},
    plugins::Context,
    profiles,
};
pub(crate) use artifacts::prepare;
use ask::external::Tool;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::IsTerminal, process::Command};
fn kind(token: &str) -> Result<&'static str> {
    if token.starts_with("sk-ant-oat") {
        Ok("oauth")
    } else if token.starts_with("sk-ant-api") {
        Ok("apiKey")
    } else {
        Err(invalid(
            "This is not a Claude token or API key\nSuggestion: Run `claude setup-token` for a subscription token (sk-ant-oat…), or create an API key (sk-ant-api…) at console.anthropic.com",
        ))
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
pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    const HINT: &str = "`claude` is not installed here; prompts need it. Install it with `curl -fsSL https://claude.ai/install.sh | bash`.";
    let method = match a.get("method").map(str::trim) {
        Some("") => return Err(invalid("How do you want to add Claude? is required")),
        Some(m @ ("account" | "setupToken" | "paste")) => m,
        Some(_) => {
            return Err(invalid(
                "How do you want to add Claude? must be one of: account, setupToken, paste",
            ));
        }
        None if a.has("token") => "paste",
        None => {
            let mut options = vec![(
                "account",
                "Sign in with my Claude account in the browser (renews itself)",
            )];
            if Tool::Claude.path().is_some() {
                options.push((
                    "setupToken",
                    "Create a subscription token now (runs claude setup-token; lasts a year)",
                ))
            } else {
                eprintln!("{HINT}")
            }
            options.push(("paste", "Paste a token or API key I already have"));
            let labels = options
                .iter()
                .map(|(_, label)| label.to_string())
                .collect::<Vec<_>>();
            if std::io::stdin().is_terminal() {
                options[select("How do you want to add Claude?", &labels)?].0
            } else {
                "account"
            }
        }
    };
    if a.has("token") && method != "paste" {
        return Err(invalid(format!(
            "--token cannot be used with --method {method}"
        )));
    }
    let mut c = json!({});
    if method != "account" {
        if method == "setupToken" {
            if let Some(path) = Tool::Claude.path() {
                eprintln!(
                    "Opening `claude setup-token`; copy the token it shows, then paste it below."
                );
                let mut cmd = Command::new(path);
                for (key, _) in std::env::vars_os() {
                    if key.to_string_lossy().starts_with("AGENTIO_") {
                        cmd.env_remove(key);
                    }
                }
                if !cmd.arg("setup-token").status()?.success() {
                    eprintln!(
                        "`claude setup-token` did not finish. A token can still be pasted below."
                    );
                }
            } else {
                eprintln!("{HINT} A token can still be pasted now.")
            }
        }
        let token = match a.get("token") {
            Some(t) => t.trim().to_owned(),
            None => prompt("? Token or API key", true)?,
        };
        if token.is_empty() {
            return Err(invalid("Token or API key is required"));
        }
        c = json!({"token":token,"kind":kind(&token)?});
    }
    let model = match a.get("model") {
        Some(m) => m.trim().to_owned(),
        None => {
            eprintln!("Such as opus or sonnet; blank for Claude Code's default");
            eprint!("? Default model: ");
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line)? == 0 {
                eprintln!()
            }
            line.trim().to_owned()
        }
    };
    if !model.is_empty() {
        c["model"] = model.into()
    }
    if method == "account" {
        c = sign_in(c, a.has("no-browser"))?;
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
    let mut cmd = Tool::Claude.command()?;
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
    let output = Tool::Claude.run(&mut cmd, prompt)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let clean = |s: &str| {
        let redacted = s.replace(token, "[token]");
        let units = redacted.trim().encode_utf16().take(500).collect::<Vec<_>>();
        String::from_utf16_lossy(&units)
    };
    let Some(v) = serde_json::from_str::<Value>(stdout.trim())
        .ok()
        .filter(|v| v.is_object() || v.is_array())
    else {
        let mut detail = clean(&stderr);
        if detail.is_empty() {
            detail = clean(&stdout)
        }
        return Err(Error(
            "API_ERROR",
            if !output.status.success() && !detail.is_empty() {
                format!("Claude Code failed: {detail}")
            } else {
                "Claude Code did not answer with JSON".into()
            },
        ));
    };
    if !output.status.success() || v["is_error"] == true {
        let mut msg = clean(v["result"].as_str().unwrap_or(&stderr));
        if msg.is_empty() {
            msg = "unknown error".into()
        }
        let lower = msg.to_lowercase();
        if v["api_error_status"] == 401
            || ["invalid api key", "oauth token", "authenticat", "/login"]
                .iter()
                .any(|s| lower.contains(s))
        {
            return Err(Error(
                "AUTH_FAILED",
                format!(
                    "Claude refused the profile's credentials: {msg}\nSuggestion: Run: agentio claude profile add, with a new token from `claude setup-token` or a new API key"
                ),
            ));
        }
        if v["api_error_status"] == 429 {
            return Err(Error(
                "RATE_LIMITED",
                format!("Claude's limit is reached: {msg}\nSuggestion: Wait and retry"),
            ));
        }
        return Err(Error("API_ERROR", format!("Claude Code failed: {msg}")));
    }
    let answer = v["result"]
        .as_str()
        .ok_or_else(|| Error("API_ERROR", "Claude Code answered without a result".into()))?;
    if a.has("json") {
        let model = v["modelUsage"].as_object().and_then(|o| o.keys().next());
        println!(
            "{}",
            json!({"answer":answer,"model":model,"usage":v["usage"],"costUsd":v["total_cost_usd"].as_number(),"durationMs":v["duration_ms"].as_number().cloned().unwrap_or_else(||0.into())})
        )
    } else {
        print!("{answer}");
        if !answer.ends_with('\n') {
            println!()
        }
    }
    Ok(())
}
