use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
pub(crate) mod dates;
pub(crate) mod inspect;
pub(crate) mod paths;
pub mod routing;
pub(crate) mod setup;

/// Bun reports a signal as 128 plus its number, as a shell does.
pub(crate) fn child_exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default())
}

// An explicit "-" file argument can read from a terminal too. Leave
// decoding to the command since fetch streams and files treat BOMs differently.
pub(crate) fn stdin_bytes() -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::io::stdin().lock().read_to_end(&mut bytes)?;
    Ok(bytes)
}

// Match readStdinRaw and readStdin. An empty pipe is different from a
// whitespace-only replacement, even when both yield no non-space characters.
pub(crate) fn read_stdin_raw() -> Result<Option<String>> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }
    let bytes = stdin_bytes()?;
    Ok((!bytes.is_empty()).then(|| String::from_utf8_lossy(&bytes).into_owned()))
}

pub(crate) fn read_stdin() -> Result<Option<String>> {
    Ok(read_stdin_raw()?.map(|s| s.trim_matches(js_space).to_owned()))
}

// JavaScript treats a BOM as whitespace and U+0085 as ordinary text.
pub(crate) fn js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

// Commander exposes a flag through its camel-cased attribute name.
pub(crate) fn option_key(k: &str) -> String {
    let mut segments = k.split('-');
    let mut out = segments.next().unwrap_or("").to_owned();
    for s in segments {
        if let Some(c) = s.chars().next() {
            out.push(c.to_ascii_uppercase());
            out.push_str(&s[c.len_utf8()..])
        }
    }
    out
}

pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

// JSON objects can shadow Object.prototype.toString with a non-callable
// value. Arrays stringify each element, but ordinary objects stay opaque.
pub(crate) fn can_interpolate(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().all(can_interpolate),
        Value::Object(fields) => !fields.contains_key("toString"),
        _ => true,
    }
}

pub(crate) fn check_interpolation(value: &Value) -> Result<()> {
    if can_interpolate(value) {
        Ok(())
    } else {
        Err(Error("UNKNOWN_ERROR", "No default value".into()))
    }
}

pub(crate) fn js_join(values: &[Value], separator: &str) -> String {
    values
        .iter()
        .map(|v| {
            if v.is_null() {
                String::new()
            } else {
                js_label(v)
            }
        })
        .collect::<Vec<_>>()
        .join(separator)
}
pub(crate) fn js_label(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(values) => js_join(values, ","),
        Value::Number(number) => decimal_string(number.as_f64().unwrap()),
        _ => v.to_string(),
    }
}
pub(crate) fn js_field(data: &Value, key: &str) -> String {
    js_field_ref(data, key).into_owned()
}

// Use at the point a provider field is printed. A failed conversion must
// preserve earlier output and must not reject fields the caller never uses.
pub(crate) fn interpolate_field<'a>(data: &'a Value, key: &str) -> Result<Cow<'a, str>> {
    check_interpolation(&data[key])?;
    Ok(js_field_ref(data, key))
}

// Interpolate an imported JSON field like a JS template literal. Keep the
// usual string borrowed for clients that reuse it across requests.
pub(crate) fn js_field_ref<'a>(data: &'a Value, key: &str) -> Cow<'a, str> {
    match data.get(key) {
        Some(Value::String(value)) => Cow::Borrowed(value),
        Some(value) => Cow::Owned(js_label(value)),
        None => Cow::Borrowed("undefined"),
    }
}

pub(crate) fn js_not_iterable(value: &Value) -> Error {
    let kind = match value {
        Value::Number(_) => "number".into(),
        Value::Object(_) => "{}".into(),
        _ => value.to_string(),
    };
    Error("UNKNOWN_ERROR", format!("{kind} is not iterable"))
}

pub(crate) fn js_missing_object(value: Option<&Value>, expression: &str) -> Error {
    let kind = if value.is_some() { "null" } else { "undefined" };
    Error(
        "UNKNOWN_ERROR",
        format!("{kind} is not an object (evaluating '{expression}')"),
    )
}

// Bun uses localeCompare for human-facing names. Keep protocol keys and
// identifiers on their existing bytewise ordering.
pub(crate) use agentio_collation::compare as compare_names;

#[derive(Debug)]
pub struct Error(pub &'static str, pub String);
impl Error {
    // Bun's required() throws a labelled CliError. Ordinary exceptions use
    // the same public error code but omit the label in text output.
    pub const PRE_ACTION_IO: &'static str = "PRE_ACTION_IO";
    pub const LABELLED_UNKNOWN: &'static str = "LABELLED_UNKNOWN";
    pub fn required(field: &str) -> Self {
        Self(Self::LABELLED_UNKNOWN, format!("Missing required {field}"))
    }
    pub fn split_suggestion(detail: &str) -> Option<(&str, &str)> {
        // Spotify's generic API error ends in verbatim provider text. A
        // "Suggestion:" line there is part of the message, even in reports.
        if detail.starts_with(crate::spotify::API_ERROR_PREFIX) {
            return None;
        }
        detail.split_once("\nSuggestion: ")
    }

    pub fn event(code: &str, detail: &str) -> Value {
        let (message, suggestion) = Self::split_suggestion(detail)
            .map_or((detail, None), |(m, s)| (m, Some(s)));
        let mut out = serde_json::json!({"v":1,"event":"error","code":code,"message":message});
        if let Some(s) = suggestion {
            out["suggestion"] = s.into();
        }
        out
    }

    pub fn public_code(&self) -> &'static str {
        match self.0 {
            Self::LABELLED_UNKNOWN | Self::PRE_ACTION_IO => "UNKNOWN_ERROR",
            code => code,
        }
    }

    pub fn message(&self) -> &str {
        Self::split_suggestion(&self.1).map_or(&self.1, |(message, _)| message)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
/// Match node:os.hostname() for machine labels and usage attribution.
pub(crate) fn hostname() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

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

// Commander accepts negative decimals and lowercase scientific notation in
// argument positions, including optional and variadic option values. No built-in
// command reserves a single digit as a short option.
fn looks_like_option(word: &str) -> bool {
    let Some(number) = word.strip_prefix('-') else {
        return false;
    };
    if number.is_empty() {
        return false;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let mantissa = if let Some((m, e)) = number.split_once('e') {
        if !digits(e.strip_prefix(['+', '-']).unwrap_or(e)) {
            return true;
        }
        m
    } else {
        number
    };
    if let Some((whole, fraction)) = mantissa.split_once('.') {
        return !(whole.is_empty() || digits(whole)) || !digits(fraction);
    }
    !digits(mantissa)
}

#[derive(Default)]
pub struct Args {
    pub path: Vec<String>,
    pub pos: Vec<String>,
    pub flags: HashMap<String, Vec<String>>,
    // The declarative plugin ABI exposes option insertion order and bare optional flags.
    pub supplied: Vec<(String, bool)>,
    pub(crate) reads: crate::usage::Reads,
    pub(crate) json_errors: bool,
    // Input captured once by a service before local or remote profile lookup.
    pub(crate) prepared: Value,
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
        Self::parse_with_keys(cat, raw, str::to_owned)
    }
    pub(crate) fn parse_with_keys(
        cat: &Value,
        raw: &[&str],
        key_for: impl Fn(&str) -> String,
    ) -> Result<Self> {
        let mut args = Self::default();
        let mut rest = raw;
        let mut path = "agentio".to_string();
        let cmds = cat["docs"]["commands"].as_array().unwrap();
        while let Some((part, tail)) = rest.split_first() {
            if part.contains(' ') {
                break;
            }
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
            // An action can itself own subcommands. Its options belong to
            // this level even when written after the child command name.
            if let Some(cmd) = cmds.iter().find(|c| c["command"] == path) {
                return args.parse_action(cat, cmd, rest, &key_for, &[]);
            }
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
        args.parse_action(cat, cmd, rest, &key_for, &[])
    }

    // Commander consumes boolean prefixes one at a time, then parses the
    // suffix as a fresh option (-yh becomes -y -h). Only expand at an option
    // boundary so required values and operands after -- stay literal.
    fn expand_short_flags<'a>(
        &mut self,
        word: &'a str,
        options: &[Value],
        key_for: &impl Fn(&str) -> String,
    ) -> Cow<'a, str> {
        let Some(mut suffix) = word.strip_prefix('-') else {
            return Cow::Borrowed(word);
        };
        let original = suffix;
        while suffix.len() > 1 && !suffix.starts_with('-') {
            let Some(short) = suffix.get(..1) else { break };
            let Some(option) = options.iter().find(|opt| {
                opt["short"].as_str().and_then(|s| s.strip_prefix('-')) == Some(short)
                    && opt["takesValue"].is_null()
            }) else {
                break;
            };
            let name = option["long"].as_str().unwrap().trim_start_matches('-');
            self.supplied.push((name.into(), true));
            self.flags
                .entry(key_for(name))
                .or_default()
                .push("true".into());
            suffix = &suffix[1..];
        }
        if suffix == original {
            Cow::Borrowed(word)
        } else {
            Cow::Owned(format!("-{suffix}"))
        }
    }

    fn parse_action(
        mut self,
        cat: &Value,
        cmd: &Value,
        mut rest: &[&str],
        key_for: &impl Fn(&str) -> String,
        ancestors: &[&Value],
    ) -> Result<Self> {
        let path = cmd["command"].as_str().unwrap();
        let args = &mut self;
        let options = cmd["options"].as_array().unwrap();
        // Commander passes operands up to the first unrecognized option
        // separately from the remaining arguments, which the child parses.
        let mut forwarded = Vec::new();
        let has_children = cat["docs"]["commands"].as_array().unwrap().iter().any(|c| {
            c["command"]
                .as_str()
                .and_then(|s| s.strip_prefix(path))
                .is_some_and(|s| s.starts_with(' '))
        });
        while let Some((&word, tail)) = rest.split_first() {
            rest = tail;
            let token = args.expand_short_flags(word, options, key_for);
            let word = token.as_ref();
            if word == "--" {
                if forwarded.is_empty() {
                    args.pos.extend(rest.iter().map(|s| s.to_string()));
                } else {
                    forwarded.push(token);
                    forwarded.extend(rest.iter().copied().map(Cow::Borrowed));
                }
                break;
            }
            if !looks_like_option(word)
                && !(has_children && word.starts_with('-') && word.len() > 1)
            {
                if forwarded.is_empty() {
                    args.pos.push(word.into());
                } else {
                    forwarded.push(token);
                }
                continue;
            }
            let (key, inline) = if word.starts_with("--") {
                word.split_once('=')
                    .map_or((word, None), |(k, v)| (k, Some(v)))
            } else if let Some(short) = word.get(..2).filter(|_| word.len() > 2)
                && options
                    .iter()
                    .any(|o| o["short"] == short && !o["takesValue"].is_null())
            {
                (short, Some(&word[2..]))
            } else {
                (word, None)
            };
            let Some(opt) = options
                .iter()
                .find(|o| o["long"] == key || o["short"] == key)
            else {
                forwarded.push(token);
                continue;
            };
            let name = opt["long"].as_str().unwrap_or(key).trim_start_matches('-');
            let mut values = vec![];
            if opt["takesValue"].is_null() {
                if inline.is_some() {
                    forwarded.push(token);
                    continue;
                }
                values.push("true".into());
            } else if let Some(v) = inline {
                values.push(v.to_string());
            } else if opt["takesValue"] == "optional"
                && rest.first().is_none_or(|v| looks_like_option(v))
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
                        rest.split_first().filter(|(s, _)| !looks_like_option(s))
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
            let bare = opt["takesValue"].is_null()
                || (opt["takesValue"] == "optional"
                    && inline.is_none()
                    && rest.len() == tail.len());
            args.supplied.push((name.into(), bare));
            args.flags.entry(key_for(name)).or_default().extend(values);
        }
        let forwarded: Vec<&str> = forwarded.iter().map(AsRef::as_ref).collect();
        if !args.pos.is_empty()
            && let Some((child, depth)) = routing::nested_action(cat, path, &args.pos, &forwarded)?
        {
            args.path.extend(args.pos.drain(..depth));
            // These two handlers use optsWithGlobals(). Other actions
            // (including declarative plugins) read only their own options.
            let merged = matches!(path, "agentio gmail draft" | "agentio spotify player queue");
            args.flags.retain(|name, _| merged && name == "profile");
            args.supplied
                .retain(|(name, _)| merged && name == "profile");
            let mut parents = ancestors.to_vec();
            parents.extend(options);
            return self.parse_action(cat, child, &forwarded, key_for, &parents);
        }
        if forwarded.iter().any(|s| matches!(*s, "-h" | "--help")) {
            return Err(Error("CLI_HELP", args.path.join(" ")));
        }
        for opt in options {
            if opt["required"] == true
                && let Some(long) = opt["long"].as_str()
                && !args.has(&key_for(long.trim_start_matches('-')))
            {
                return Err(syntax(format!(
                    "required option '{}' not specified",
                    opt["flags"].as_str().unwrap_or(long)
                )));
            }
        }
        if let Some(word) = forwarded.first() {
            return Err(unknown_option(
                word,
                options.iter().chain(ancestors.iter().copied()),
            ));
        }
        let details = cat["syntax"][path].as_array().unwrap();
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
        // Some commands accept --json but still report errors as text.
        self.json_errors = self.has("json") && cmd["output"] != "text";
        Ok(self)
    }
}

/// Shared by the command handlers and the external plugin SDK. A closed
/// pipe declines the action and leaves the next diagnostic on its own line.
pub fn confirm(question: &str) -> Result<bool> {
    setup::Questions::default().confirm(question)
}

/// Retain scriptable stdin while hiding interactive credentials from the terminal.
pub fn prompt(label: &str, secret: bool) -> Result<String> {
    use std::io::IsTerminal;
    let question = format!("{label}: ");
    if secret && std::io::stdin().is_terminal() {
        return Ok(prompt_hidden(&question)?.trim_matches(js_space).to_owned());
    }
    setup::question(&question, false)
}
fn syntax(message: String) -> Error {
    Error("CLI_SYNTAX", message)
}

// Commander suggests the closest commands and long options within three edits, including transpositions.
fn unknown_option<'a>(word: &str, options: impl IntoIterator<Item = &'a Value>) -> Error {
    let names = options
        .into_iter()
        .filter_map(|o| o["long"].as_str())
        .chain(["--help"]);
    unknown_name("option", word, "--", names)
}
pub fn unknown_command<'a>(word: &str, names: impl IntoIterator<Item = &'a str>) -> Error {
    unknown_name("command", word, "", names)
}
fn unknown_name<'a>(
    kind: &str,
    word: &str,
    prefix: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Error {
    let mut message = format!("unknown {kind} '{word}'");
    let Some(source) = word.strip_prefix(prefix) else {
        return syntax(message);
    };
    // Commander measures edits in JavaScript UTF-16 code units. A literal
    // command name starting with -- also triggers its option-style display.
    const MAX_NAME: usize = 128;
    const MAX_EDITS: usize = 3;
    let option_style = prefix.is_empty() && word.starts_with("--");
    let source = source
        .encode_utf16()
        .skip(if option_style { 2 } else { 0 })
        .take(MAX_NAME + MAX_EDITS + 1)
        .collect::<Vec<_>>();
    let mut best = MAX_EDITS;
    let mut hits = std::collections::BTreeSet::new();
    for name in names {
        let Some(target) = name.strip_prefix(prefix) else {
            continue;
        };
        let target = target
            .encode_utf16()
            .skip(if option_style { 2 } else { 0 })
            .take(MAX_NAME + 1)
            .collect::<Vec<_>>();
        if target.len() <= 1
            || target.len().abs_diff(source.len()) > best
            || target.len() > MAX_NAME
        {
            continue;
        }
        let mut prev = (0..=target.len()).collect::<Vec<_>>();
        let mut older = prev.clone();
        let mut row = prev.clone();
        for (i, a) in source.iter().copied().enumerate() {
            row[0] = i + 1;
            for (j, b) in target.iter().copied().enumerate() {
                row[j + 1] = (prev[j + 1] + 1)
                    .min(row[j] + 1)
                    .min(prev[j] + usize::from(a != b));
                if i > 0 && j > 0 && a == target[j - 1] && b == source[i - 1] {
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
        hits.insert(if option_style {
            format!("--{}", String::from_utf16_lossy(&target))
        } else {
            name.to_owned()
        });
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

/// Coerce a provider field for arithmetic and comparisons while retaining
/// the original JSON value for display and export.
pub(crate) fn provider_number(value: &Value) -> f64 {
    match value {
        Value::Bool(true) => 1.,
        Value::Bool(false) | Value::Null => 0.,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        _ => {
            let text = js_label(value);
            if text.trim_matches(js_space).is_empty() {
                0.
            } else {
                numeric_option(&text).unwrap_or(f64::NAN)
            }
        }
    }
}

/// Numeric options whose reference parser uses Number rather than parseInt.
pub fn numeric_option(input: &str) -> Option<f64> {
    let raw = input.trim_matches(js_space);
    let radix = match raw.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return raw.parse::<f64>().ok(),
    };
    // Number accepts unsigned radix literals of any length. Validate before
    // conversion so Rust's optional sign and digit separators are rejected.
    let digits = &raw[2..];
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0.);
    }
    if digits.len() > 1024 {
        return Some(f64::INFINITY);
    }
    use num_traits::ToPrimitive;
    num_bigint::BigUint::parse_bytes(digits.as_bytes(), radix)?.to_f64()
}

#[test]
fn javascript_radix_options() {
    for s in ["0x+1", "0B+1", "0o+1", "0x_1", "0b1_0", "0x", "0o8", "0b2"] {
        assert_eq!(numeric_option(s), None, "{s}");
    }
    assert_eq!(numeric_option("0o000"), Some(0.));
    assert_eq!(numeric_option(" 0X10000000000000000 "), Some(2f64.powi(64)));
    assert_eq!(
        numeric_option(&format!("0b{}1", "0".repeat(1025))),
        Some(1.)
    );
    assert_eq!(
        numeric_option(&format!("0b{}", "1".repeat(1025))),
        Some(f64::INFINITY)
    );
}

/// Number(text) for comparisons and diagnostics that distinguish NaN,
/// infinity, and zero (including an empty string).
pub(crate) fn js_string_number(input: &str) -> f64 {
    let raw = input.trim_matches(js_space);
    match raw {
        "" => 0.,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        // Rust also accepts "inf" and case variations.
        _ if raw.trim_start_matches(['+', '-']).starts_with(['i', 'I']) => f64::NAN,
        _ => numeric_option(raw).unwrap_or(f64::NAN),
    }
}

pub(crate) fn numeric_value(value: &Value) -> Option<f64> {
    match value {
        Value::Null => Some(0.0),
        Value::Bool(v) => Some(u8::from(*v) as f64),
        Value::String(s) if s.trim_matches(js_space).is_empty() => Some(0.0),
        Value::String(s) => numeric_option(s),
        Value::Number(n) => n.as_f64(),
        // JavaScript converts arrays through their comma-joined string.
        Value::Array(values) => numeric_value(&Value::String(js_join(values, ","))),
        Value::Object(_) => None,
    }
}

mod json_error;
pub use json_error::json_error;

mod json_document;
pub(crate) use json_document::Document as JsonDocument;
mod js_json;
pub(crate) use js_json::{
    JsKey, index as js_index, js_json, js_json_at, js_object_fields, json_depth_ok,
    json_for_output, parse_bounded, vault_json,
};
mod choice;
mod editor;
pub(crate) mod streams;
pub use choice::{checkbox, select, select_default};
pub(crate) use editor::{
    PendingPrompt, PromptEvent, confirm_default_no, input_default, prompt_hidden,
    validated_password,
};

/// Parse an integer prefix like JavaScript parseInt(input, 10). Keep the
/// floating-point range until callers have applied service-specific caps.
pub fn decimal_number(input: &str) -> f64 {
    let s = input.trim_start_matches(js_space);
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    let n = digits[..len].parse::<f64>().unwrap_or(f64::NAN);
    if s.starts_with('-') { -n } else { n }
}

pub fn decimal_prefix(input: &str) -> String {
    decimal_string(decimal_number(input))
}

/// JavaScript's decimal and exponent thresholds, including negative zero.
pub(crate) fn decimal_string(value: f64) -> String {
    if value.fract() == 0. && value.abs() < 9_007_199_254_740_992. {
        return (value as i64).to_string();
    }
    let Some(number) = serde_json::Number::from_f64(value) else {
        return if value.is_nan() {
            "NaN"
        } else if value.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into();
    };
    // serde_json chooses the even digit for equally short round trips, like
    // JavaScript. JS uses fixed notation over a wider range of exponents.
    let mut raw = number.to_string();
    let Some((mantissa, exp)) = raw.split_once('e') else {
        if raw.ends_with(".0") {
            raw.truncate(raw.len() - 2);
        }
        return raw;
    };
    let exponent: i32 = exp.parse().expect("JSON number exponent");
    if !(-6..21).contains(&exponent) {
        return format!("{mantissa}e{exponent:+}");
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let digits = mantissa.trim_start_matches('-').replace('.', "");
    if exponent < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-1 - exponent) as usize));
    }
    let point = exponent as usize + 1;
    if point >= digits.len() {
        format!("{sign}{digits}{}", "0".repeat(point - digits.len()))
    } else {
        let (whole, fraction) = digits.split_at(point);
        format!("{sign}{whole}.{fraction}")
    }
}

/// Normalize a server URL supplied to a plugin's URL question.
pub fn server_answer(label: &str, input: &str) -> Result<String> {
    let s = input.trim_matches(js_space);
    if s.is_empty() {
        return Err(invalid(format!("{label} is required")));
    }
    server_url(input, label, "https://example.com")
        .map_err(|_| invalid(format!("{label} must be an http or https address")))
}

/// Direct URL options use service-specific errors. SDK questions collapse
/// these to the single validation message tied to their input label.
pub fn server_url(input: &str, service: &str, example: &str) -> Result<String> {
    let s = input.trim_matches(js_space);
    let hint = format!("\nSuggestion: Example: --url {example}");
    if s.is_empty() {
        return Err(invalid(format!("The {service} URL is required{hint}")));
    }
    let has_scheme = s.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
    });
    let raw = if has_scheme {
        s.to_owned()
    } else {
        format!("https://{s}")
    };
    let bad = || invalid(format!("Not a valid {service} URL: {input}{hint}"));
    let url = url::Url::parse(&raw).map_err(|_| bad())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid(format!(
            "A {service} URL must use https or http, not {}",
            url.scheme()
        )));
    }
    if !url.has_host() || !url.username().is_empty() || url.password().is_some() {
        return Err(bad());
    }
    Ok(format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    ))
}

#[test]
fn negative_arguments() {
    for s in ["-3", "-.2", "-5.0", "-4e8", "-1.2e-2", "-1e+3", "-", "text"] {
        assert!(!looks_like_option(s), "{s}")
    }
    for s in [
        "--",
        "--profile",
        "-1.",
        "-.",
        "-e",
        "-1E3",
        "-1e",
        "-1e+",
        "--1",
        "-Infinity",
    ] {
        assert!(looks_like_option(s), "{s}")
    }
}

#[test]
fn server_inputs() {
    for (input, stored) in [
        (
            "Example.org:443/forum///?ignore#anchor",
            "https://example.org/forum",
        ),
        ("http://[::1]:4321/foo/../forum", "http://[::1]:4321/forum"),
        (" HTTPS://EXAMPLE.ORG/ ", "https://example.org"),
    ] {
        assert_eq!(server_answer("Forum URL", input).unwrap(), stored)
    }
    for input in [
        "",
        "ftp://invalid.test",
        "https://user:pass@example.org",
        "http://bad host",
    ] {
        assert_eq!(
            server_answer("Forum URL", input).unwrap_err().0,
            "INVALID_PARAMS"
        )
    }
}
/// Shared by Dropbox, Drive and Gmail. The reference unit table ends at GB.
pub(crate) fn format_bytes(bytes: f64) -> String {
    if bytes == 0. {
        return "0 B".into();
    }
    if !bytes.is_finite() || bytes < 0. {
        return "NaN undefined".into();
    }
    let exponent = (bytes.ln() / 1024_f64.ln()).floor() as i32;
    let value = bytes / 1024_f64.powi(exponent);
    let unit = ["B", "KB", "MB", "GB"]
        .get(exponent as usize)
        .unwrap_or(&"undefined");
    // parseFloat(value.toFixed(1)) rounds binary halfway values up.
    // Avoid multiplying before rounding a near-tie such as 1.15.
    let number = if (value * 2.).fract() == 0.5 {
        decimal_string((value * 10.).round() / 10.)
    } else {
        let rounded = format!("{value:.1}");
        rounded.strip_suffix(".0").unwrap_or(&rounded).to_owned()
    };
    format!("{number} {unit}")
}

// JS toFixed rounds exact halfway cases away from zero. Rust's default
// formatting uses ties to even. A binary float halfway between cents
// has a reduced denominator of exactly eight.
pub fn fixed_two(n: f64) -> String {
    if n.abs() >= 1e21 {
        return decimal_string(n);
    }
    if n == 0.0 {
        return "0.00".into();
    }
    if (n * 4.).fract().abs() == 0.5 {
        let cents = ((n.abs() * 8.) as u128 * 25).div_ceil(2);
        return format!(
            "{}{}.{:02}",
            if n < 0. { "-" } else { "" },
            cents / 100,
            cents % 100
        );
    }
    format!("{n:.2}")
}
