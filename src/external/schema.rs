use super::*;
use crate::dynamic::{self, Rows};
pub(super) fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split(js_space).filter(|s| !s.is_empty())
}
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
        .find(|s| {
            s.strip_prefix("--")
                .is_some_and(|name| name.as_bytes().first().is_some_and(u8::is_ascii_lowercase))
        })
        .ok_or_else(|| invalid(format!("Invalid option flags: {flags}")))?;
    let mut v = json!({"flags":flags,"description":text(o,"description")});
    if o["repeatable"] != true
        && let Some(val) = o.get("defaultValue")
    {
        v["defaultValue"] = val.clone()
    }
    v["long"] = json!(long);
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
    if o["repeatable"] == true && v["variadic"] != true {
        v["repeatable"] = true.into()
    }
    if long.starts_with("--no-") {
        v["negates"] = true.into()
    }
    Ok(v)
}
fn options(spec: &Value, key: &str) -> Result<Vec<Value>> {
    items(spec, key).iter().map(option).collect()
}
fn validate_options(spec: &Value, key: &str, label: &str, setup: bool) -> Result<()> {
    for opt in items(spec, key) {
        let flags = text(opt, "flags");
        // The SDK validates a long flag prefix and checks every alias.
        // Commander parses the value syntax later during registration.
        let words = flags.split([',', ' ']);
        if !words.clone().any(|word| {
            word.strip_prefix("--")
                .is_some_and(|name| name.as_bytes().first().is_some_and(u8::is_ascii_lowercase))
        }) {
            return Err(plugin_error(format!(
                "{label} has invalid option flags: {}",
                js_field(opt, "flags")
            )));
        }
        if words
            .map(|w| w.split('=').next().unwrap_or_default())
            .any(|long| {
                matches!(long, "--profile" | "--json")
                    || setup && matches!(long, "--read-only" | "--no-browser")
            })
        {
            return Err(plugin_error(format!(
                "{label} redeclares host option: {flags}"
            )));
        }
    }
    Ok(())
}
pub(super) fn validate(p: &Value, ids: &mut HashSet<String>) -> Result<()> {
    let id = text(p, "id");
    if p["apiVersion"] != 1 {
        let version = js_field(p, "apiVersion");
        let name = if id.is_empty() { "<unknown>" } else { id };
        return Err(plugin_error(format!(
            "Unsupported plugin API version for {name}: {version}"
        )));
    }
    if !identifier(id) {
        return Err(plugin_error(format!(
            "Invalid service id: {}",
            js_field(p, "id")
        )));
    }
    if crate::plugins::reserved(id) {
        return Err(plugin_error(format!(
            "Service id is reserved by Agentio: {id}"
        )));
    }
    if !ids.insert(id.to_owned()) {
        return Err(plugin_error(format!("Duplicate service id: {id}")));
    }
    let bad = |reason: &str| plugin_error(format!("Plugin {id} {reason}"));
    for (key, label) in [
        ("displayName", "display name"),
        ("description", "description"),
    ] {
        if p[key].is_null() {
            return Err(plugin_error(format!(
                "{} is not an object (evaluating 'plugin.{key}.trim')",
                js_field(p, key)
            )));
        }
        if text(p, key).trim_matches(js_space).is_empty() {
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
                || items(profile, "refresh").iter().any(|f| {
                    f.as_str()
                        .is_none_or(|s| s.trim_matches(js_space).is_empty())
                }))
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
        if path.trim_matches(js_space).is_empty() {
            return Err(bad("has an empty command path"));
        }
        if !segments(path).all(identifier) {
            return Err(bad(&format!("has an invalid command path: {path}")));
        }
        if segments(path).next() == Some("profile") {
            return Err(bad("command path \"profile\" is reserved"));
        }
        if !paths.insert(path) {
            return Err(bad(&format!("has duplicate command path: {path}")));
        }
        let label = format!("Plugin {id} command {path}");
        let fail = |reason: &str| plugin_error(format!("{label} {reason}"));
        if text(cmd, "description").trim_matches(js_space).is_empty() {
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

// Keep declaration order among siblings while visiting nested groups depth first.
#[derive(Default)]
struct Node<'a> {
    children: Vec<(&'a str, Node<'a>)>,
    spec: Option<&'a Value>,
}
impl<'a> Node<'a> {
    fn insert(&mut self, cmd: &'a Value) {
        let mut node = self;
        for word in segments(text(cmd, "path")) {
            let index = node
                .children
                .iter()
                .position(|(name, _)| *name == word)
                .unwrap_or_else(|| {
                    node.children.push((word, Node::default()));
                    node.children.len() - 1
                });
            node = &mut node.children[index].1;
        }
        node.spec = Some(cmd)
    }
    fn rows(&self) -> Rows {
        self.children
            .iter()
            .map(|(name, child)| {
                let mut label = name.to_string();
                let Some(cmd) = child.spec else {
                    return (label, String::new());
                };
                label.push_str(" [options]");
                for arg in items(cmd, "arguments") {
                    label.push(' ');
                    label.push_str(&syntax(arg))
                }
                (label, text(cmd, "description").into())
            })
            .collect()
    }
    fn render(&self, cat: &mut Value, docs: &mut Vec<Value>, path: &str, p: &Value) -> Result<()> {
        let root = !path.contains(' ');
        let profile = p["profile"].is_object();
        let mut rows = self.rows();
        if root && profile {
            rows.push((
                "profile".into(),
                format!("Manage {} profiles", text(p, "displayName")),
            ));
        }
        let full = format!("agentio {path}");
        let mut metadata =
            json!({"command":full,"description":if root{text(p,"description")}else{""}});
        let mut examples = vec![];
        if let Some(cmd) = self.spec {
            let mut opts = options(cmd, "options")?;
            if profile {
                opts.push(option(&json!({"flags":"--profile <name>","description":"Profile name (optional if only one profile exists)"}))?)
            }
            opts.push(option(
                &json!({"flags":"--json","description":"Output structured JSON"}),
            )?);
            let args = items(cmd, "arguments");
            let details=args.iter().map(|arg|{
                let mut d=json!({"name":arg["name"],"description":text(arg,"description"),"required":arg["required"]==true});
                if arg["variadic"]==true{d["variadic"]=true.into()}
                d
            }).collect::<Vec<_>>();
            metadata = json!({"command":full,"description":text(cmd,"description"),"group":"service","output":"text",
                "arguments":args.iter().map(syntax).collect::<Vec<_>>(),"argumentDetails":details,"options":opts});
            examples = items(cmd, "examples")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        let page = dynamic::page(metadata, rows, examples);
        cat["help"][path] = page.help.into();
        if self.spec.is_some() {
            cat["examples"][&full] = page.examples.into();
            cat["syntax"][&full] = page.metadata["argumentDetails"].clone();
            docs.push(reference(cat, page.metadata));
        }
        for (name, child) in &self.children {
            child.render(cat, docs, &format!("{path} {name}"), p)?
        }
        Ok(())
    }
}
// Keep boolean and empty defaults intact for command execution. The docs
// contract represents nonempty defaults as text and omits the others.
fn reference(cat: &mut Value, mut meta: Value) -> Value {
    let path = text(&meta, "command").to_owned();
    for opt in meta["options"].as_array_mut().unwrap() {
        if let Some(value) = opt.get("defaultValue") {
            cat["pluginDefaults"][&path][text(opt, "long")] = value.clone();
            if value == "" {
                opt.as_object_mut().unwrap().shift_remove("defaultValue");
            } else if !value.is_string() {
                opt["defaultValue"] = value.to_string().into();
            }
        }
    }
    meta
}
fn syntax(arg: &Value) -> String {
    let mut name = text(arg, "name").to_owned();
    if arg["variadic"] == true {
        name.push_str("...")
    }
    if arg["required"] == true {
        format!("<{name}>")
    } else {
        format!("[{name}]")
    }
}

pub(super) fn register(cat: &mut Value, p: &Value, docs: &mut Vec<Value>) -> Result<()> {
    let id = text(p, "id");
    let title = text(p, "displayName");
    let mut root = Node::default();
    for cmd in items(p, "commands") {
        root.insert(cmd)
    }
    root.render(cat, docs, id, p)?;
    cat["plugins"][id] = json!({"title":title,"description":p["description"]});
    let profile = &p["profile"];
    if profile.is_object() {
        cat["help"][format!("{id} profile")] = dynamic::profile_group(id, title).help.into();
        for action in ["list", "update", "rename", "remove"] {
            let page = dynamic::profile_command(cat, id, title, action)?;
            let path = format!("{id} profile {action}");
            cat["help"][&path] = page.help.into();
            cat["syntax"][format!("agentio {path}")] = json!([]);
            docs.push(reference(cat, page.metadata));
        }
        let mut opts = vec![
            option(&json!({"flags":"--profile <name>","description":"Profile name"}))?,
            option(
                &json!({"flags":"--read-only","description":"Create as read-only profile (blocks write operations)"}),
            )?,
        ];
        if profile["browserSignIn"] == true {
            opts.push(option(&json!({"flags":"--no-browser","description":"Print the sign-in URL and paste the redirect back, without opening a browser"}))?)
        }
        opts.extend(options(profile, "addOptions")?);
        let path = format!("{id} profile add");
        let full = format!("agentio {path}");
        let page = dynamic::page(
            json!({"command":full,"description":format!("Add a new {title} profile"),
            "group":"profile","output":"text","arguments":[],"argumentDetails":[],"options":opts}),
            vec![],
            vec![],
        );
        cat["help"][&path] = page.help.into();
        cat["syntax"][&full] = json!([]);
        docs.push(reference(cat, page.metadata));
    }
    Ok(())
}
