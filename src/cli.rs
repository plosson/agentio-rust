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
            "agentio kite versions" | "agentio kite canvas versions" | "agentio gtasks lists"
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
                .ok_or_else(|| unknown_option(word, options))?;
            let name = opt["long"].as_str().unwrap_or(key).trim_start_matches('-');
            let mut values = vec![];
            if opt["takesValue"].is_null() {
                if inline.is_some() {
                    return Err(unknown_option(word, options));
                }
                values.push("true".into());
            } else if let Some(v) = inline {
                values.push(v.to_string());
            } else if opt["takesValue"] == "optional"
                && rest.first().is_none_or(|v| v.starts_with('-'))
            {
                values.push("true".into());
            } else {
                let (v, tail) = rest.split_first().ok_or_else(|| {
                    syntax(format!(
                        "option '{}' argument missing",
                        opt["flags"].as_str().unwrap_or(key)
                    ))
                })?;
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
                && let Some(value) = values.iter().find(|v| !choices.iter().any(|c| c == *v))
            {
                return Err(syntax(format!(
                    "option '{}' argument '{value}' is invalid. Allowed choices are {}.",
                    opt["flags"].as_str().unwrap_or(key),
                    choices
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            if path == "agentio gtasks list" {
                match name {
                    "show-completed" => {
                        args.flags.remove("no-show-completed");
                    }
                    "no-show-completed" => {
                        args.flags.remove("show-completed");
                    }
                    _ => (),
                }
            }
            if args.path.last().is_some_and(|op| op == "update") {
                match name {
                    "read-only" => {
                        args.flags.remove("no-read-only");
                    }
                    "collaborative" => {
                        args.flags.remove("no-collaborative");
                    }
                    "no-collaborative" => {
                        args.flags.remove("collaborative");
                    }
                    "can-manage-profiles" => {
                        args.flags.remove("no-can-manage-profiles");
                    }
                    "no-can-manage-profiles" => {
                        args.flags.remove("can-manage-profiles");
                    }
                    "no-read-only" => {
                        args.flags.remove("read-only");
                    }
                    _ => (),
                }
            }
            args.flags.entry(name.into()).or_default().extend(values);
        }
        for opt in options {
            if opt["required"] == true
                && let Some(long) = opt["long"].as_str()
                && !args.has(long.trim_start_matches('-'))
            {
                return Err(syntax(format!(
                    "required option '{}' not specified",
                    opt["flags"].as_str().unwrap_or(long)
                )));
            }
        }
        let details = cat["syntax"][&path].as_array().unwrap();
        if args.pos.len() > details.len() && !details.iter().any(|d| d["variadic"] == true) {
            return Err(syntax(format!(
                "too many arguments for '{}'. Expected {} argument{} but got {}.",
                args.path.last().unwrap(),
                details.len(),
                if details.len() == 1 { "" } else { "s" },
                args.pos.len()
            )));
        }
        for (i, d) in details.iter().enumerate() {
            if d["required"] == true && args.pos.len() <= i {
                return Err(syntax(format!(
                    "missing required argument '{}'",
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

fn syntax(message: String) -> Error {
    Error("CLI_SYNTAX", message)
}

// Commander suggests the closest long options within three edits, including transpositions.
fn unknown_option(word: &str, options: &[Value]) -> Error {
    let mut message = format!("unknown option '{word}'");
    let Some(source) = word.strip_prefix("--") else {
        return syntax(message);
    };
    let mut best = 3;
    let mut hits = std::collections::BTreeSet::new();
    for name in options
        .iter()
        .filter_map(|o| o["long"].as_str())
        .chain(["--help"])
    {
        let Some(target) = name.strip_prefix("--") else {
            continue;
        };
        if target.len() <= 1 || target.len().abs_diff(source.len()) > best || target.len() > 128 {
            continue;
        }
        let mut prev = (0..=target.len()).collect::<Vec<_>>();
        let mut older = prev.clone();
        let mut row = prev.clone();
        for (i, a) in source.bytes().enumerate() {
            row[0] = i + 1;
            for (j, b) in target.bytes().enumerate() {
                row[j + 1] = (prev[j + 1] + 1)
                    .min(row[j] + 1)
                    .min(prev[j] + usize::from(a != b));
                if i > 0 && j > 0 && a == target.as_bytes()[j - 1] && b == source.as_bytes()[i - 1]
                {
                    row[j + 1] = row[j + 1].min(older[j - 1] + 1)
                }
            }
            std::mem::swap(&mut older, &mut prev);
            std::mem::swap(&mut prev, &mut row);
        }
        let distance = prev[target.len()];
        if distance > best || distance * 5 >= 3 * target.len().max(source.len()) {
            continue;
        }
        if distance < best {
            hits.clear();
            best = distance;
        }
        hits.insert(name);
    }
    if !hits.is_empty() {
        let prefix = if hits.len() > 1 { "one of " } else { "" };
        message.push_str(&format!(
            "\n(Did you mean {prefix}{}?)",
            hits.into_iter().collect::<Vec<_>>().join(", ")
        ))
    }
    syntax(message)
}

mod choice;
pub use choice::select;
