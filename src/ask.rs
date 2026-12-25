pub(crate) mod chatgpt;
use crate::{cli::*, plugins::Context, store};
use serde_json::{Value, json};
pub(crate) mod external;
use external::Tool;

/// A supplied key selects the paste method, but an explicit method still
/// needs validation. Never consume a piped model or OAuth reply as a choice.
pub(crate) fn sign_in_method(
    args: &Args,
    spec: &Value,
    key_flag: &str,
    key_method: &str,
) -> Result<String> {
    if args.has(key_flag) {
        if let Some(value) = args.get("method") {
            let chosen = setup::answer_or_ask(spec, Some(value))?;
            if chosen != key_method {
                return Err(invalid(format!(
                    "--{key_flag} cannot be used with --method {chosen}"
                )));
            }
        }
        Ok(key_method.into())
    } else {
        setup::answer_or_ask(spec, args.get("method"))
    }
}

pub(crate) fn default_model(args: &Args, help: &str) -> Result<Option<String>> {
    let model = setup::answer_or_ask(
        &json!({"label":"Default model","kind":"text","required":false,"help":help}),
        args.get("model"),
    )?;
    Ok((!model.is_empty()).then_some(model))
}

pub(crate) fn optional<'a>(a: &'a Args, flag: &str) -> Result<Option<&'a str>> {
    match a.get(flag).map(|s| s.trim_matches(js_space)) {
        Some("") => Err(invalid(format!("--{flag} cannot be empty"))),
        other => Ok(other),
    }
}
// The shared ask contract validates flags and consumes piped input before
// looking up credentials or starting an external process.
pub fn prepare(a: &mut Args) -> Result<()> {
    for flag in ["model", "system", "effort"] {
        optional(a, flag)?;
    }
    let piped = read_stdin()?.unwrap_or_default();
    let prompt = [
        a.pos
            .first()
            .map_or("", String::as_str)
            .trim_matches(js_space),
        &piped,
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    if prompt.is_empty() {
        return Err(invalid(format!(
            "No prompt given\nSuggestion: Pass it as an argument, or pipe it: echo \"…\" | agentio {} ask",
            a.path[0]
        )));
    }
    a.pos = vec![prompt];
    Ok(())
}
pub fn chatgpt(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let c = ctx.credentials;
    if c["kind"] == "chatgpt" && !js_truthy(&c["accessToken"]) {
        return Err(Error("AUTH_FAILED","This ChatGPT profile has no access token\nSuggestion: Run: agentio profile reauth chatgpt <profile>".into()));
    }
    if c["kind"] == "apiKey" && !js_truthy(&c["apiKey"]) {
        return Err(Error(
            "AUTH_FAILED",
            "This ChatGPT profile has no API key\nSuggestion: Run: agentio chatgpt profile add"
                .into(),
        ));
    }
    let model = optional(a, "model")?.or(c["model"].as_str());
    let system = optional(a, "system")?;
    let effort = optional(a, "effort")?;
    let prompt = a.arg(0)?.to_owned();
    let start = std::time::Instant::now();
    let home = tempfile::tempdir()?;
    let cwd = tempfile::tempdir()?;
    let path = home.path().join("answer.txt");
    let mut command = Tool::Codex.command()?;
    command
        .current_dir(cwd.path())
        .env_clear()
        .env("CODEX_HOME", home.path())
        .env("HOME", home.path());
    for key in ["PATH", "LANG", "LC_ALL", "TERM", "TMPDIR"] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    match c["kind"].as_str() {
        Some("apiKey") if c["apiKey"].is_string() => {
            command.env("CODEX_API_KEY", c["apiKey"].as_str().unwrap());
        }
        Some("chatgpt") if c["accessToken"].is_string() => {
            let auth = json!({"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":c["idToken"].as_str().unwrap_or(""),"access_token":c["accessToken"],"refresh_token":"","account_id":c["accountId"].as_str().unwrap_or("")},"last_refresh":chrono::Utc::now().to_rfc3339()});
            store::private(
                &home.path().join("auth.json"),
                auth.to_string().as_bytes(),
                true,
            )?;
        }
        _ => return Err(Error("AUTH_FAILED", "Missing ChatGPT credential".into())),
    }
    command
        .args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--ignore-rules",
            "-s",
            "read-only",
            "--json",
            "-o",
        ])
        .arg(&path);
    if let Some(model) = model {
        command.args(["-m", model]);
    }
    for (key, value) in [
        ("developer_instructions", system),
        ("model_reasoning_effort", effort),
    ] {
        if let Some(v) = value {
            command.arg("-c").arg(format!("{key}={}", json!(v)));
        }
    }
    let output = Tool::Codex.run(command.arg("-"), prompt)?;
    let mut usage = Value::Null;
    let mut error = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event["type"].as_str() {
            Some("turn.completed") if event["usage"].is_object() => usage = event["usage"].clone(),
            Some("error" | "turn.failed") if error.is_none() => {
                error = event["message"]
                    .as_str()
                    .or(event["error"]["message"].as_str())
                    .map(String::from)
            }
            _ => (),
        }
    }
    if !output.status.success() || error.is_some() {
        let mut msg = error.unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).into_owned());
        for k in ["accessToken", "apiKey", "idToken", "refreshToken"] {
            if let Some(s) = c[k].as_str().filter(|v| !v.is_empty()) {
                msg = msg.replace(s, "[token]")
            }
        }
        let mut msg = msg.trim().chars().take(500).collect::<String>();
        if msg.is_empty() {
            msg = format!("exit code {}", output.status.code().unwrap_or(1))
        }
        let lower = msg.to_lowercase();
        let http = |code: &str| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|s| s == code)
        };
        if http("401")
            || lower.contains("unauthorized")
            || lower
                .split_once("token")
                .is_some_and(|(_, tail)| tail.contains("expired") || tail.contains("invalid"))
        {
            let suggestion = if c["kind"] == "apiKey" {
                "Run: agentio chatgpt profile add"
            } else {
                "Run: agentio profile reauth chatgpt <profile>"
            };
            return Err(Error(
                "AUTH_EXPIRED",
                format!(
                    "OpenAI refused the profile's credentials: {msg}\nSuggestion: {suggestion}"
                ),
            ));
        }
        if http("429") || lower.contains("rate limit") || lower.contains("usage limit") {
            return Err(Error(
                "RATE_LIMITED",
                format!("ChatGPT's limit is reached: {msg}\nSuggestion: Wait and retry"),
            ));
        }
        return Err(Error("API_ERROR", format!("Codex failed: {msg}")));
    }
    let answer = std::fs::read_to_string(path).unwrap_or_default();
    if answer.trim().is_empty() {
        return Err(Error(
            "API_ERROR",
            "Codex finished without an answer".into(),
        ));
    }
    if a.has("json") {
        println!(
            "{}",
            json!({"answer":answer,"model":model,"usage":usage,"costUsd":null,"durationMs":start.elapsed().as_millis()})
        )
    } else {
        print!("{answer}");
        if !answer.ends_with('\n') {
            println!()
        }
    }
    Ok(())
}
// The reference status check only enforces fields for recognized kinds.
// Running a prompt independently requires an actual token or key.
pub fn validate(_: &str, c: &Value) -> Result<Option<String>> {
    match c["kind"].as_str() {
        Some("chatgpt") if !js_truthy(&c["accessToken"]) => Err(config("No usable credential")),
        Some("apiKey") if !js_truthy(&c["apiKey"]) => Err(config("No usable credential")),
        Some("apiKey") => Ok(Some("API key".into())),
        _ => Ok(Some(
            c["email"].as_str().unwrap_or("ChatGPT sign-in").into(),
        )),
    }
}
