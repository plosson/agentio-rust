use super::*;
use std::io::{self, IsTerminal};

fn question(label: &str, secret: bool) -> Result<String> {
    if secret && io::stdin().is_terminal() {
        return Ok(rpassword::prompt_password(label)?);
    }
    let mut line = String::new();
    eprint!("{label}");
    if io::stdin().read_line(&mut line)? == 0 {
        eprintln!()
    }
    Ok(line.trim().into())
}

fn ask(spec: &Value) -> Result<String> {
    let label = text(spec, "label");
    let kind = text(spec, "kind");
    let choices = items(spec, "choices");
    let default = spec["default"].as_str();
    let answer = match kind {
        "choice" => {
            if !io::stdin().is_terminal()
                && let Some(value) = default
            {
                value.into()
            } else {
                let initial = choices
                    .iter()
                    .position(|v| v["value"].as_str() == default)
                    .unwrap_or_default();
                let labels = choices
                    .iter()
                    .map(|v| text(v, "label").into())
                    .collect::<Vec<_>>();
                let index = select_default(label, &labels, initial)?;
                text(&choices[index], "value").to_string()
            }
        }
        "secret" => question(&format!("? {label}: "), true)?,
        _ => {
            if let Some(help) = spec["help"].as_str().filter(|s| !s.is_empty()) {
                eprintln!("{help}")
            }
            let hint = default
                .filter(|s| !s.is_empty())
                .map(|s| format!(" [{s}]"))
                .unwrap_or_default();
            question(&format!("? {label}{hint}: "), false)?
        }
    };
    let value = if answer.trim().is_empty() {
        default.unwrap_or_default().trim()
    } else {
        answer.trim()
    };
    if value.is_empty() {
        if spec["required"] == false {
            return Ok(String::new());
        }
        return Err(invalid(format!("{label} is required")));
    }
    match kind {
        "url" => return server_answer(label, value),
        "email" => {
            let valid = value
                .split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
                && !value.contains(char::is_whitespace);
            if !valid {
                return Err(invalid(format!("{label} must be an email address")));
            }
        }
        "choice" if !choices.iter().any(|c| c["value"] == value) => {
            let allowed = choices
                .iter()
                .map(|c| text(c, "value"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(format!("{label} must be one of: {allowed}")));
        }
        _ => (),
    }
    Ok(value.into())
}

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
        let value = question(&format!("{label} (y/n): "), false)?;
        return Ok(matches!(value.to_ascii_lowercase().as_str(), "y" | "yes").into());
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
    Some(match answer(msg, action) {
        Ok(value) => json!({"answer":value}),
        Err(Error(code, detail)) => {
            let (message, suggestion) = detail
                .split_once("\nSuggestion: ")
                .map_or((detail.as_str(), None), |(m, s)| (m, Some(s)));
            json!({"code":code,"error":message,"suggestion":suggestion})
        }
    })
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
