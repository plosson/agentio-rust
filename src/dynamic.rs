//! Command metadata and help shared by external modules and stored MCP services.
use crate::{
    cli::*,
    google::{items, text},
};
use serde_json::Value;
pub type Rows = Vec<(String, String)>;

fn wrap(s: &str, indent: usize) -> String {
    let mut result = String::new();
    let mut col = indent;
    for word in s.split_whitespace() {
        let n = word.chars().count();
        if col > indent {
            if col + 1 + n > 80 && indent <= 40 {
                result.push('\n');
                result.push_str(&" ".repeat(indent));
                col = indent;
            } else {
                result.push(' ');
                col += 1;
            }
        }
        result.push_str(word);
        col += n;
    }
    result
}
pub struct Command {
    pub help: String,
    pub metadata: Value,
    pub examples: String,
}

pub fn profile_group(id: &str, title: &str) -> Command {
    let mut rows = Rows::new();
    for (op, desc) in [
        (
            "list",
            format!("List {title} profiles; one that fails shows its error and the list goes on"),
        ),
        ("update", format!("Update a {title} profile")),
        ("rename", format!("Rename a {title} profile")),
        ("remove", format!("Remove a {title} profile")),
        ("add", format!("Add a new {title} profile")),
    ] {
        rows.push((format!("{op} [options]"), desc))
    }
    page(
        serde_json::json!({"command":format!("agentio {id} profile"),"description":format!("Manage {title} profiles")}),
        rows,
        vec![],
        false,
    )
}
pub fn profile_command(cat: &Value, id: &str, title: &str, action: &str) -> Result<Command> {
    let template = format!("agentio secrets profile {action}");
    let mut metadata = items(&cat["docs"], "commands")
        .iter()
        .find(|c| c["command"] == template)
        .cloned()
        .ok_or_else(|| unknown_command(action, ["list", "rename", "update", "remove", "add"]))?;
    metadata["command"] = format!("agentio {id} profile {action}").into();
    metadata["description"] = text(&metadata, "description")
        .replace("Secrets", title)
        .into();
    Ok(page(metadata, vec![], vec![], true))
}
pub fn page(
    metadata: Value,
    mut commands: Rows,
    examples: Vec<String>,
    has_action: bool,
) -> Command {
    let mut options = Rows::new();
    for opt in items(&metadata, "options") {
        let mut desc = text(opt, "description").to_owned();
        if let Some(value) = opt.get("defaultValue") {
            desc.push_str(&format!(" (default: {value})"));
        }
        options.push((text(opt, "flags").into(), desc));
    }
    let args: Rows = items(&metadata, "argumentDetails")
        .iter()
        .map(|arg| (text(arg, "name").into(), text(arg, "description").into()))
        .collect();
    let mut out = format!("Usage: {} [options]", text(&metadata, "command"));
    if !commands.is_empty() {
        out.push_str(" [command]");
        if !has_action {
            commands.push(("help [command]".into(), "display help for command".into()));
        }
    }
    for arg in items(&metadata, "arguments") {
        out.push(' ');
        out.push_str(arg.as_str().unwrap_or_default());
    }
    out.push('\n');
    let desc = text(&metadata, "description");
    if !desc.is_empty() {
        out.push_str(&format!("\n{}\n", wrap(desc, 0)))
    }
    options.push(("-h, --help".into(), "display help for command".into()));
    let width = options
        .iter()
        .chain(&commands)
        .chain(&args)
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap()
        + 2;
    for (heading, rows) in [
        ("Arguments", args),
        ("Options", options),
        ("Commands", commands),
    ] {
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!("\n{heading}:\n"));
        for (k, v) in rows {
            if v.is_empty() {
                out.push_str(&format!("  {k}\n"))
            } else {
                out.push_str(&format!("  {k:<width$}{}\n", wrap(&v, width + 2)))
            }
        }
    }
    let examples = if examples.is_empty() {
        String::new()
    } else {
        format!("Examples:\n\n  {}", examples.join("\n  "))
    };
    if !examples.is_empty() {
        out.push_str(&format!("\n{examples}\n"))
    }
    Command {
        help: out,
        metadata,
        examples,
    }
}

// The embedded Commander help uses a single description column across groups.
// Reflow the rows if a stored service name widens that column.
fn services(root: &str, services: Rows) -> String {
    let Some((head, tail)) = root.split_once("\nOptions:\n") else {
        return root.into();
    };
    let Some((groups, footer)) = tail.split_once("\n\nFor agent/LLM usage:") else {
        return root.into();
    };
    let mut out = format!("{head}\nOptions:\n");
    let old = tail
        .lines()
        .next()
        .and_then(|line| line.find("output the version number"))
        .unwrap_or(29);
    let col = services
        .iter()
        .map(|(id, _)| id.len() + 4)
        .max()
        .unwrap_or(0)
        .max(old);
    for (index, group) in groups.split("\n\n").enumerate() {
        let mut lines = group.lines();
        let heading = if index == 0 {
            ""
        } else {
            lines.next().unwrap_or_default()
        };
        if index > 0 {
            out.push_str(&format!("\n{heading}\n"))
        }
        let mut rows = Rows::new();
        for line in lines {
            let Some((name, description)) = line.split_at_checked(old) else {
                return root.into();
            };
            if name.trim().is_empty() {
                if let Some((_, prev)) = rows.last_mut() {
                    prev.push(' ');
                    prev.push_str(description)
                }
            } else {
                rows.push((name.trim().into(), description.into()))
            }
        }
        if heading == "Services" {
            rows.extend_from_slice(&services)
        }
        for (name, description) in rows {
            out.push_str(&format!(
                "  {name:<width$}{}\n",
                wrap(&description, col),
                width = col - 2
            ))
        }
    }
    format!("{out}\nFor agent/LLM usage:{footer}")
}

fn profile_services(page: &str, description: &str) -> String {
    let Some(start) = page.find("Service name (") else {
        return page.into();
    };
    let Some(end) = page[start..].find(')') else {
        return page.into();
    };
    let indent = page[..start].rsplit('\n').next().unwrap_or("").len();
    format!(
        "{}{}{}",
        &page[..start],
        wrap(description, indent),
        &page[start + end + 1..]
    )
}
pub fn install(cat: &mut Value, rows: Rows, profiles: &[String], docs: Vec<Value>) {
    if rows.is_empty() {
        return;
    }
    cat["help"][""] = services(text(&cat["help"], ""), rows).into();
    let commands = cat["docs"]["commands"].as_array_mut().unwrap();
    let index = commands
        .iter()
        .position(|c| c["group"] == "meta")
        .unwrap_or(commands.len());
    commands.splice(index..index, docs);
    if profiles.is_empty() {
        return;
    }
    let services = profiles.join(", ");
    let mut pages = vec![];
    for entry in commands {
        let Some(op) = text(entry, "command").strip_prefix("agentio profile ") else {
            continue;
        };
        if !matches!(op, "add" | "rename" | "remove" | "reauth") {
            continue;
        }
        let page = format!("profile {op}");
        let desc = &mut entry["argumentDetails"][0]["description"];
        if let Some(prefix) = desc.as_str().and_then(|s| s.strip_suffix(')')) {
            let updated = format!("{prefix}, {services})");
            *desc = updated.clone().into();
            pages.push((page, updated));
        }
    }
    for (page, updated) in pages {
        cat["help"][&page] = profile_services(text(&cat["help"], &page), &updated).into();
    }
}
