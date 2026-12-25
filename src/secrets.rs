use crate::{cli::*, plugins::Backend, profiles, vault::name};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{IsTerminal, Read},
    os::unix::process::ExitStatusExt,
    process::Command,
};

pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    profiles::add(
        store,
        a,
        "secrets",
        "default",
        json!({"values":{}}),
        Some("Add secrets with: agentio secrets set <KEY>"),
    )?;
    Ok(())
}
pub fn count(c: &Value) -> String {
    let n = c["values"].as_object().map_or(0, |values| {
        values.values().filter(|v| v.is_string()).count()
    });
    format!("{n} secret{}", if n == 1 { "" } else { "s" })
}
pub fn validate(_: &str, c: &Value) -> Result<String> {
    Ok(count(c))
}

fn valid(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit())
}
fn dotenv(text: &str) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for (i, s) in text.lines().enumerate() {
        let line = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fail = |reason: &str| {
            invalid(format!(
                "Cannot read line {}: {reason}\nSuggestion: Each line must be KEY=value",
                i + 1
            ))
        };
        let assignment = line
            .strip_prefix("export")
            .filter(|s| s.starts_with(char::is_whitespace))
            .unwrap_or(line);
        let (key, raw) = assignment.split_once('=').ok_or_else(|| fail("no \"=\""))?;
        let key = key.trim();
        if !valid(key) {
            return Err(fail("invalid name"));
        }
        let mut chars = raw.trim_start().chars();
        let value = if let Some(q @ ('\'' | '"')) = chars.next() {
            let mut v = String::new();
            loop {
                let c = chars.next().ok_or_else(|| fail("no closing quote"))?;
                if c == q {
                    let tail = chars.as_str();
                    if !tail.is_empty()
                        && !(tail.starts_with(char::is_whitespace)
                            && tail.trim_start().starts_with('#'))
                    {
                        return Err(fail("text after the closing quote"));
                    }
                    break;
                }
                if q == '"' && c == '\\' {
                    match chars.next().ok_or_else(|| fail("no closing quote"))? {
                        'n' => v.push('\n'),
                        c @ ('"' | '\\') => v.push(c),
                        c => {
                            v.push('\\');
                            v.push(c);
                        }
                    }
                } else {
                    v.push(c);
                }
            }
            v
        } else {
            let end = raw
                .match_indices('#')
                .find(|(i, _)| raw[..*i].ends_with(char::is_whitespace))
                .map_or(raw.len(), |(i, _)| i);
            raw[..end].trim().to_owned()
        };
        values.insert(key.into(), value);
    }
    Ok(values)
}

fn read_value(key: &str) -> Result<String> {
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("? Value for {key}: "))?
    } else {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    };
    if value.is_empty() {
        return Err(invalid(format!(
            "No value given for {key}\nSuggestion: Pass it after the name, pipe it on stdin, or type it when asked"
        )));
    }
    Ok(value)
}
fn run_attached(args: &[String], values: BTreeMap<String, String>) -> Result<()> {
    let cmd = &args[0];
    let status = Command::new(cmd)
        .args(&args[1..])
        .envs(values)
        .status()
        .map_err(|e| {
            let reason = match e.kind() {
                std::io::ErrorKind::NotFound if !cmd.contains('/') => {
                    format!("Executable not found in $PATH: \"{cmd}\"")
                }
                std::io::ErrorKind::NotFound => {
                    format!("ENOENT: no such file or directory, posix_spawn '{cmd}'")
                }
                std::io::ErrorKind::PermissionDenied => {
                    format!("EACCES: permission denied, posix_spawn '{cmd}'")
                }
                _ => e.to_string(),
            };
            Error(
                "NOT_FOUND",
                format!("Cannot run {cmd}: {reason}\nSuggestion: Check the command name and PATH"),
            )
        })?;
    std::process::exit(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()),
    )
}
pub fn run(mut store: Backend, a: &Args) -> Result<()> {
    let action = a.path[1].as_str();
    if action == "set" && !valid(a.arg(0)?) {
        return Err(invalid(format!(
            "Invalid secret name \"{}\"\nSuggestion: Use letters, digits and _, not starting with a digit, so the name can be an environment variable",
            a.arg(0)?
        )));
    }
    if action == "exec" && a.pos.is_empty() {
        return Err(invalid(
            "No command to run\nSuggestion: Usage: agentio secrets exec --profile <name> -- <command> [args...]",
        ));
    }
    let entry = profiles::resolve(store.data(), "secrets", a)?;
    let id = name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    let writing = match action {
        "set" => Some("set a secret"),
        "import" => Some("import secrets"),
        "unset" => Some("remove a secret"),
        _ => None,
    };
    let check = |ro: bool, remote: bool| -> Result<()> {
        if ro && let Some(op) = writing {
            return Err(crate::plugins::read_only_error("secrets", &id, op, remote));
        }
        Ok(())
    };
    check(
        entry["readOnly"] == true,
        matches!(store, Backend::Remote(..)),
    )?;
    // Refuse a write before prompting or requesting credentials from the hub.
    let mut input = None;
    if action == "set" && a.pos.len() < 2 {
        let key = a.arg(0)?;
        if let Backend::Local(local) = store {
            let (current, value) = local.with_input(a, || read_value(key))?;
            let entry = crate::google::items(&current.data["config"]["profiles"], "secrets")
                .iter()
                .find(|e| name(e) == Some(id.as_str()))
                .ok_or_else(|| profiles::missing("secrets", &id))?;
            check(entry["readOnly"] == true, false)?;
            store = Backend::Local(current);
            input = Some(value);
        } else {
            input = Some(read_value(key)?)
        }
    }
    let entries = if action == "import" {
        let file = a.arg(0)?;
        if !std::path::Path::new(file).is_file() {
            return Err(Error(
                "NOT_FOUND",
                format!("No file at {file}\nSuggestion: Give the path to a dotenv file"),
            ));
        }
        Some(dotenv(&String::from_utf8_lossy(&fs::read(file)?))?)
    } else {
        None
    };
    let creds = match &store {
        Backend::Local(s) => {
            crate::usage::local(s, "secrets", &id, a);
            s.data["credentials"]["secrets"][&id].clone()
        }
        Backend::Remote(h, _) => {
            let mut answer = match h.credentials("secrets", &id, a) {
                Err(Error("NOT_FOUND", s)) if s.starts_with("No credentials stored") => Value::Null,
                result => result?,
            };
            check(answer["readOnly"] == true, true)?;
            answer["credentials"].take()
        }
    };
    if creds.is_null() {
        return Err(Error(
            "AUTH_FAILED",
            format!(
                "No credentials found for secrets profile \"{id}\"\nSuggestion: Run: agentio secrets profile add --profile {id}"
            ),
        ));
    }
    let mut values: BTreeMap<String, String> = creds["values"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    let missing = |key: &str, values: &BTreeMap<String, String>| {
        let hint = if values.is_empty() {
            "This profile holds no secrets yet".to_owned()
        } else {
            format!(
                "Secrets in this profile: {}",
                values.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        };
        Error(
            "NOT_FOUND",
            format!("No secret \"{key}\" in secrets profile \"{id}\"\nSuggestion: {hint}"),
        )
    };
    let message = match action {
        "get" => {
            let key = a.arg(0)?;
            print!("{}", values.get(key).ok_or_else(|| missing(key, &values))?);
            return Ok(());
        }
        "list" => {
            if a.has("json") {
                let out = if a.has("reveal") {
                    json!({"values":values})
                } else {
                    json!({"keys":values.keys().collect::<Vec<_>>()})
                };
                println!("{out:#}");
            } else if values.is_empty() {
                eprintln!("No secrets in this profile");
            } else {
                for (k, v) in values {
                    if a.has("reveal") {
                        println!("{k}={v}");
                    } else {
                        println!("{k}");
                    }
                }
            }
            return Ok(());
        }
        "exec" => {
            drop(store);
            return run_attached(&a.pos, values);
        }
        "set" => {
            let key = a.arg(0)?;
            let value = a
                .pos
                .get(1)
                .cloned()
                .or(input)
                .ok_or_else(|| invalid("Missing value"))?;
            let replaced = values.insert(key.into(), value).is_some();
            format!(
                "{} {key} in profile \"{id}\"",
                if replaced { "Replaced" } else { "Added" }
            )
        }
        "unset" => {
            let k = a.arg(0)?;
            values.remove(k).ok_or_else(|| missing(k, &values))?;
            format!("Removed {k} from profile \"{id}\"")
        }
        "import" => {
            let entries = entries.expect("validated import");
            let n = entries.len();
            let old = values.len();
            values.extend(entries);
            let added = values.len() - old;
            format!(
                "Imported into profile \"{id}\": {added} added, {} replaced",
                n - added
            )
        }
        _ => return Err(invalid("Unknown secrets command")),
    };
    let next = json!({"values":values});
    match store {
        Backend::Local(mut s) => {
            s.data["credentials"]["secrets"][&id] = next;
            s.save()?
        }
        Backend::Remote(h, _) => h.save_credentials("secrets", &id, &next)?,
    }
    eprintln!("{message}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dotenv_values() {
        let v = dotenv("export X='a b'\nY=\"a\\nb\" # c\nZ=1#2 # comment\nX=last")
            .ok()
            .unwrap();
        assert_eq!(v["X"], "last");
        assert_eq!(v["Y"], "a\nb");
        assert_eq!(v["Z"], "1#2");
        assert!(dotenv("GOOD=yes\nBAD-NAME=foo").is_err());
        assert!(dotenv("KEY='unclosed").is_err());
    }
}
