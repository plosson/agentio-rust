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

pub(crate) fn default_model(
    questions: &mut setup::Questions,
    args: &Args,
    help: &str,
) -> Result<Option<String>> {
    let model = questions.answer_or_ask(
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
/// Both vendor adapters apply the JavaScript limit after removing credentials.
pub(crate) fn clean_error<'a>(message: &str, secrets: impl IntoIterator<Item = &'a str>) -> String {
    let mut redacted = message.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[token]");
        }
    }
    let units: Vec<_> = redacted
        .trim_matches(js_space)
        .encode_utf16()
        .take(500)
        .collect();
    String::from_utf16_lossy(&units)
}

// json_for_output maps overflowing numbers to their serialized value (null).
// For fields inspected before serialization, distinguish this from a literal
// null. Only re-read the raw object when the field is present and null.
pub(crate) fn overflowed(raw: &str, value: &Value, key: &str) -> bool {
    if value.get(key) != Some(&Value::Null) {
        return false;
    }
    type Fields<'a> = std::collections::HashMap<String, &'a serde_json::value::RawValue>;
    serde_json::from_str::<Fields<'_>>(raw)
        .is_ok_and(|fields| fields.get(key).is_some_and(|v| v.get() != "null"))
}

pub(crate) fn print_answer(
    a: &Args,
    answer: &str,
    model: Option<&str>,
    usage: &Value,
    cost: Option<&serde_json::Number>,
    duration: Option<serde_json::Number>,
) {
    if a.has("json") {
        println!(
            "{}",
            js_json(
                &json!({"answer":answer,"model":model,"usage":usage,"costUsd":cost,"durationMs":duration}),
                false
            )
        );
    } else {
        print!("{answer}");
        if !answer.ends_with('\n') {
            println!();
        }
    }
}

fn codex_events(stdout: &[u8]) -> Result<(Value, Option<String>)> {
    let mut usage = Value::Null;
    let mut error: Option<String> = None;
    let stdout = stdout.strip_prefix(b"\xef\xbb\xbf").unwrap_or(stdout);
    for line in String::from_utf8_lossy(stdout).lines() {
        let Ok(mut event) = json_for_output(line) else {
            continue;
        };
        if event.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "null is not an object (evaluating 'event.type')".into(),
            ));
        }
        let message = match event["type"].as_str() {
            Some("turn.completed")
                if js_truthy(&event["usage"]) || overflowed(line, &event, "usage") =>
            {
                usage = event["usage"].take();
                continue;
            }
            Some("error") => event["message"].as_str(),
            Some("turn.failed") => event["error"]["message"].as_str(),
            _ => None,
        };
        // An empty message overrides stderr on a nonzero exit, but does
        // not fail a successful run or hide a later diagnostic.
        if error.as_deref().is_none_or(str::is_empty)
            && let Some(message) = message
        {
            error = Some(message.into());
        }
    }
    Ok((usage, error))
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
    let home = paths::private_tempdir("agentio-codex-home-")?;
    let cwd = paths::private_tempdir("agentio-codex-")?;
    let path = home.path().join("answer.txt");
    let mut command = Tool::Codex.prompt_command(home.path())?;
    command
        .current_dir(cwd.path())
        .env("CODEX_HOME", home.path());
    match c["kind"].as_str() {
        Some("apiKey") if c["apiKey"].is_string() => {
            command.env("CODEX_API_KEY", c["apiKey"].as_str().unwrap());
        }
        Some("chatgpt") if c["accessToken"].is_string() => {
            let auth = json!({"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":c["idToken"].as_str().unwrap_or(""),"access_token":c["accessToken"],"refresh_token":"","account_id":c["accountId"].as_str().unwrap_or("")},"last_refresh":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)});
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
    if let Some(model) = model.filter(|v| !v.is_empty()) {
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
    let (usage, error) = codex_events(&output.stdout)?;
    if !output.status.success() || error.as_deref().is_some_and(|s| !s.is_empty()) {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut msg = clean_error(
            error.as_deref().unwrap_or(&stderr),
            ["accessToken", "apiKey", "idToken", "refreshToken"]
                .into_iter()
                .filter_map(|k| c[k].as_str()),
        );
        if msg.is_empty() {
            msg = format!("exit code {}", child_exit_code(output.status))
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
                .split(['\r', '\n', '\u{2028}', '\u{2029}'])
                .any(|line| {
                    line.split_once("token").is_some_and(|(_, tail)| {
                        tail.contains("expired") || tail.contains("invalid")
                    })
                })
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
    let bytes = std::fs::read(path).unwrap_or_default();
    let answer = String::from_utf8_lossy(&bytes);
    if answer.trim_matches(js_space).is_empty() {
        return Err(Error(
            "API_ERROR",
            "Codex finished without an answer".into(),
        ));
    }
    print_answer(
        a,
        &answer,
        model,
        &usage,
        None,
        Some((start.elapsed().as_millis() as u64).into()),
    );
    Ok(())
}
// The reference status check only enforces fields for recognized kinds.
// Running a prompt independently requires an actual token or key.
pub fn validate(_: &str, c: &Value) -> Result<Option<Value>> {
    match c["kind"].as_str() {
        Some("chatgpt") if !js_truthy(&c["accessToken"]) => Err(config("No usable credential")),
        Some("apiKey") if !js_truthy(&c["apiKey"]) => Err(config("No usable credential")),
        Some("apiKey") => Ok(Some("API key".into())),
        _ if c["email"].is_null() => Ok(Some("ChatGPT sign-in".into())),
        _ => Ok(Some(c["email"].clone())),
    }
}
