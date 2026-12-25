use super::*;
use crate::cli::setup::{ask, question};

// The JS bridge uses its stdin and stdout for JSON messages. A terminal child
// must inherit the CLI's actual streams, including when input is piped.
fn terminal(command: &Value) -> Result<Value> {
    let argv = command
        .as_array()
        .and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(|| invalid("Invalid terminal command"))?;
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| invalid("Missing terminal command"))?;
    let status = Command::new(program)
        .args(args)
        .env_remove("AGENTIO_TOKEN")
        .env_remove("AGENTIO_PASSPHRASE")
        .env_remove("AGENTIO_VAULT_KEY")
        .status()?;
    Ok(status.code().unwrap_or(1).into())
}

fn answer(msg: &Value, action: &str) -> Result<Value> {
    if !matches!(action, "setup" | "reauth") {
        return Err(invalid("Unexpected plugin setup request"));
    }
    if let Some(spec) = msg.get("ask") {
        return ask(spec).map(Value::from);
    }
    if let Some(label) = msg["prompt"].as_str() {
        let space = if label.ends_with(' ') { "" } else { " " };
        return question(&format!("{label}{space}"), msg["secret"] == true).map(Value::from);
    }
    if let Some(label) = msg["confirm"].as_str() {
        return crate::cli::confirm(label).map(Value::from);
    }
    terminal(&msg["terminal"])
}

pub(super) fn respond(msg: &Value, action: &str) -> Option<Value> {
    if !["ask", "prompt", "confirm", "terminal"]
        .iter()
        .any(|key| msg.get(key).is_some())
    {
        return None;
    }
    // Return validation errors to the plugin so it can catch and retry a question.
    Some(reply(answer(msg, action)))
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

fn collect(cat: &Value, id: &str, a: &Args) -> Result<Value> {
    let (file, spec) = plugin(cat, id);
    if !spec["profile"].is_object() {
        return Err(invalid("This plugin does not use profiles"));
    }
    let mut opts = options(a, cat);
    opts["noBrowser"] = json!(a.has("no-browser"));
    let result = invoke(file, json!({"action":"setup","options":opts}))?;
    if !result["credentials"].is_object() {
        return Err(config("Invalid setup credentials"));
    }
    Ok(result)
}
fn save(st: &mut dyn profiles::Target, id: &str, a: &Args, mut result: Value) -> Result<()> {
    let credentials = result["credentials"].take();
    profiles::add(
        st,
        a,
        id,
        text(&result, "suggestedProfileName"),
        credentials,
        result["info"].as_str(),
    )?;
    Ok(())
}
pub fn setup(cat: &Value, id: &str, st: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    save(st, id, a, collect(cat, id, a)?)
}
pub fn setup_local(cat: &Value, id: &str, st: Store, a: &Args) -> Result<()> {
    let (mut current, result) = st.with_input(a, || collect(cat, id, a))?;
    save(&mut current, id, a, result)
}
