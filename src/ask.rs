pub(crate) mod chatgpt;
use crate::{cli::*, plugins::Context, profiles, services, store};
use serde_json::{Value, json};
use std::{
    io::{IsTerminal, Read, Write},
    process::{Command, Stdio},
};
pub(crate) fn optional<'a>(a: &'a Args, flag: &str) -> Result<Option<&'a str>> {
    match a.get(flag).map(str::trim) {
        Some("") => Err(invalid(format!("--{flag} cannot be empty"))),
        other => Ok(other),
    }
}
pub(crate) fn stdin() -> Result<String> {
    let mut s = String::new();
    if !std::io::stdin().is_terminal() {
        std::io::stdin().read_to_string(&mut s)?;
    }
    Ok(s.trim().to_owned())
}
// The shared ask contract validates flags and consumes piped input before
// looking up credentials or starting an external process.
pub fn prepare(a: &mut Args) -> Result<()> {
    for flag in ["model", "system", "effort"] {
        optional(a, flag)?;
    }
    let piped = stdin()?;
    let prompt = [a.pos.first().map_or("", String::as_str).trim(), &piped]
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
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let key = optional(a, "api-key")?.ok_or_else(|| invalid("Provide --api-key"))?;
    let mut c = json!({"apiKey":key});
    if let Some(model) = optional(a, "model")? {
        c["model"] = model.into()
    }
    jev(
        &c,
        None,
        json!("Hello there"),
        json!({"type":"noul","instructions":"Is this a greeting?"}),
    )?;
    let info = c["model"]
        .as_str()
        .map(|m| format!("Connected to Jev ({m})"))
        .unwrap_or_else(|| "Connected to Jev".into());
    profiles::add(store, a, "jev", "default", c, Some(&info))?;
    Ok(())
}
fn jev(c: &Value, model: Option<&str>, state: Value, q: Value) -> Result<Value> {
    let model = model.or(c["model"].as_str()).unwrap_or("jev-latest");
    let payload = json!({"model":model,"state":state,"questions":{"answer":q}});
    let reply = services::request(
        "POST",
        "https://api.typesafe.ai/v1/systemone",
        Some(
            c["apiKey"]
                .as_str()
                .ok_or_else(|| config("Missing API key"))?,
        ),
        payload,
    )?;
    let mut answer = reply["answers"]["answer"].clone();
    if answer["type"] != q["type"]
        || !match q["type"].as_str() {
            Some("noul") => answer["noul"].is_number(),
            Some("choice") => answer["choice"].is_string() && answer["confidence"].is_number(),
            Some("score") => answer["score"].is_number() && answer["confidence"].is_number(),
            _ => false,
        }
    {
        return Err(Error(
            "API_ERROR",
            "Jev answered without a usable answer".into(),
        ));
    }
    answer["model"] = reply["model"].as_str().unwrap_or(model).into();
    answer["usage"] = reply["usage"].clone();
    Ok(answer)
}
fn question(a: &Args, op: &str) -> Result<(Value, f64)> {
    let question = a.arg(0)?.trim();
    if question.is_empty() {
        return Err(invalid("The question cannot be blank"));
    }
    let mut q = json!({"type":op,"instructions":question});
    let mut threshold = 0.5;
    match op {
        "choice" => {
            let opts = a
                .flags
                .get("option")
                .filter(|v| (2..=255).contains(&v.len()))
                .ok_or_else(|| invalid("A choice needs 2 to 255 options"))?;
            for raw in opts {
                let (key, desc) = raw
                    .split_once('=')
                    .map(|(k, v)| (k.trim(), v.trim()))
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .ok_or_else(|| invalid("Use --option key=description"))?;
                if q["criteria"].get(key).is_some() {
                    return Err(invalid(format!("Duplicate option {key}")));
                }
                q["criteria"][key] = desc.into();
            }
        }
        "score" => {
            let levels = a
                .flags
                .get("level")
                .filter(|v| (2..=10).contains(&v.len()) && v.iter().all(|l| !l.trim().is_empty()))
                .ok_or_else(|| invalid("A score needs 2 to 10 --level values, lowest first"))?;
            q["criteria"] = json!(levels.iter().map(|s| s.trim()).collect::<Vec<_>>())
        }
        "yesno" => {
            q["type"] = "noul".into();
            let raw = a.get("threshold").unwrap_or("0.5").trim();
            let valid = matches!(raw, "0" | "1")
                || raw.split_once('.').is_some_and(|(n, f)| {
                    matches!(n, "" | "0" | "1")
                        && !f.is_empty()
                        && f.bytes()
                            .all(|b| b.is_ascii_digit() && (n != "1" || b == b'0'))
                });
            if !valid {
                return Err(invalid("--threshold must be a number from 0 to 1"));
            }
            threshold = raw.parse().map_err(|_| invalid("Invalid threshold"))?
        }
        _ => return Err(invalid("Unknown question type")),
    }
    Ok((q, threshold))
}
pub fn evaluate(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let (q, threshold) = question(a, &op)?;
    let piped = stdin()?;
    if !piped.is_empty() && a.has("state") {
        return Err(invalid("Input given both on stdin and with --state"));
    }
    let raw = a.get("state").unwrap_or(&piped).trim();
    if raw.is_empty() {
        return Err(invalid("No input to evaluate"));
    }
    let state = serde_json::from_str::<Value>(raw)
        .ok()
        .filter(|v| v.is_array() || v.is_object())
        .unwrap_or_else(|| raw.into());
    let v = jev(ctx.credentials, optional(a, "model")?, state, q)?;
    let n = v["noul"].as_f64().unwrap_or_default();
    if a.has("json") {
        println!("{v}")
    } else {
        let confidence = v["confidence"].as_f64().unwrap_or_default();
        match op.as_str() {
            "choice" => println!("{} {confidence:.2}", v["choice"].as_str().unwrap()),
            "score" => println!("{} (confidence {confidence:.2})", v["score"]),
            _ => println!("{} {n:.2}", if n >= threshold { "yes" } else { "no" }),
        }
    }
    if op == "yesno" && n < threshold {
        std::process::exit(1)
    }
    Ok(())
}
pub fn chatgpt(ctx: &Context) -> Result<()> {
    let a = ctx.args;
    let c = ctx.credentials;
    let model = optional(a, "model")?.or(c["model"].as_str());
    let system = optional(a, "system")?;
    let effort = optional(a, "effort")?;
    let prompt = a.arg(0)?.to_owned();
    let start = std::time::Instant::now();
    let home = tempfile::tempdir()?;
    let cwd = tempfile::tempdir()?;
    let path = home.path().join("answer.txt");
    let mut command = Command::new("codex");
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
    let mut child = command
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| config("Cannot launch Codex CLI"))?;
    let mut pipe = child.stdin.take().unwrap();
    let sender = std::thread::spawn(move || pipe.write_all(prompt.as_bytes()));
    let output = child.wait_with_output()?;
    let sent = sender.join().map_err(|_| config("Cannot send prompt"))?;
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
    sent?;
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
#[cfg(test)]
mod tests {
    #[test]
    fn typed_questions() {
        use super::*;
        let cat = crate::catalog::load();
        let a = Args::parse(
            &cat,
            &[
                "jev", "choice", "classify", "--option", "a=one", "--option", "b=two",
            ],
        )
        .unwrap();
        assert_eq!(
            question(&a, "choice").unwrap().0["criteria"],
            json!({"a":"one","b":"two"})
        );
        for n in ["-1", "1.01", "abc", "1e-1"] {
            let a = Args::parse(&cat, &["jev", "yesno", "ok?", "--threshold", n]).unwrap();
            assert!(question(&a, "yesno").is_err())
        }
    }
}

pub fn validate(id: &str, c: &Value) -> Result<String> {
    if id == "jev" {
        jev(
            c,
            None,
            json!("Hello there"),
            json!({"type":"noul","instructions":"Is this a greeting?"}),
        )?;
        return Ok(String::new());
    }
    match c["kind"].as_str() {
        Some("chatgpt") if !crate::google::text(c, "accessToken").is_empty() => {
            Ok(c["email"].as_str().unwrap_or("ChatGPT sign-in").into())
        }
        Some("apiKey") if !crate::google::text(c, "apiKey").is_empty() => Ok("API key".into()),
        _ => Err(config("No usable credential")),
    }
}
