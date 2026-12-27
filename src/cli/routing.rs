//! Commander dispatches a group before parsing its leaf's arguments. In
//! particular, an incomplete group prints usage on stderr, while an explicit
//! help request prints the same page on stdout and succeeds.
use super::*;

pub fn alias(service: &str, op: &str) -> Option<&'static str> {
    match (service, op) {
        ("whatsapp", "chats" | "inbox") => Some("conversations"),
        ("gtasks", "complete") => Some("done"),
        ("gtasks", "uncomplete") => Some("undo"),
        ("gcal", "list") => Some("events"),
        ("gcal", "event") => Some("get"),
        _ => None,
    }
}

// Commander continues dispatching literal operands after a group-level --.
// Move the separator past each recognized child so the action receives its
// arguments literally. Once at an action, leave its option values untouched.
pub fn canonicalize(cat: &Value, args: &mut [&str]) {
    let [service, op, ..] = args else { return };
    if let Some(name) = alias(service, op) {
        *op = name;
    }
    forward_literals(args, |parents, child| {
        let path = parents.join(" ");
        let full = format!("agentio {path}");
        if !cat["help"][&path].is_string()
            || cat["docs"]["commands"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["command"] == full)
        {
            return false;
        }
        let next = if path.is_empty() {
            child.into()
        } else {
            format!("{path} {child}")
        };
        cat["help"][next].is_string()
    });
}

// Stored MCP groups become known only after local or hub discovery.
pub(crate) fn forward_literals(args: &mut [&str], is_child: impl Fn(&[&str], &str) -> bool) {
    let Some(mut i) = args.iter().position(|s| *s == "--") else {
        return;
    };
    if args[..i].iter().any(|s| s.contains(' ')) {
        return;
    }
    while let Some(&word) = args.get(i + 1) {
        let child = if i == 1 {
            alias(args[0], word).unwrap_or(word)
        } else {
            word
        };
        if word.contains(' ') || !is_child(&args[..i], child) {
            break;
        }
        args[i] = child;
        args[i + 1] = "--";
        i += 1;
    }
}

fn display(cat: &Value, path: &str, missing: bool) -> Result<bool> {
    let help = cat["help"][path]
        .as_str()
        .ok_or_else(|| invalid("Unknown command"))?;
    print_help(help, missing)
}

fn print_help(help: &str, missing: bool) -> Result<bool> {
    if missing {
        eprint!("{help}");
        return Err(Error("PARTIAL_FAILURE", String::new()));
    }
    streams::help(help);
    Ok(true)
}

pub(crate) fn help_requested(rest: &[&str]) -> bool {
    group_help(rest, |s| s.starts_with('-') && s.len() > 1)
}

// Commander keeps everything after the first unknown option together,
// including any later separator. Only a separator encountered while still
// reading operands makes a subsequent help flag literal.
fn group_help(rest: &[&str], option: impl Fn(&str) -> bool) -> bool {
    let Some(i) = rest.iter().position(|s| option(s)) else {
        return false;
    };
    rest[i] != "--" && rest[i..].iter().any(|s| matches!(*s, "--help" | "-h"))
}

pub fn root(cat: &Value, raw: &[&str]) -> Result<bool> {
    let mut operands = 0;
    let mut unknown = None;
    let mut literal = false;
    for &arg in raw {
        if !literal && arg == "--" {
            literal = true;
            continue;
        }
        if !literal && (arg == "--version" || arg.starts_with("-V")) {
            streams::version();
            return Ok(true);
        }
        if !literal && arg.starts_with('-') && arg != "-" {
            unknown.get_or_insert(arg);
        }
        operands += 1;
    }
    if help_requested(raw) {
        return display(cat, "", false);
    }
    if let Some(word) = unknown {
        return Err(unknown_name("option", word, "--", ["--version", "--help"]));
    }
    if operands > 0 {
        return Err(syntax(format!(
            "too many arguments. Expected 0 arguments but got {operands}."
        )));
    }
    Ok(false)
}

/// Resolve an incomplete group or its implicit help command. The caller
/// supplies the available children and renders only the requested page.
pub fn group<'a>(
    name: &str,
    rest: &[&str],
    default: bool,
    children: impl IntoIterator<Item = &'a str>,
    page: impl FnOnce(Option<&str>) -> Result<String>,
) -> Result<bool> {
    match resolve_group(name, rest, default, children)? {
        Group::Help(child) => print_help(&page(child)?, false),
        Group::Missing => print_help(&page(None)?, true),
        Group::Default => Ok(false),
    }
}

enum Group<'a> {
    Help(Option<&'a str>),
    Missing,
    Default,
}

fn resolve_group<'a, 'b>(
    name: &str,
    rest: &[&'a str],
    default: bool,
    children: impl IntoIterator<Item = &'b str>,
) -> Result<Group<'a>> {
    let literal = rest.first() == Some(&"--");
    let rest = if literal { &rest[1..] } else { rest };
    let option = |s: &str| !literal && s.starts_with('-') && s.len() > 1;
    if rest.first() == Some(&"help") {
        let child = if !literal && rest.get(1) == Some(&"--") {
            rest.get(2)
        } else {
            rest.get(1).filter(|s| !option(s))
        };
        let Some(&child) = child.filter(|s| !s.is_empty()) else {
            return Ok(Group::Help(None));
        };
        let child = alias(name, child).unwrap_or(child);
        if children.into_iter().any(|s| s == child) {
            return Ok(Group::Help(Some(child)));
        }
        return Ok(Group::Missing);
    }
    if !literal && help_requested(rest) {
        return Ok(Group::Help(None));
    }
    if default {
        return Ok(Group::Default);
    }
    let Some(&word) = rest.first() else {
        return Ok(Group::Missing);
    };
    if option(word) {
        return Err(unknown_option(word, &[]));
    }
    let aliases: &[&str] = match name {
        "whatsapp" => &["chats"],
        "gtasks" => &["complete", "uncomplete"],
        "gcal" => &["list", "event"],
        _ => &[],
    };
    Err(unknown_command(
        word,
        children
            .into_iter()
            .chain(aliases.iter().copied())
            .chain(["help"]),
    ))
}

// An action may have a child group with no action of its own. Descend
// through those groups using only operands already parsed by the parent.
pub(super) fn nested_action<'a>(
    cat: &'a Value,
    path: &str,
    operands: &[String],
    forwarded: &[&str],
) -> Result<Option<(&'a Value, usize)>> {
    let commands = cat["docs"]["commands"].as_array().unwrap();
    let mut name = path.strip_prefix("agentio ").unwrap_or(path).to_owned();
    let mut depth = 0;
    for word in operands {
        if word.contains(' ') {
            break;
        }
        let next = format!("{name} {word}");
        if !cat["help"][&next].is_string() {
            break;
        }
        depth += 1;
        name = next;
        let full = format!("agentio {name}");
        if let Some(cmd) = commands.iter().find(|c| c["command"] == full) {
            return Ok(Some((cmd, depth)));
        }
    }
    if depth == 0 {
        return Ok(None);
    }
    let rest = operands[depth..]
        .iter()
        .map(String::as_str)
        .chain(forwarded.iter().copied())
        .collect::<Vec<_>>();
    let prefix = format!("{name} ");
    let children = cat["help"]
        .as_object()
        .unwrap()
        .keys()
        .filter_map(|s| s.strip_prefix(&prefix))
        .filter(|s| !s.contains(' '));
    Err(match resolve_group(&name, &rest, false, children)? {
        Group::Help(Some(child)) => Error("CLI_HELP", format!("{name} {child}")),
        Group::Help(None) => Error("CLI_HELP", name),
        Group::Missing => Error("CLI_USAGE", name),
        Group::Default => unreachable!(),
    })
}

pub fn route(cat: &Value, raw: &[&str]) -> Result<bool> {
    let Some((&first, mut rest)) = raw.split_first() else {
        return Ok(false);
    };
    if first.contains(' ') || !cat["help"][first].is_string() {
        return root(cat, raw);
    }
    if matches!(first, "setup" | "config") {
        return if group_help(rest, looks_like_option) {
            display(cat, first, false)
        } else {
            Ok(false)
        };
    }
    if matches!(first, "docs" | "skill" | "reauth") {
        return Ok(false);
    }
    let mut path = first.to_string();
    loop {
        let full = format!("agentio {path}");
        let action = cat["docs"]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["command"] == full);
        let default = matches!(
            path.as_str(),
            "kite versions" | "kite canvas versions" | "gtasks lists"
        );
        if let Some((&word, tail)) = rest.split_first() {
            let next = format!("{path} {word}");
            if !word.contains(' ') && cat["help"][&next].is_string() {
                path = next;
                rest = tail;
                continue;
            }
        }
        if action {
            return Ok(false);
        }
        let prefix = format!("{path} ");
        let children = cat["help"]
            .as_object()
            .unwrap()
            .keys()
            .filter_map(|s| s.strip_prefix(&prefix))
            .filter(|s| !s.contains(' '));
        return group(&path, rest, default, children, |child| {
            let key = child.map_or_else(|| path.clone(), |c| format!("{path} {c}"));
            Ok(cat["help"][key].as_str().unwrap().to_string())
        });
    }
}
