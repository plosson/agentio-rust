use crate::{cli::*, plugins::Backend, profiles, vault::name};
use serde_json::json;
use std::{collections::BTreeMap, fs, io::Read, process::Command};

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
        let line = s.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fail = || invalid(format!("Cannot read line {}: expected KEY=value", i + 1));
        let assignment = line.strip_prefix("export ").unwrap_or(line);
        let (key, raw) = assignment.split_once('=').ok_or_else(fail)?;
        let key = key.trim();
        if !valid(key) {
            return Err(fail());
        }
        let mut chars = raw.trim_start().chars();
        let value = if let Some(q @ ('\'' | '"')) = chars.next() {
            let mut v = String::new();
            loop {
                let c = chars.next().ok_or_else(fail)?;
                if c == q {
                    let tail = chars.as_str();
                    if !tail.is_empty()
                        && !(tail.starts_with(char::is_whitespace)
                            && tail.trim_start().starts_with('#'))
                    {
                        return Err(fail());
                    }
                    break;
                }
                if q == '"' && c == '\\' {
                    match chars.next().ok_or_else(fail)? {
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

pub fn run(mut store: Backend, a: &Args, action: &str) -> Result<()> {
    let data = store.data_mut();
    let entry = profiles::resolve(data, "secrets", a)?;
    let id = name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    let creds = &mut data["credentials"]["secrets"][&id];
    let mut values: BTreeMap<String, String> = creds["values"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    let missing = |key: &str| {
        Error(
            "NOT_FOUND",
            format!("No secret \"{key}\" in secrets profile \"{id}\""),
        )
    };
    let message = match action {
        "get" => {
            let key = a.arg(0)?;
            print!("{}", values.get(key).ok_or_else(|| missing(key))?);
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
            let cmd = a.arg(0)?;
            drop(store);
            let status = Command::new(cmd).args(&a.pos[1..]).envs(values).status()?;
            std::process::exit(status.code().unwrap_or(1));
        }
        "set" => {
            let key = a.arg(0)?;
            if !valid(key) {
                return Err(invalid("Invalid secret name"));
            }
            let value = if let Some(v) = a.pos.get(1) {
                v.clone()
            } else {
                let mut s = String::new();
                std::io::stdin().read_to_string(&mut s)?;
                if s.ends_with('\n') {
                    s.pop();
                    if s.ends_with('\r') {
                        s.pop();
                    }
                }
                if s.is_empty() {
                    return Err(invalid(format!("No value given for {key}")));
                }
                s
            };
            let replaced = values.insert(key.into(), value).is_some();
            format!(
                "{} {key} in profile \"{id}\"",
                if replaced { "Replaced" } else { "Added" }
            )
        }
        "unset" => {
            let k = a.arg(0)?;
            values.remove(k).ok_or_else(|| missing(k))?;
            format!("Removed {k} from profile \"{id}\"")
        }
        "import" => {
            let entries = dotenv(&fs::read_to_string(a.arg(0)?)?)?;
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
    creds["values"] = json!(values);
    match &store {
        Backend::Local(s) => s.save()?,
        Backend::Remote(h, d) => h.save(&id, &d["credentials"]["secrets"][&id], true, false)?,
    };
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
