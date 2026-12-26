use crate::{cli::*, plugins::Backend, profiles, vault::name};
use serde_json::{Value, json};
use std::{fs, io::IsTerminal, process::Command};

pub fn setup(_: &Args) -> Result<profiles::SetupResult> {
    Ok(profiles::SetupResult::new(
        "default",
        json!({"values":{}}),
        Some("Add secrets with: agentio secrets set <KEY>"),
    ))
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
// Keep the stored insertion order for updates and hub writes. Only the
// listing and missing-key hints use JavaScript's UTF-16 string ordering.
type Values = serde_json::Map<String, Value>;

fn sorted_keys(values: &Values) -> Vec<&str> {
    let mut keys: Vec<_> = values.keys().map(String::as_str).collect();
    keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys
}

fn dotenv(text: &str) -> Result<Values> {
    let mut values = Values::new();
    for (i, s) in text.lines().enumerate() {
        let line = s.trim_matches(js_space);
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
            .filter(|s| s.starts_with(js_space))
            .unwrap_or(line);
        let (key, raw) = assignment.split_once('=').ok_or_else(|| fail("no \"=\""))?;
        let key = key.trim_matches(js_space);
        if !valid(key) {
            return Err(fail("invalid name"));
        }
        let mut chars = raw.trim_start_matches(js_space).chars();
        let value = if let Some(q @ ('\'' | '"')) = chars.next() {
            let mut v = String::new();
            loop {
                let c = chars.next().ok_or_else(|| fail("no closing quote"))?;
                if c == q {
                    let tail = chars.as_str();
                    // Bun's trailing comment pattern uses a non-dotall
                    // wildcard. A line terminator inside the comment fails
                    // the entire import, even without an LF delimiter.
                    let comment = tail.trim_start_matches(js_space);
                    if !tail.is_empty()
                        && !(tail.starts_with(js_space)
                            && comment.starts_with('#')
                            && !comment.contains(['\r', '\n', '\u{2028}', '\u{2029}']))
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
                .find(|(i, _)| raw[..*i].ends_with(js_space))
                .map_or(raw.len(), |(i, _)| i);
            raw[..end].trim_matches(js_space).to_owned()
        };
        values.insert(key.into(), value.into());
    }
    Ok(values)
}

fn read_value(key: &str) -> Result<String> {
    let value = if std::io::stdin().is_terminal() {
        prompt_hidden(&format!("? Value for {key}: "))?
    } else {
        let mut value = read_stdin_raw()?.unwrap_or_default();
        if value.ends_with('\n') {
            value.pop();
            if value.ends_with('\r') {
                value.pop();
            }
        }
        value
    };
    if value.is_empty() {
        return Err(invalid(format!(
            "No value given for {key}\nSuggestion: Pass it after the name, pipe it on stdin, or type it when asked"
        )));
    }
    Ok(value)
}
// Bun resolves a bare name before spawning. In particular a missing
// interpreter must not cause another program of the same name to run.
fn executable(cmd: &str, values: &Values) -> Option<std::path::PathBuf> {
    use rustix::fs::{Access, access};
    if cmd.contains('/') {
        return Some(cmd.into());
    }
    let path = values
        .get("PATH")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(cmd))
        .find(|file| file.is_file() && access(file, Access::EXEC_OK).is_ok())
}

fn run_attached(args: &[String], values: Values) -> Result<()> {
    use std::io::ErrorKind;
    use std::os::unix::process::CommandExt;
    let cmd = &args[0];
    let failure = |reason: String| {
        Error(
            "NOT_FOUND",
            format!("Cannot run {cmd}: {reason}\nSuggestion: Check the command name and PATH"),
        )
    };
    let file = executable(cmd, &values)
        .ok_or_else(|| failure(format!("Executable not found in $PATH: \"{cmd}\"")))?;
    let status = Command::new(file)
        .arg0(cmd)
        .args(&args[1..])
        .envs(values.iter().filter_map(|(k, v)| Some((k, v.as_str()?))))
        .status()
        .map_err(|e| {
            let reason = match e.kind() {
                ErrorKind::NotFound => "ENOENT: no such file or directory",
                ErrorKind::NotADirectory => "ENOTDIR: not a directory",
                ErrorKind::PermissionDenied => "EACCES: permission denied",
                _ if e.raw_os_error() == Some(rustix::io::Errno::NOEXEC.raw_os_error()) => {
                    "ENOEXEC: unknown error"
                }
                _ => return failure(e.to_string()),
            };
            failure(format!("{reason}, posix_spawn '{cmd}'"))
        })?;
    std::process::exit(child_exit_code(status))
}

pub(crate) fn prepare(a: &mut Args) -> Result<()> {
    let Some(action) = a.path.get(1).map(String::as_str) else {
        return Ok(());
    };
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
    Ok(())
}

pub fn run(mut store: Backend, a: &Args) -> Result<()> {
    let action = a.path[1].as_str();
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
            let mut answer = h.strict_credentials("secrets", &id, a)?;
            check(answer["readOnly"] == true, true)?;
            answer["credentials"].take()
        }
    };
    if !crate::vault::credential_present(&creds) {
        return Err(crate::plugins::no_credentials("secrets", &id));
    }
    let mut values = match creds {
        Value::Object(mut grant) => match grant.remove("values") {
            Some(Value::Object(map)) => map,
            _ => Values::new(),
        },
        _ => Values::new(),
    };
    values.retain(|_, v| v.is_string());
    let missing = |key: &str, values: &Values| {
        let hint = if values.is_empty() {
            "This profile holds no secrets yet".to_owned()
        } else {
            format!(
                "Secrets in this profile: {}",
                sorted_keys(values).join(", ")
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
            print!(
                "{}",
                values
                    .get(key)
                    .and_then(Value::as_str)
                    .ok_or_else(|| missing(key, &values))?
            );
            return Ok(());
        }
        "list" => {
            let mut keys = sorted_keys(&values);
            if a.has("json") {
                let out = if a.has("reveal") {
                    // Object.fromEntries enumerates array-index keys first.
                    // Such names may occur in imported legacy profiles.
                    keys.sort_by_key(|k| {
                        k.parse::<u32>()
                            .ok()
                            .filter(|n| n.to_string() == *k)
                            .unwrap_or(u32::MAX)
                    });
                    let sorted: Values = keys
                        .into_iter()
                        .map(|k| (k.to_owned(), values[k].clone()))
                        .collect();
                    json!({"values":sorted})
                } else {
                    json!({"keys":keys})
                };
                println!("{out:#}");
            } else if values.is_empty() {
                eprintln!("No secrets in this profile");
            } else {
                for k in keys {
                    if a.has("reveal") {
                        println!("{k}={}", values[k].as_str().unwrap_or_default());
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
            let replaced = values.insert(key.into(), value.into()).is_some();
            format!(
                "{} {key} in profile \"{id}\"",
                if replaced { "Replaced" } else { "Added" }
            )
        }
        "unset" => {
            let k = a.arg(0)?;
            values.shift_remove(k).ok_or_else(|| missing(k, &values))?;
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
            profiles::put(&mut s.data, "secrets", &id, next, None, None)?;
            s.save()?
        }
        Backend::Remote(h, _) => h.save_profile("secrets", &id, &next, false)?,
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
