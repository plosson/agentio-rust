use super::*;
const TOOLS: &str = "List this server's tools with their access";
const CALL: &str = "Call a tool by its exact name with JSON arguments";
const REFRESH: &str =
    "Fetch the tool list again; tools newly claiming read-only stay held until --accept-changes";
pub use crate::dynamic::Command;
use crate::dynamic::{self, Rows};
pub(super) fn description(tool: &Value) -> String {
    let prefix = if js_truthy(&tool["held"]) {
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
    format!(
        "{prefix}{}",
        label.lines().next().unwrap_or("").trim_matches(js_space)
    )
}
fn setup_options(cat: &Value, options: &mut Rows) -> Result<()> {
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
    Ok(())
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
        ["profile"] => return Ok(dynamic::profile_group(cmd, display)),
        ["profile", "add"] => {
            setup_options(cat, &mut options)?;
            format!("Add a new {display} profile")
        }
        ["profile", action, ..] => return dynamic::profile_command(cat, cmd, display, action),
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
    if commands.is_empty() && path.first() != Some(&"profile") {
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
    Ok(dynamic::page(
        metadata,
        commands,
        examples,
        !path.is_empty(),
    ))
}
