//! Shared setup questions for native services and the SDK bridge.
use super::*;
use crate::google::{items, text};
use std::io::{self, IsTerminal};

pub(crate) fn question(label: &str, secret: bool) -> Result<String> {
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

pub(crate) fn ask(spec: &Value) -> Result<String> {
    answer_or_ask(spec, None)
}

/// A supplied flag is checked exactly like a typed answer, without prompting
/// or silently substituting a default for an explicitly empty flag.
pub(crate) fn answer_or_ask(spec: &Value, given: Option<&str>) -> Result<String> {
    if let Some(value) = given {
        return check_answer(spec, value);
    }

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
    check_answer(spec, value)
}

fn check_answer(spec: &Value, value: &str) -> Result<String> {
    let value = value.trim();
    let label = text(spec, "label");
    let kind = text(spec, "kind");
    let choices = items(spec, "choices");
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
