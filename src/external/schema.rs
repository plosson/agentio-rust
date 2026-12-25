use super::*;
fn identifier(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn option(o: &Value) -> Result<Value> {
    let flags = text(o, "flags");
    let parts = flags
        .split(|c: char| c.is_whitespace() || c == ',' || c == '=')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let long = parts
        .iter()
        .find(|s| s.starts_with("--") && identifier(&s[2..]))
        .ok_or_else(|| invalid(format!("Invalid option flags: {flags}")))?;
    let mut v = json!({"long":long,"flags":flags,"description":text(o,"description")});
    if let Some(short) = parts
        .iter()
        .find(|s| s.starts_with('-') && !s.starts_with("--"))
    {
        v["short"] = json!(short)
    }
    if let Some(arg) = parts.iter().find(|s| s.starts_with(['<', '['])) {
        v["takesValue"] = json!(if arg.starts_with('<') {
            "required"
        } else {
            "optional"
        });
        let name = arg.trim_matches(['<', '>', '[', ']']);
        v["valueName"] = name.trim_end_matches("...").into();
        if name.ends_with("...") {
            v["variadic"] = true.into()
        }
    }
    for k in ["repeatable", "defaultValue"] {
        if let Some(x) = o.get(k) {
            v[k] = x.clone()
        }
    }
    Ok(v)
}
fn options(spec: &Value, key: &str) -> Result<Vec<Value>> {
    items(spec, key).iter().map(option).collect()
}
fn validate_options(spec: &Value, key: &str, label: &str, setup: bool) -> Result<()> {
    for opt in items(spec, key) {
        let flags = text(opt, "flags");
        let parsed = option(opt)
            .map_err(|_| plugin_error(format!("{label} has invalid option flags: {flags}")))?;
        let long = text(&parsed, "long");
        if matches!(long, "--profile" | "--json")
            || setup && matches!(long, "--read-only" | "--no-browser")
        {
            return Err(plugin_error(format!(
                "{label} redeclares host option: {flags}"
            )));
        }
    }
    Ok(())
}
pub(super) fn validate(p: &Value) -> Result<()> {
    let id = text(p, "id");
    if p["apiVersion"] != 1 {
        let version = p
            .get("apiVersion")
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_else(|| "undefined".into());
        let name = if id.is_empty() { "<unknown>" } else { id };
        return Err(plugin_error(format!(
            "Unsupported plugin API version for {name}: {version}"
        )));
    }
    if !identifier(id) {
        return Err(plugin_error(format!("Invalid service id: {id}")));
    }
    if "config daemon docs doctor key login logout mcp plugin profile reauth setup skill status update vault".split_whitespace().any(|k|k==id){
        return Err(plugin_error(format!("Service id is reserved by Agentio: {id}")))
    }
    let bad = |reason: &str| plugin_error(format!("Plugin {id} {reason}"));
    for (key, label) in [
        ("displayName", "display name"),
        ("description", "description"),
    ] {
        if text(p, key).trim().is_empty() {
            return Err(bad(&format!("has no {label}")));
        }
    }
    if !p["commands"].is_array() {
        return Err(bad("has no commands"));
    }
    let profile = &p["profile"];
    if !profile.is_null() {
        if profile.get("refresh").is_some()
            && (items(profile, "refresh").is_empty()
                || items(profile, "refresh")
                    .iter()
                    .any(|f| f.as_str().is_none_or(|s| s.trim().is_empty())))
        {
            return Err(plugin_error(format!(
                "Refreshable plugin {id} must declare secret fields"
            )));
        }
        if profile["setup"] != true || profile["validate"] != true {
            return Err(bad("has an invalid profile contract"));
        }
        validate_options(
            profile,
            "addOptions",
            &format!("Plugin {id} profile add"),
            true,
        )?;
    }
    let mut paths = HashSet::new();
    for cmd in items(p, "commands") {
        let path = text(cmd, "path");
        if path.trim().is_empty() {
            return Err(bad("has an empty command path"));
        }
        if !path.split_whitespace().all(identifier) {
            return Err(bad(&format!("has an invalid command path: {path}")));
        }
        if path.split_whitespace().next() == Some("profile") {
            return Err(bad("command path \"profile\" is reserved"));
        }
        if !paths.insert(path) {
            return Err(bad(&format!("has duplicate command path: {path}")));
        }
        let label = format!("Plugin {id} command {path}");
        let fail = |reason: &str| plugin_error(format!("{label} {reason}"));
        if text(cmd, "description").trim().is_empty() {
            return Err(fail("has no description"));
        }
        if items(cmd, "examples").is_empty() {
            return Err(fail("has no examples"));
        }
        if cmd["run"] != true {
            return Err(fail("has no handler"));
        }
        validate_options(cmd, "options", &label, false)?;
        let mut names = HashSet::new();
        let mut optional = false;
        for arg in items(cmd, "arguments") {
            let name = text(arg, "name");
            if !identifier(name) || !names.insert(name) {
                return Err(fail(&format!(
                    "has an invalid or duplicate argument: {name}"
                )));
            }
            if optional && arg["required"] == true {
                return Err(fail("has a required argument after an optional argument"));
            }
            optional |= arg["required"] != true;
        }
    }
    Ok(())
}
fn add(cat: &mut Value, id: &str, cmd: &Value, opts: Vec<Value>) {
    let path = format!("{} {}", id, text(cmd, "path"));
    let full = format!("agentio {path}");
    let syntax = items(cmd, "arguments");
    let args = syntax
        .iter()
        .map(|d| {
            let label = format!(
                "{}{}",
                text(d, "name"),
                if d["variadic"] == true { "..." } else { "" }
            );
            if d["required"] == true {
                format!("<{label}>")
            } else {
                format!("[{label}]")
            }
        })
        .collect::<Vec<_>>();
    let desc = text(cmd, "description");
    let mut help = format!(
        "Usage: {full} [options] {}\n\n{desc}\n\nOptions:\n",
        args.join(" ")
    );
    for o in &opts {
        help.push_str(&format!(
            "  {}  {}\n",
            text(o, "flags"),
            text(o, "description")
        ))
    }
    help.push_str("  -h, --help  display help for command\n");
    for e in items(cmd, "examples") {
        if let Some(s) = e.as_str() {
            help.push_str(&format!("\n  {s}\n"))
        }
    }
    cat["help"][&path] = json!(help);
    cat["syntax"][&full] = json!(syntax);
    cat["docs"]["commands"].as_array_mut().unwrap().push(json!({"command":full,"group":"service","description":desc,"arguments":args,"argumentDetails":syntax,"options":opts,"output":"text","examples":items(cmd,"examples")}));
}
pub(super) fn register(cat: &mut Value, p: &Value) -> Result<()> {
    let id = text(p, "id");
    let mut help = format!(
        "Usage: agentio {id} [options] [command]\n\n{}\n\nCommands:\n",
        text(p, "description")
    );
    let profile = &p["profile"];
    let prof = option(&json!({"flags":"--profile <name>","description":"Profile name"}))?;
    for cmd in items(p, "commands") {
        let mut opts = options(cmd, "options")?;
        if profile.is_object() {
            opts.push(prof.clone())
        }
        opts.push(option(
            &json!({"flags":"--json","description":"Output structured JSON"}),
        )?);
        add(cat, id, cmd, opts);
        help.push_str(&format!(
            "  {}  {}\n",
            text(cmd, "path"),
            text(cmd, "description")
        ))
    }
    if profile.is_object() {
        let mut opts = options(profile, "addOptions")?;
        opts.extend([prof, option(&json!({"flags":"--read-only"}))?]);
        if profile["browserSignIn"] == true {
            opts.push(option(&json!({"flags":"--no-browser"}))?)
        }
        add(
            cat,
            id,
            &json!({"description":format!("Add a new {} profile",text(p,"displayName")),"path":"profile add"}),
            opts,
        );
        for op in ["list", "remove", "rename", "update"] {
            let src = format!("agentio notes profile {op}");
            if let Some(mut cmd) = items(&cat["docs"], "commands")
                .iter()
                .find(|v| v["command"] == src)
                .cloned()
            {
                let dest = format!("agentio {id} profile {op}");
                cmd["command"] = json!(dest);
                cat["syntax"][&dest] = cat["syntax"][&src].clone();
                cat["docs"]["commands"].as_array_mut().unwrap().push(cmd);
                cat["help"][format!("{id} profile {op}")] =
                    json!(text(&cat["help"], &format!("notes profile {op}")).replace("notes", id))
            }
        }
        help.push_str("  profile  Manage profiles\n");
        cat["services"].as_array_mut().unwrap().push(json!(id))
    }
    cat["help"][id] = json!(help);
    Ok(())
}
