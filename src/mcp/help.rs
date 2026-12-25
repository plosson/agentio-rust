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

pub fn show(cmd: &str, def: &Value, cat: &Value, path: &[&str]) -> Result<String> {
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
                return Ok(help);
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
    if !examples.is_empty() {
        out.push_str(&format!("\nExamples:\n\n  {}\n", examples.join("\n  ")))
    }
    Ok(out)
}
