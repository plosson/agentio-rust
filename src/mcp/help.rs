use super::*;
const TOOLS: &str = "List this server's tools with their access";
const CALL: &str = "Call a tool by its exact name with JSON arguments";
const REFRESH: &str =
    "Fetch the tool list again; tools newly claiming read-only stay held until --accept-changes";
type Rows = Vec<(String, String)>;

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
fn description(tool: &Value) -> String {
    let prefix = if tool["held"] == true {
        "[held] "
    } else if tool["access"] == "read" {
        ""
    } else {
        "[write] "
    };
    let label = ["description", "title", "name"]
        .into_iter()
        .find_map(|k| tool[k].as_str())
        .unwrap_or_default();
    format!("{prefix}{}", label.lines().next().unwrap_or("").trim())
}
fn profile(
    cat: &Value,
    display: &str,
    cmd: &str,
    action: &str,
    options: &mut Rows,
) -> Result<String> {
    if action != "add" {
        let path = format!("secrets profile {action}");
        let help = cat["help"][path].as_str().ok_or_else(|| {
            unknown_command(action, ["list", "rename", "update", "remove", "add"])
        })?;
        return Ok(help
            .replacen("agentio secrets", &format!("agentio {cmd}"), 1)
            .replace("Secrets", display));
    }
    let add = items(&cat["docs"], "commands")
        .iter()
        .find(|c| c["command"] == "agentio mcp add")
        .ok_or_else(|| config("Missing MCP setup options"))?;
    for flag in items(add, "options") {
        let desc = match text(flag, "long") {
            "--read-only" => "Create as read-only profile (blocks write operations)",
            "--no-browser" => {
                "Print the sign-in URL and paste the redirect back, without opening a browser"
            }
            _ => text(flag, "description"),
        };
        options.push((text(flag, "flags").into(), desc.into()));
    }
    Ok(String::new())
}
pub fn unknown(op: &str, tools: &[Value]) -> Error {
    unknown_command(
        op,
        tools
            .iter()
            .map(|t| text(t, "slug"))
            .chain(["tools", "refresh", "call", "profile", "help"]),
    )
}

pub struct Command {
    pub help: String,
    pub metadata: Value,
    pub examples: String,
}

fn option(flags: &str, description: &str) -> Value {
    let (long, arg) = flags.split_once(' ').unwrap_or((flags, ""));
    let mut opt = json!({"flags":flags,"description":description,"long":long});
    if !arg.is_empty() {
        opt["takesValue"] = if arg.starts_with('[') {
            "optional"
        } else {
            "required"
        }
        .into();
        let name = arg.trim_matches(['<', '>', '[', ']']);
        opt["valueName"] = name.trim_end_matches("...").into();
        if name.ends_with("...") {
            opt["variadic"] = true.into();
        }
    }
    if long.starts_with("--no-") {
        opt["negates"] = true.into();
    }
    opt
}
pub fn command(cmd: &str, def: &Value, cat: &Value, path: &[&str]) -> Result<Command> {
    let tools = items(&def["catalog"], "tools");
    let display = text(def, "displayName");
    let mut commands = Rows::new();
    let mut options = Rows::new();
    let mut examples = vec![];
    let mut name = format!("agentio {cmd}");
    if !path.is_empty() {
        name.push(' ');
        name.push_str(&path.join(" "));
    }
    let mut suffix = "";
    let desc = match path {
        [] => {
            commands.extend([
                ("tools [options]".into(), TOOLS.into()),
                ("call [options] <tool>".into(), CALL.into()),
                ("refresh [options]".into(), REFRESH.into()),
            ]);
            for tool in tools {
                commands.push((
                    format!("{} [options]", text(tool, "slug")),
                    description(tool),
                ))
            }
            commands.push(("profile".into(), format!("Manage {display} profiles")));
            format!("MCP server {display} ({})", text(def, "url"))
        }
        ["profile"] => {
            for (op, desc) in [
                (
                    "list",
                    format!(
                        "List {display} profiles; one that fails shows its error and the list goes on"
                    ),
                ),
                ("update", format!("Update a {display} profile")),
                ("rename", format!("Rename a {display} profile")),
                ("remove", format!("Remove a {display} profile")),
                ("add", format!("Add a new {display} profile")),
            ] {
                commands.push((format!("{op} [options]"), desc));
            }
            format!("Manage {display} profiles")
        }
        ["profile", action, ..] => {
            let help = profile(cat, display, cmd, action, &mut options)?;
            if !help.is_empty() {
                let template = format!("agentio secrets profile {action}");
                let mut metadata = items(&cat["docs"], "commands")
                    .iter()
                    .find(|c| c["command"] == template)
                    .cloned()
                    .ok_or_else(|| config("Missing profile template"))?;
                metadata["command"] = name.into();
                metadata["description"] = text(&metadata, "description")
                    .replace("Secrets", display)
                    .into();
                return Ok(Command {
                    help,
                    metadata,
                    examples: String::new(),
                });
            }
            format!("Add a new {display} profile")
        }
        ["tools"] => {
            examples.push(name.clone());
            TOOLS.into()
        }
        ["refresh"] => {
            options.push((
                "--accept-changes".into(),
                "Accept every change, releasing held tools".into(),
            ));
            examples.extend([name.clone(), format!("{name} --accept-changes")]);
            REFRESH.into()
        }
        ["call"] => {
            suffix = " <tool>";
            options.push((
                "--input-json <json>".into(),
                "Arguments as a JSON object, or @file".into(),
            ));
            let tool = tools
                .first()
                .and_then(|v| v["name"].as_str())
                .unwrap_or("tool_name");
            examples.push(format!("{name} {tool} --input-json '{{}}'"));
            CALL.into()
        }
        [slug, ..] => {
            let tool = tools
                .iter()
                .find(|t| t["slug"] == *slug)
                .ok_or_else(|| unknown(slug, tools))?;
            let mut example = name.clone();
            for binding in flags::bindings(tool) {
                options.push((binding.syntax(), binding.description()));
                if let Some(arg) = binding.example() {
                    example.push_str(&arg)
                }
            }
            examples.push(example);
            options.push((
                "--input-json <json>".into(),
                "All arguments as a JSON object, or @file (flags win)".into(),
            ));
            description(tool)
        }
    };
    if !commands.is_empty() {
        suffix = " [command]";
        commands.push(("help [command]".into(), "display help for command".into()));
    } else if path.first() != Some(&"profile") {
        if !matches!(path, ["tools"] | ["refresh"]) {
            options.push(("--raw".into(), "Print the whole MCP result".into()))
        }
        options.push((
            "--profile <name>".into(),
            "Profile name (optional if only one profile exists)".into(),
        ));
        options.push(("--json".into(), "Output structured JSON".into()));
    }
    let profile = path.first() == Some(&"profile");
    let mut metadata = json!({
        "command":name,"description":desc,"group":if profile{"profile"}else{"service"},
        "output":"text","arguments":[],"argumentDetails":[],"options":[]
    });
    if path == ["call"] {
        metadata["arguments"] = json!(["<tool>"]);
        metadata["argumentDetails"] =
            json!([{"name":"tool","description":"Exact tool name","required":true}]);
    }
    for (flags, desc) in &options {
        let mut opt = option(flags, desc);
        if profile && matches!(text(&opt, "long"), "--allow-tool" | "--header") {
            opt["repeatable"] = true.into();
        }
        metadata["options"].as_array_mut().unwrap().push(opt);
    }
    options.push(("-h, --help".into(), "display help for command".into()));
    let width = options
        .iter()
        .chain(&commands)
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap()
        + 2;
    let mut out = format!("Usage: {name} [options]{suffix}\n\n{}\n", wrap(&desc, 0));
    let args = if path == ["call"] {
        vec![("tool".into(), "Exact tool name".into())]
    } else {
        vec![]
    };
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
            out.push_str(&format!("  {k:<width$}{}\n", wrap(&v, width + 2)))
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
    Ok(Command {
        help: out,
        metadata,
        examples,
    })
}

// The embedded Commander help uses a single description column across groups.
// Reflow the rows if a stored service name widens that column.
pub fn services(root: &str, services: Rows) -> String {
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

pub fn profile_services(page: &str, description: &str) -> String {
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
