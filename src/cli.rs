use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug)]
pub struct Error(pub &'static str, pub String);
pub type Result<T> = std::result::Result<T, Error>;
pub fn invalid(s: impl Into<String>) -> Error {
    Error("INVALID_PARAMS", s.into())
}
pub fn config(s: impl Into<String>) -> Error {
    Error("CONFIG_ERROR", s.into())
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        config(e.to_string())
    }
}

#[derive(Default)]
pub struct Args {
    pub path: Vec<String>,
    pub pos: Vec<String>,
    pub flags: HashMap<String, Vec<String>>,
}
impl Args {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.flags.get(key)?.last().map(String::as_str)
    }
    pub fn has(&self, key: &str) -> bool {
        self.flags.contains_key(key)
    }
    pub fn arg(&self, n: usize) -> Result<&str> {
        self.pos
            .get(n)
            .map(String::as_str)
            .ok_or_else(|| invalid("Missing argument"))
    }
    pub fn parse(cat: &Value, raw: &[&str]) -> Result<Self> {
        let mut args = Self::default();
        let mut rest = raw;
        let mut path = "agentio".to_string();
        let cmds = cat["docs"]["commands"].as_array().unwrap();
        while let Some((part, tail)) = rest.split_first() {
            let next = format!("{path} {part}");
            if !cmds.iter().any(|c| {
                c["command"] == next
                    || c["command"]
                        .as_str()
                        .unwrap()
                        .strip_prefix(&next)
                        .is_some_and(|s| s.starts_with(' '))
            }) {
                break;
            }
            path = next;
            args.path.push(part.to_string());
            rest = tail;
        }
        if matches!(
            path.as_str(),
            "agentio kite versions" | "agentio kite canvas versions"
        ) {
            path.push_str(" list");
            args.path.push("list".into());
        }
        let cmd = cmds
            .iter()
            .find(|c| c["command"] == path)
            .ok_or_else(|| invalid("Unknown command. Run agentio --help"))?;
        let options = cmd["options"].as_array().unwrap();
        while let Some((&word, tail)) = rest.split_first() {
            rest = tail;
            if word == "--" {
                args.pos.extend(rest.iter().map(|s| s.to_string()));
                break;
            }
            if !word.starts_with('-')
                || word == "-"
                || (path == "agentio kite canvas move" && word.parse::<f64>().is_ok())
            {
                args.pos.push(word.into());
                continue;
            }
            let (key, inline) = word
                .split_once('=')
                .map_or((word, None), |(k, v)| (k, Some(v)));
            let opt = options
                .iter()
                .find(|o| o["long"] == key || o["short"] == key)
                .ok_or_else(|| invalid(format!("Unknown option '{key}'")))?;
            let name = opt["long"].as_str().unwrap_or(key).trim_start_matches('-');
            let mut values = vec![];
            if opt["takesValue"].is_null() {
                if inline.is_some() {
                    return Err(invalid(format!("{key} takes no value")));
                }
                values.push("true".into());
            } else if let Some(v) = inline {
                values.push(v.to_string());
            } else if opt["takesValue"] == "optional"
                && rest.first().is_none_or(|v| v.starts_with('-'))
            {
                values.push("true".into());
            } else {
                let (v, tail) = rest
                    .split_first()
                    .ok_or_else(|| invalid(format!("{key} requires a value")))?;
                rest = tail;
                values.push(v.to_string());
                if opt["variadic"] == true {
                    while let Some((v, tail)) =
                        rest.split_first().filter(|(s, _)| !s.starts_with('-'))
                    {
                        values.push(v.to_string());
                        rest = tail;
                    }
                }
            }
            if let Some(choices) = opt["choices"].as_array()
                && values.iter().any(|v| !choices.iter().any(|c| c == v))
            {
                return Err(invalid(format!("Invalid choice for {key}")));
            }
            args.flags.entry(name.into()).or_default().extend(values);
        }
        for opt in options {
            if opt["required"] == true
                && let Some(long) = opt["long"].as_str()
                && !args.has(long.trim_start_matches('-'))
            {
                return Err(invalid(format!("Required option {long} missing")));
            }
        }
        let details = cat["syntax"][&path].as_array().unwrap();
        if args.pos.len() > details.len() && !details.iter().any(|d| d["variadic"] == true) {
            return Err(invalid("Too many arguments"));
        }
        for (i, d) in details.iter().enumerate() {
            if d["required"] == true && args.pos.len() <= i {
                return Err(invalid(format!(
                    "Missing required argument '{}'",
                    d["name"].as_str().unwrap()
                )));
            }
        }
        Ok(args)
    }
}

/// Retain scriptable stdin while hiding interactive credentials from the terminal.
pub fn prompt(label: &str, secret: bool) -> Result<String> {
    use std::io::IsTerminal;
    let mut value = String::new();
    if secret && std::io::stdin().is_terminal() {
        value = rpassword::prompt_password(format!("{label}: "))?;
    } else {
        eprint!("{label}: ");
        std::io::stdin().read_line(&mut value)?;
    }
    Ok(value.trim().to_owned())
}
pub fn answer(a: &Args, key: &str, label: &str, secret: bool) -> Result<String> {
    let v = if let Some(s) = a.get(key) {
        s.trim().to_owned()
    } else {
        prompt(label, secret)?
    };
    if v.is_empty() {
        return Err(invalid(format!("{label} required")));
    }
    Ok(v)
}
