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
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;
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
pub fn validate(_: &str, c: &Value) -> Result<Option<Value>> {
    let token=match c.get("token"){
        Some(Value::String(token))=>token,
        None | Some(Value::Null)=>return Err(Error("UNKNOWN_ERROR",format!("{} is not an object (evaluating 'token.startsWith')",js_field(c,"token")))),
        _=>return Err(Error("UNKNOWN_ERROR",r#"token.startsWith is not a function. (In 'token.startsWith("sk-ant-oat")', 'token.startsWith' is undefined)"#.into())),
    };
    kind(token)?;
    Ok(Some(
        // Bun indexes the label and environment maps with the stored
        // kind. Imported one-element arrays resolve to the same JS key.
        match js_field_ref(c, "kind").as_ref() {
            "account" => "account sign-in",
            "oauth" => "subscription token",
            "apiKey" => "API key",
            _ => return Ok(None),
        }
        .into(),
    ))
}
pub fn setup(a: &Args) -> Result<profiles::SetupResult> {
    const HINT: &str = "`claude` is not installed here; prompts need it. Install it with `curl -fsSL https://claude.ai/install.sh | bash`.";
    let installed = Tool::Claude.path();
    let mut choices = vec![
        json!({"value":"account","label":"Sign in with my Claude account in the browser (renews itself)"}),
    ];
    // An explicit setupToken request can fall back to pasting a token even
    // on a machine without Claude Code. Only offer it in the menu if present.
    if installed.is_some() || a.has("method") {
        choices.push(json!({"value":"setupToken","label":"Create a subscription token now (runs claude setup-token; lasts a year)"}));
    } else if !a.has("token") {
        eprintln!("{HINT}");
    }
    choices.push(json!({"value":"paste","label":"Paste a token or API key I already have"}));
    let method = ask::sign_in_method(
        a,
        &json!({
            "label":"How do you want to add Claude?", "kind":"choice","default":"account","choices":choices
        }),
        "token",
        "paste",
    )?;
    let mut questions = crate::cli::setup::Questions::default();
    let mut c = json!({});
    if method != "account" {
        if method == "setupToken" {
            if let Some(path) = installed {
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
        let token = questions.answer_or_ask(
            &json!({"label":"Token or API key","kind":"secret"}),
            a.get("token"),
        )?;
        c = json!({"token":token,"kind":kind(&token)?});
    }
    if let Some(model) = ask::default_model(
        &mut questions,
        a,
        "Such as opus or sonnet; blank for Claude Code's default",
    )? {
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
    Ok(profiles::SetupResult::new("default", c, Some(&info)))
}
pub fn run(ctx: &Context) -> Result<()> {
    if ctx.args.path[1] == "artifacts" {
        return artifacts::run(ctx);
    }
    let a = ctx.args;
    let c = ctx.credentials;
    validate("claude", c)?.ok_or_else(|| config("Invalid Claude profile"))?;
    let prompt = a.arg(0)?.to_owned();
    let token = text(c, "token");
    let dir = paths::private_tempdir("agentio-claude-")?;
    let mut cmd = Tool::Claude.prompt_command(dir.path())?;
    cmd.current_dir(dir.path()).env(
        if js_field_ref(c, "kind") == "apiKey" {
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
    if let Some(m) = ask::optional(a, "model")?
        .or(c["model"].as_str())
        .filter(|v| !v.is_empty())
    {
        cmd.args(["--model", m]);
    }
    if let Some(e) = ask::optional(a, "effort")? {
        cmd.args(["--effort", e]);
    }
    let output = Tool::Claude.run(&mut cmd, prompt)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let clean = |s: &str| ask::clean_error(s, [token]);
    let raw = stdout.trim_matches(js_space);
    let Some(v) = json_for_output(raw)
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
    if !output.status.success() || js_truthy(&v["is_error"]) || ask::overflowed(raw, &v, "is_error")
    {
        let mut msg = clean(v["result"].as_str().unwrap_or(&stderr));
        if msg.is_empty() {
            msg = "unknown error".into()
        }
        let lower = msg.to_lowercase();
        if v["api_error_status"].as_f64() == Some(401.0)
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
        if v["api_error_status"].as_f64() == Some(429.0) {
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
    // Object.keys lists array indices first, then other names in insertion order.
    let model = match &v["modelUsage"] {
        Value::Array(values) if !values.is_empty() => Some("0"),
        Value::String(value) if !value.is_empty() => Some("0"),
        Value::Object(values) => values
            .keys()
            .min_by_key(|key| {
                key.parse::<u32>()
                    .ok()
                    .filter(|n| n.to_string() == **key)
                    .unwrap_or(u32::MAX)
            })
            .map(String::as_str),
        _ => None,
    };
    ask::print_answer(
        a,
        answer,
        model,
        &v["usage"],
        v["total_cost_usd"].as_number(),
        if ask::overflowed(raw, &v, "duration_ms") {
            None
        } else {
            Some(
                v["duration_ms"]
                    .as_number()
                    .cloned()
                    .unwrap_or_else(|| 0.into()),
            )
        },
    );
    Ok(())
}
