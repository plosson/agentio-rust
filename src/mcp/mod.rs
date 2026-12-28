mod oauth;
pub use oauth::refresh;
mod backend;
pub use backend::Backend;
pub(crate) use backend::{RemoteCatalog, save_remote_definition};
mod definition;
pub use definition::parse_definition;
mod flags;
mod help;
mod registry;
pub(crate) use registry::check_commands;
pub use registry::register;
pub(crate) use registry::{available, registered};
mod transport;
use crate::{
    cli::*,
    google::{items, text},
    profiles,
    store::Store,
    vault,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
};
use transport::Transport;
pub fn command_name(s: &str) -> bool {
    (2..=32).contains(&s.len()) && crate::plugins::identifier(s)
}
fn validate_command(cmd: &str) -> Result<()> {
    if !command_name(cmd) {
        return Err(invalid(format!(
            "Command name must be lowercase letters, digits and dashes: {cmd}"
        )));
    }
    Ok(())
}
fn list_tools(client: &mut Transport<'_>) -> Result<(Vec<Value>, Option<Value>)> {
    let mut raw = vec![];
    let mut params = json!({});
    let mut ttl = None;
    for _ in 0..100 {
        let mut page = transport::require_result(
            client.request("tools/list", params.clone().into())?,
            "result.tools",
        )?
        .value;
        match page.get_mut("tools") {
            None | Some(Value::Null) => (),
            Some(Value::Array(tools)) => raw.append(tools),
            Some(Value::String(s)) => raw.extend(s.chars().map(|c| Value::String(c.to_string()))),
            _ => {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "Spread syntax requires ...iterable[Symbol.iterator] to be a function".into(),
                ));
            }
        }
        if page["ttlMs"].is_number() {
            ttl = Some(page["ttlMs"].clone())
        }
        let cursor = &page["nextCursor"];
        if !js_truthy(cursor) {
            break;
        }
        params["cursor"] = cursor.clone()
    }
    Ok((raw, ttl))
}
// Keep network discovery outside the vault lock. Build the final catalog
// against the revision that will be used for the conditional write.
struct Discovery {
    tools: Vec<Value>,
    ttl: Option<Value>,
    info: Value,
    version: String,
    modern: bool,
}
fn discover(url: &str, cred: &Value) -> Result<Discovery> {
    let mut client = Transport::connect(url, cred, &Value::Null)?;
    let (tools, ttl) = list_tools(&mut client)?;
    Ok(Discovery {
        tools,
        ttl,
        info: client.info.take(),
        version: std::mem::take(&mut client.version),
        modern: client.modern,
    })
}
// The hub and its clients must hash the same JSON.stringify bytes,
// including property enumeration order and decimal notation in schemas.
pub(crate) fn revision(value: &Value) -> String {
    format!("{:x}", Sha256::digest(js_json(value, false)))
}

fn catalog(
    cmd: &str,
    url: &str,
    discovery: Discovery,
    profile: &str,
    old: &Value,
    accept: bool,
) -> Result<Value> {
    let Discovery {
        tools: raw,
        ttl,
        info,
        version,
        modern,
    } = discovery;
    let raw = Value::Array(raw);
    let hash = revision(&raw);
    let previous = items(&old["catalog"], "tools")
        .iter()
        .map(|t| (text(t, "name"), t))
        .collect::<std::collections::HashMap<_, _>>();
    let mut tools = vec![];
    let mut used = HashSet::new();
    let mut suffixes = HashMap::new();
    for tool in raw.as_array().unwrap() {
        if tool.is_null() {
            return Err(js_missing_object(Some(tool), "entry.name"));
        }
        let name = text(tool, "name");
        if name.is_empty() {
            continue;
        }
        let mut base = flags::kebab(name);
        if matches!(
            base.as_str(),
            "profile" | "help" | "tools" | "refresh" | "call"
        ) {
            base.push_str("-tool")
        }
        let mut slug = base.clone();
        if !used.insert(slug.clone()) {
            let n = suffixes.entry(base.clone()).or_insert(2);
            loop {
                slug = format!("{base}-{n}");
                *n += 1;
                if used.insert(slug.clone()) {
                    break;
                }
            }
        }
        let read = tool["annotations"]["readOnlyHint"] == true;
        let before = previous.get(name);
        let mut entry = json!({"name":name,"slug":slug});
        if let Some(title) = tool["title"]
            .as_str()
            .or_else(|| tool["annotations"]["title"].as_str())
        {
            entry["title"] = title.into();
        }
        if tool["description"].is_string() {
            entry["description"] = tool["description"].clone();
        }
        entry["inputSchema"] = if tool["inputSchema"].is_null() {
            json!({"type":"object"})
        } else {
            tool["inputSchema"].clone()
        };
        if let Some(schema) = tool.get("outputSchema") {
            entry["outputSchema"] = schema.clone();
        }
        if !tool["annotations"].is_null() {
            entry["annotations"] = tool["annotations"].clone();
        }
        entry["access"] = if read { "read" } else { "write" }.into();
        if read
            && !accept
            && old.is_object()
            && before.is_none_or(|t| t["access"] != "read" || t["held"] == true)
        {
            entry["held"] = true.into()
        }
        tools.push(entry)
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let server = &info["serverInfo"];
    let display = old["displayName"]
        .as_str()
        .or(server["title"].as_str())
        .or(server["name"].as_str())
        .unwrap_or(cmd);
    let mut entry = json!({"v":1,"url":url,"displayName":display,"era":{"kind":if modern{"modern"}else{"legacy"},"protocolVersion":version,"checkedAt":now},"catalog":{"fetchedAt":now,"fromProfile":profile,"hash":hash}});
    if let Some(ttl) = ttl {
        entry["catalog"]["ttlMs"] = ttl;
    }
    if let Some(v) = info.get("instructions") {
        entry["catalog"]["instructions"] = v.clone()
    }
    entry["catalog"]["tools"] = Value::Array(tools);
    // A server's local catalog retains its original schemas and metadata.
    // The hub import schema is enforced at save_remote_definition and again
    // by the daemon. Command registration independently checks generated paths.
    Ok(entry)
}
fn add(store: &mut Backend, a: &Args, cmd: &str, url: &str) -> Result<()> {
    store.writable()?;
    let mut cred = json!({"v":1,"auth":"none","headers":{}});
    if let Some(headers) = a.flags.get("header") {
        for raw in headers {
            let (k, v) = raw
                .split_once(':')
                .filter(|(k, _)| !k.is_empty())
                .ok_or_else(|| invalid(format!(r#"Header must look like "Name: value": {raw}"#)))?;
            let k = k.trim_matches(js_space);
            if k.is_empty()
                || matches!(
                    k.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | "transfer-encoding"
                )
            {
                return Err(invalid("Invalid request header"));
            }
            cred["headers"][k] = v.trim_matches(js_space).into()
        }
        cred["auth"] = "headers".into()
    }
    if let Some(token) = a.get("bearer").filter(|s| !s.is_empty()) {
        cred["auth"] = "bearer".into();
        cred["bearerToken"] = token.into()
    }
    if let Some(tools) = a.flags.get("allow-tool") {
        cred["allowTools"] = json!(tools)
    }
    let replacing = a
        .get("profile")
        .filter(|name| !name.is_empty())
        .map(|name| (name, store.data()["credentials"][cmd][name].clone()));
    let discovered = store.outside_lock(cmd, || {
        authorize(url, a, &mut cred, &Value::Null)?;
        discover(url, &cred)
    })?;
    let previous = store.current_definition(cmd, url)?;
    let entry = catalog(
        cmd,
        url,
        discovered,
        a.get("profile").unwrap_or("default"),
        &previous,
        true,
    )?;
    if let Some((name, old)) = replacing
        && store.data()["credentials"][cmd][name] != old
    {
        return Err(config("Profile changed during sign-in, try again"));
    }
    let tools = items(&entry["catalog"], "tools");
    let reads = tools.iter().filter(|t| readable(t, &cred)).count();
    let info = format!(
        "{}: {} tools ({reads} read), {} protocol {}, auth {}",
        text(&entry, "displayName"),
        tools.len(),
        text(&entry["era"], "kind"),
        text(&entry["era"], "protocolVersion"),
        text(&cred, "auth")
    );
    store.define(cmd, entry)?;
    profiles::SetupResult::new("default", cred, Some(&info)).save(store, cmd, a)
}
pub fn add_profile(store: &mut Backend, a: &Args, cmd: &str) -> Result<()> {
    let url = text(&store.data()["config"]["mcp"][cmd], "url").to_owned();
    if url.is_empty() {
        return Err(config("Missing MCP server URL"));
    }
    add(store, a, cmd, &url)
}
pub fn manage(store: &mut Backend, a: &Args, cat: &Value) -> Result<()> {
    let defs = &store.data()["config"]["mcp"];
    if a.path[1] == "list" {
        let mut rows = vec![];
        for (cmd, def) in defs.as_object().into_iter().flatten() {
            // Inventory reads the stored shape directly. Optional metadata
            // may be absent, but a missing tool list is not an empty catalog.
            if def.is_null() {
                return Err(js_missing_object(Some(def), "entry.url"));
            }
            let catalog = def.get("catalog");
            let catalog = catalog
                .filter(|v| !v.is_null())
                .ok_or_else(|| js_missing_object(catalog, "entry.catalog.tools"))?;
            let tools = catalog.get("tools");
            let tools = tools
                .filter(|v| !v.is_null())
                .ok_or_else(|| js_missing_object(tools, "entry.catalog.tools.length"))?;
            let mut row = json!({"cmd":cmd});
            for (key, field) in [("url", "url"), ("displayName", "name")] {
                if let Some(value) = def.get(key) {
                    row[field] = value.clone();
                }
            }
            let era = &def["era"];
            if js_truthy(era) {
                row["protocol"] = format!(
                    "{} {}",
                    interpolate_field(era, "kind")?,
                    interpolate_field(era, "protocolVersion")?
                )
                .into();
            }
            match tools {
                Value::Array(values) => row["tools"] = values.len().into(),
                Value::String(value) => row["tools"] = value.encode_utf16().count().into(),
                _ => {
                    if let Some(length) = tools.get("length") {
                        row["tools"] = length.clone();
                    }
                }
            }
            row["profiles"] = items(&store.data()["config"]["profiles"], cmd).len().into();
            if let Some(fetched) = catalog.get("fetchedAt") {
                row["fetchedAt"] = fetched.clone();
            }
            rows.push(row);
        }
        if a.has("json") {
            println!("{}", js_json(&Value::Array(rows), true))
        } else if rows.is_empty() {
            println!("No MCP commands. Add one: agentio mcp add <cmd> <url>")
        } else {
            for r in rows {
                let command = text(&r, "cmd");
                let tools = interpolate_field(&r, "tools")?;
                let trailing = 16usize.saturating_sub(command.encode_utf16().count());
                let leading = 4usize.saturating_sub(tools.encode_utf16().count());
                println!(
                    "{command}{}{tools} tools  {} profile(s)  {}",
                    " ".repeat(trailing + leading),
                    r["profiles"],
                    interpolate_field(&r, "url")?
                )
            }
        }
        return Ok(());
    }
    let cmd = a.arg(0)?;
    if a.path[1] == "remove" {
        if matches!(store, Backend::Local(_)) && defs.get(cmd).is_none() {
            return Err(Error("NOT_FOUND", format!("No MCP command {cmd}")));
        }
        if matches!(store, Backend::Local(_))
            && !items(&store.data()["config"]["profiles"], cmd).is_empty()
        {
            return Err(invalid(format!(
                "{cmd} still has profiles\nSuggestion: Remove them first: agentio {cmd} profile remove --profile <name>"
            )));
        }
        store.remove(cmd)?;
        println!("Removed {cmd}");
        return Ok(());
    }
    validate_command(cmd)?;
    if defs.get(cmd).is_some() {
        return Err(invalid(format!(
            "{cmd} already exists\nSuggestion: Add a profile to it: agentio {cmd} profile add --profile <name>"
        )));
    }
    if cat["help"].get(cmd).is_some() {
        return Err(invalid(format!(
            "\"{cmd}\" is already an agentio command\nSuggestion: Pick another name"
        )));
    }

    let url = a.arg(1)?;
    transport::validate_url(url)?;
    add(store, a, cmd, url)?;
    println!("Try: agentio {cmd} tools");
    Ok(())
}
// Imported definitions require a boolean hold, but older stored catalogs
// can contain other JSON values. Apply the same rule as the browser.
pub(crate) fn catalog_readable(tool: &Value) -> bool {
    tool["access"] == "read" && !js_truthy(&tool["held"])
}

fn readable(tool: &Value, c: &Value) -> bool {
    catalog_readable(tool)
        || items(c, "allowTools")
            .iter()
            .any(|n| n == &tool["name"] || n == &tool["slug"])
}
#[test]
fn catalog_holds_and_profile_exceptions() {
    for marker in [json!(true), json!(1), json!("held"), json!([]), json!({})] {
        let tool = json!({"name":"getNote","slug":"get-note","access":"read","held":marker});
        assert!(!readable(&tool, &Value::Null));
        for name in ["get-note", "getNote"] {
            assert!(readable(&tool, &json!({"allowTools":[name]})));
        }
    }
    for marker in [json!(false), json!(0), json!(""), Value::Null] {
        assert!(catalog_readable(&json!({"access":"read","held":marker})));
        assert!(!catalog_readable(&json!({"access":"write","held":marker})));
    }
}

// Format only when the caller needs text. JSON and raw output can carry
// content that cannot be converted to a string.
fn render(doc: &JsonDocument) -> Result<String> {
    let v = &doc.value;
    let parts = match &v["content"] {
        Value::Array(values) => values.as_slice(),
        Value::Null => &[],
        Value::String(s) if s.is_empty() => &[],
        // JS iterates a string by code point. Each character lacks a type.
        Value::String(s) => {
            let mut out = "[undefined]\n".repeat(doc.display(s).chars().count());
            out.pop();
            return Ok(out);
        }
        other => return Err(js_not_iterable(other)),
    };
    if parts.is_empty()
        && let Some(data) = v.get("structuredContent")
    {
        return Ok(doc.render_part(data, true));
    }
    let mut out = String::new();
    for (index, item) in parts.iter().enumerate() {
        if item.is_null() {
            return Err(js_missing_object(Some(item), "item.type"));
        }
        if index != 0 {
            out.push('\n');
        }
        match text(item, "type") {
            "text" => out.push_str(&interpolate_field(item, "text")?),
            "resource_link" => out.push_str(&interpolate_field(item, "uri")?),
            "resource" => {
                if let Some(resource) = item.get("resource") {
                    out.push_str(&doc.render_part(resource, false));
                }
            }
            _ => {
                out.push('[');
                out.push_str(&interpolate_field(item, "type")?);
                if js_truthy(&item["mimeType"]) {
                    out.push(' ');
                    out.push_str(&interpolate_field(item, "mimeType")?);
                }
                out.push(']');
            }
        }
    }
    Ok(doc.display(&out))
}
fn diff(old: &[Value], next: &[Value]) -> Value {
    let mut d = json!({"tools":next.len(),"added":[],"removed":[],"changed":[],"held":[]});
    // Index by exact server name, taking the last occurrence for duplicates.
    // Iterate the original slices for stable output and duplicate rows.
    let before: HashMap<_, _> = old.iter().map(|t| (text(t, "name"), t)).collect();
    let after: HashSet<_> = next.iter().map(|t| text(t, "name")).collect();
    for t in next {
        let name = &t["name"];
        match before.get(text(t, "name")) {
            None => d["added"].as_array_mut().unwrap().push(name.clone()),
            Some(prev)
                if ["inputSchema", "annotations", "description"]
                    .iter()
                    .any(|k| js_json(&prev[*k], false) != js_json(&t[*k], false)) =>
            {
                d["changed"].as_array_mut().unwrap().push(name.clone())
            }
            _ => (),
        }
        if t["held"] == true {
            d["held"].as_array_mut().unwrap().push(name.clone())
        }
    }
    for t in old {
        if !after.contains(text(t, "name")) {
            d["removed"].as_array_mut().unwrap().push(t["name"].clone())
        }
    }
    d
}
pub fn dynamic(store: Backend, cat: &Value, cmd: &str, raw: &[&str]) -> Result<()> {
    let definition = store.data()["config"]["mcp"][cmd].clone();
    let def = &definition;
    if !registered(cmd, def, cat) {
        return crate::cli::routing::root(cat, raw).map(|_| ());
    }
    let tools = items(&def["catalog"], "tools");
    let ops = tools
        .iter()
        .map(|t| text(t, "slug"))
        .chain(["call", "tools", "refresh", "profile"]);
    let actions = ["list", "add", "remove", "rename", "update"];
    let mut args = raw.to_vec();
    routing::forward_literals(&mut args, |parents, child| match parents {
        [] => child == cmd,
        [_] => ops.clone().any(|op| op == child),
        [_, "profile"] => actions.contains(&child),
        _ => false,
    });
    let raw = args.as_slice();
    if !raw.get(1).is_some_and(|op| ops.clone().any(|s| s == *op)) {
        return routing::group(cmd, &raw[1..], false, ops, |child| {
            Ok(help::command(cmd, def, cat, child.as_slice())?.help)
        })
        .map(|_| ());
    }
    if raw[1] == "profile" && !raw.get(2).is_some_and(|op| actions.contains(op)) {
        return routing::group("profile", &raw[2..], false, actions, |child| {
            let mut path = vec!["profile"];
            path.extend(child);
            Ok(help::command(cmd, def, cat, &path)?.help)
        })
        .map(|_| ());
    }
    match execute(store, cat, raw, def) {
        Err(Error("CLI_HELP", _)) => {
            let depth = if raw[1] == "profile" { 3 } else { 2 };
            crate::cli::streams::help(&help::command(cmd, def, cat, &raw[1..depth])?.help);
            Ok(())
        }
        result => result,
    }
}
fn execute(mut store: Backend, cat: &Value, raw: &[&str], def: &Value) -> Result<()> {
    let (cmd, op) = (raw[0], raw[1]);
    let tools = items(&def["catalog"], "tools");
    let url = text(def, "url");
    if op == "profile" {
        let action = &raw[2];
        if *action == "add" {
            let url = url.to_owned();
            let mut v = vec!["mcp", "add", cmd, url.as_str()];
            v.extend_from_slice(&raw[3..]);
            let args = Args::parse(cat, &v)?;
            crate::update::maybe(&[cmd, "profile", "add"]);
            return add(&mut store, &args, cmd, &url);
        }
        let mut v = raw.to_vec();
        v[0] = "secrets";
        let mut a = Args::parse(cat, &v)?;
        a.path[0] = cmd.into();
        crate::update::maybe(&a.path);
        return match store {
            Backend::Local(st) => profiles::run(st, &a, cmd, action, false),
            Backend::Hub { hub, home, .. } => {
                crate::remote::check_command(&a.path, Ok(Some(&hub)))?;
                hub.run(home, cat, &a)
            }
        };
    }
    let tool = tools
        .iter()
        .find(|t| t["slug"] == op)
        .unwrap_or(&Value::Null);
    let bindings = flags::bindings(tool);
    let spec = help::command(cmd, def, cat, &[op])?;
    let (a, args) = match &store {
        Backend::Hub { hub, .. } => flags::parse(spec.metadata, raw, Some(hub))?,
        Backend::Local(_) if matches!(op, "tools" | "refresh") => {
            flags::parse(spec.metadata, raw, None)?
        }
        Backend::Local(_) => store.outside_lock(cmd, || flags::parse(spec.metadata, raw, None))?,
    };
    let entry = profiles::resolve(store.data(), cmd, &a)?.clone();
    let profile = vault::name(&entry).ok_or_else(|| config("Malformed MCP profile"))?;
    if op == "refresh" {
        store.writable()?;
    }
    let (credentials, read_only) = store.creds(cmd, profile, &a)?;
    let cred = &credentials;
    if op == "tools" {
        let mut rows = vec![];
        for t in tools {
            let access = if readable(t, cred) { "read" } else { "write" };
            let held = js_truthy(&t["held"]);
            let marker = t
                .get("held")
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or(Value::Bool(false));
            let mut row =
                json!({"name":t["name"],"command":t["slug"],"access":access,"held":marker});
            if let Some(desc) = t["description"].as_str() {
                row["description"] = desc.split('\n').next().unwrap_or("").into()
            }
            if !a.has("json") {
                println!(
                    "{:<28}{:<5} {}",
                    text(t, "slug"),
                    if held { "held" } else { access },
                    text(&row, "description")
                )
            }
            rows.push(row)
        }
        if a.has("json") {
            println!("{:#}", json!(rows))
        }
        return Ok(());
    }
    if op == "refresh" {
        let discovered = store.outside_lock(cmd, || discover(url, cred))?;
        let current = store.current_definition(cmd, url)?;
        let next = catalog(
            cmd,
            url,
            discovered,
            profile,
            &current,
            a.has("accept-changes"),
        )?;
        if let Backend::Local(st) = &store {
            crate::lifecycle::ensure_current(&st.data, cmd, profile, cred, def)?;
        }
        let delta = diff(
            items(&current["catalog"], "tools"),
            items(&next["catalog"], "tools"),
        );
        store.define(cmd, next)?;
        if let Backend::Local(st) = store {
            st.save()?;
        }
        if a.has("json") {
            println!("{delta:#}")
        } else {
            println!("{} tools", delta["tools"]);
            for k in ["added", "removed", "changed", "held"] {
                let values = items(&delta, k);
                if !values.is_empty() {
                    println!(
                        "{}: {}",
                        if k == "held" {
                            "held as write until --accept-changes"
                        } else {
                            k
                        },
                        values
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
        }
        return Ok(());
    }
    let name = if op == "call" { a.arg(0)? } else { op };
    let tool = tools
        .iter()
        .find(|v| v["slug"] == name || (op == "call" && v["name"] == name))
        .ok_or_else(|| {
            Error(
                "NOT_FOUND",
                format!("Unknown tool {name}\nSuggestion: Run: agentio {cmd} refresh"),
            )
        })?;
    if (read_only || entry["readOnly"] == true) && !readable(tool, cred) {
        let op = if op == "call" {
            format!("call {name}")
        } else {
            op.into()
        };
        return Err(crate::plugins::read_only_error(
            cmd,
            profile,
            &op,
            matches!(store, Backend::Hub { .. }),
        ));
    }
    if let Backend::Local(st) = store {
        st.release();
    }
    let args = flags::arguments(&a, &bindings, args)?;
    let suggest = |e: Error| match e {
        Error(code @ ("AUTH_EXPIRED" | "PERMISSION_DENIED"), msg) => Error(
            code,
            format!("{msg}\nSuggestion: Run: agentio profile reauth {cmd}"),
        ),
        e => e,
    };
    let mut client = Transport::connect(url, cred, &def["era"]).map_err(suggest)?;
    let name = args.literal(&tool["name"]);
    let params = args.map(|arguments| json!({"name":name,"arguments":arguments}));
    let doc = client.request("tools/call", params).map_err(suggest)?;
    let doc = transport::require_result(doc, "result.isError")?;
    let result = &doc.value;
    if js_truthy(&result["isError"]) {
        let msg = render(&doc)?;
        return Err(Error(
            "API_ERROR",
            if msg.is_empty() {
                format!("Tool {} failed", text(tool, "name"))
            } else {
                msg
            },
        ));
    }
    if a.has("raw") && a.has("json") {
        println!("{}", doc.wrap("__raw").render(true))
    } else if a.has("raw") {
        println!("{}", doc.render(true))
    } else if a.has("json") {
        println!(
            "{}",
            doc.render_part(
                result
                    .get("structuredContent")
                    .filter(|v| !v.is_null())
                    .unwrap_or(result),
                true
            )
        )
    } else if let Some(raw) = result.get("__raw") {
        println!("{}", doc.render_part(raw, true));
    } else {
        let msg = render(&doc)?;
        if !msg.is_empty() {
            println!("{msg}")
        }
    }
    Ok(())
}

fn authorize(url: &str, a: &Args, cred: &mut Value, existing: &Value) -> Result<()> {
    if cred["auth"] != "bearer" {
        let mut probe = cred.clone();
        probe["_probe"] = true.into();
        match Transport::connect(url, &probe, &Value::Null) {
            Err(Error("MCP_CHALLENGE", header)) => {
                eprintln!("The server asks for authorization; starting OAuth sign-in.");
                oauth::signin(url, a, cred, &header, existing)?
            }
            Err(e) => return Err(e),
            Ok(_) => (),
        }
    }
    Ok(())
}
// Registered local commands can predate the current wire schema. Connecting
// checks the endpoint independently of the schema for hub imports.
pub fn validate(def: &Value, c: &Value) -> Result<String> {
    let mut client = Transport::connect(text(def, "url"), c, &def["era"])?;
    let (tools, _) = list_tools(&mut client)?;
    Ok(format!("{} tools", tools.len()))
}
pub fn renew(
    cmd: &str,
    profile: &str,
    def: &Value,
    c: &Value,
    a: &Args,
) -> Result<profiles::RenewedProfile> {
    let mut next = json!({"v":1,"auth":"none","headers":{}});
    if c["headers"].is_object() {
        next["headers"] = c["headers"].clone();
    }
    if next["headers"].as_object().is_some_and(|o| !o.is_empty()) {
        next["auth"] = "headers".into();
    }
    if c["allowTools"].is_array() {
        next["allowTools"] = c["allowTools"].clone();
    }
    authorize(text(def, "url"), a, &mut next, c)?;
    let url = text(def, "url");
    let entry = catalog(cmd, url, discover(url, &next)?, profile, def, true)?;
    Ok(profiles::RenewedProfile {
        credentials: next,
        definition: Some(entry),
    })
}
