use crate::cli::{Args, Error, Result, invalid, js_space, paths};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

pub fn load() -> Value {
    let mut catalog: Value = serde_json::from_str(include_str!("../catalog.json")).unwrap();
    // The pinned catalog records its upstream version. Generated docs
    // describe the running Rust distribution, including patch releases.
    catalog["docs"]["version"] = env!("CARGO_PKG_VERSION").into();
    catalog
}

fn service(cmd: &Value) -> &str {
    cmd["command"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
}

fn render(cmd: &Value, skill: bool) -> String {
    let mut lines = vec![format!("## {}", cmd["command"].as_str().unwrap())];
    for arg in cmd["arguments"].as_array().unwrap() {
        lines[0].push(' ');
        lines[0].push_str(arg.as_str().unwrap());
    }
    if skill {
        lines.push(String::new());
    }
    if let Some(desc) = cmd["description"].as_str().filter(|s| !s.is_empty()) {
        lines.push(desc.into());
        if skill {
            lines.push(String::new());
        }
    }
    let opts = cmd["options"].as_array().unwrap();
    if skill && !opts.is_empty() {
        lines.extend(["Options:".into(), String::new()]);
    }
    for opt in opts {
        let flags = opt["flags"].as_str().unwrap();
        let mut line = if skill {
            format!("- `{flags}`")
        } else {
            flags.into()
        };
        if let Some(desc) = opt["description"].as_str().filter(|s| !s.is_empty()) {
            line.push_str(&format!(": {desc}"));
        }
        if opt["required"] == true {
            line.push_str(" (required)");
        }
        if let Some(choices) = opt["choices"].as_array() {
            let names: Vec<_> = choices.iter().filter_map(Value::as_str).collect();
            line.push_str(&format!(" (one of: {})", names.join(", ")));
        }
        if let Some(d) = opt["defaultValue"]
            .as_str()
            .filter(|d| !skill || !d.is_empty())
        {
            line.push_str(&format!(" (default: {d})"));
        }
        lines.push(line);
    }
    lines.join("\n").trim_end().to_owned()
}

// Hidden commands have syntax in the generated snapshot but are intentionally
// excluded from the command index they produce.
pub fn parse_hidden(cat: &Value, raw: &[&str]) -> Result<Args> {
    let path = format!("agentio {}", raw[0]);
    let options = match raw[0] {
        "reauth" => json!([{"long":"--all"}]),
        "skill" => json!([{"long":"--list"},{"long":"--all"}]),
        "docs" => json!([
            {"long":"--service","flags":"--service <names>","takesValue":"required"},
            {"long":"--format","flags":"--format <format>","takesValue":"required"}
        ]),
        _ => return Err(invalid("Unknown command")),
    };
    let schema = json!({"docs":{"commands":[{"command":path,"options":options}]},"syntax":{(path.clone()):cat["syntax"][&path]}});
    Args::parse(&schema, raw)
}

pub fn docs(catalog: &mut Value, args: &Args) -> Option<String> {
    let format = args.get("format").unwrap_or("markdown");
    let filter = args.get("service").map(|v| {
        v.split(',')
            .map(|s| s.trim_matches(js_space))
            .collect::<Vec<_>>()
    });
    let docs = &mut catalog["docs"];
    let version = docs["version"].as_str()?.to_owned();
    let commands = docs["commands"].as_array_mut()?;
    commands.retain(|cmd| {
        let name = service(cmd);
        if format != "json" && cmd["command"].as_str().unwrap().contains(" profile ") {
            return false;
        }
        match &filter {
            Some(ids) => ids.contains(&name),
            None => {
                format == "json"
                    || !matches!(name, "config" | "status" | "update" | "claude" | "docs")
            }
        }
    });
    match format {
        "json" => serde_json::to_string_pretty(docs).ok(),
        "markdown" => Some(
            std::iter::once(format!("# agentio CLI v{version}"))
                .chain(commands.iter().map(|c| render(c, false)))
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        _ => None,
    }
}

// Group once for bulk generation. Service names are sorted, but each
// service retains its registration order, including discovered MCP tools.
pub fn skills(cat: &Value, args: &Args) -> Result<()> {
    let mut groups = BTreeMap::<&str, Vec<&Value>>::new();
    for cmd in cat["docs"]["commands"].as_array().unwrap() {
        if !cmd["command"].as_str().unwrap().contains(" profile ") {
            groups.entry(service(cmd)).or_default().push(cmd);
        }
    }
    if args.has("list") {
        for id in groups.keys() {
            println!("{id}");
        }
    } else if args.has("all") {
        for (id, commands) in groups {
            let dir = Path::new("claude/skills").join(format!("agentio-{id}"));
            let file = dir.join("SKILL.md");
            fs::create_dir_all(&dir).map_err(|e| paths::file_error(&dir, "mkdir", e))?;
            fs::write(&file, skill(cat, id, &commands))
                .map_err(|e| paths::file_error(&file, "open", e))?;
            eprintln!("wrote {}", file.display());
        }
    } else {
        let id = args
            .pos
            .first()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("specify a service, --all, or --list"))?;
        let commands = groups.get(id.as_str()).ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!("no commands found for service \"{id}\""),
            )
        })?;
        println!("{}", skill(cat, id, commands));
    }
    Ok(())
}

fn skill(cat: &Value, id: &str, commands: &[&Value]) -> String {
    let plugin = &cat["plugins"][id];
    let default = format!("Use when interacting with {id} via the agentio CLI.");
    let desc=plugin["description"].as_str().unwrap_or(match id {
        "daemon"=>"Use to manage the agentio daemon (HTTP API server for health and future vault UI/API).",
        "key"=>"Use to manage the API keys that let remote agents read credentials from this vault hub - create, list, update, rotate, revoke.",
        _=>&default,
    });
    let mut chars = id.chars();
    let title = format!("{}{}", chars.next().unwrap().to_uppercase(), chars.as_str());
    let title = plugin["title"].as_str().unwrap_or(&title);
    let mut out = format!(
        "---\nname: agentio-{id}\ndescription: {desc}\n---\n\n# {title} via agentio\n\nAuto-generated from `agentio skill {id}`. Do not edit by hand.\n"
    );
    for &cmd in commands {
        out.push_str(&format!("\n{}\n", render(cmd, true)));
        if let Some(ex) = cat["examples"][cmd["command"].as_str().unwrap()].as_str() {
            out.push_str(&format!("\n```\n{}\n```\n", ex.trim_matches(js_space)));
        }
    }
    out
}
