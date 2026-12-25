use super::*;
use crate::cli::setup::Questions;
use std::os::unix::process::ExitStatusExt;

// The JS bridge uses its stdin for the host protocol. A terminal child
// must inherit the CLI's actual streams, including when input is piped.
fn terminal(command: &Value) -> Result<Value> {
    let argv = command["argv"]
        .as_array()
        .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(|| invalid("Invalid terminal command"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| invalid("Missing terminal command"))?;
    let mut child = Command::new(program);
    child.args(args).current_dir(text(command, "cwd"));
    // Only the plugin's changes cross the channel. The worker starts with
    // the same environment as this process minus the vault credentials.
    for (name, value) in command["changes"].as_object().into_iter().flatten() {
        if let Some(value) = value.as_str() {
            child.env(name, value);
        } else {
            child.env_remove(name);
        }
    }
    child
        .env_remove("AGENTIO_TOKEN")
        .env_remove("AGENTIO_PASSPHRASE")
        .env_remove("AGENTIO_VAULT_KEY");
    match child.status() {
        Ok(status) => Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default())
            .into()),
        // Let the SDK bridge expose a native spawn error to the hook. A
        // helper that cannot start is distinct from a nonzero exit.
        Err(err) => match err.raw_os_error() {
            Some(errno) => Ok(json!({"errno": -errno})),
            None => Err(err.into()),
        },
    }
}

fn answer(questions: &mut Questions, msg: &Value, action: &str) -> Result<Value> {
    if !matches!(action, "setup" | "reauth") {
        return Err(invalid("Unexpected plugin setup request"));
    }
    if let Some(spec) = msg.get("ask") {
        return questions.ask(spec).map(Value::from);
    }
    if let Some(label) = msg["prompt"].as_str() {
        if msg["secret"] == true {
            return questions.password(label).map(Value::from);
        }
        let space = if label.ends_with(' ') { "" } else { " " };
        return questions
            .visible(&format!("{label}{space}"))
            .map(Value::from);
    }
    if let Some(label) = msg["confirm"].as_str() {
        return questions.confirm(label).map(Value::from);
    }
    terminal(&msg["terminal"])
}

pub(super) fn respond(
    questions: &mut Questions,
    msg: &Value,
    action: &str,
) -> Option<Result<Value>> {
    if !["ask", "prompt", "confirm", "terminal"]
        .iter()
        .any(|key| msg.get(key).is_some())
    {
        return None;
    }
    // Return validation errors to the plugin so it can catch and retry a question.
    Some(match answer(questions, msg, action) {
        // EOF ends the invocation. Do not let a plugin mistake it for a
        // validation failure and retry forever or save fallback credentials.
        Err(e @ Error("PROMPT_CLOSED", _)) => Err(e),
        result => Ok(reply(result)),
    })
}

pub(super) fn reply(answer: Result<Value>) -> Value {
    match answer {
        Ok(value) => json!({"answer":value}),
        Err(Error(code, detail)) => {
            let (message, suggestion) = detail
                .split_once("\nSuggestion: ")
                .map_or((detail.as_str(), None), |(m, s)| (m, Some(s)));
            json!({"code":code,"error":message,"suggestion":suggestion})
        }
    }
}

pub fn setup(cat: &Value, id: &str, a: &Args) -> Result<profiles::SetupResult> {
    let (file, spec) = plugin(cat, id);
    if !spec["profile"].is_object() {
        return Err(invalid("This plugin does not use profiles"));
    }
    let mut opts = options(a, cat);
    opts["noBrowser"] = json!(a.has("no-browser"));
    let mut result = invoke(file, json!({"action":"setup","options":opts}))?;
    if !result["credentials"].is_object() {
        return Err(config("Invalid setup credentials"));
    }
    let credentials = result["credentials"].take();
    Ok(profiles::SetupResult::new(
        text(&result, "suggestedProfileName"),
        credentials,
        result["info"].as_str(),
    ))
}
