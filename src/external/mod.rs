use crate::{
    cli::*,
    google::{items, text},
    profiles, services,
    store::Store,
    vault,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
mod oauth;
mod schema;
fn ask(spec: &Value) -> Result<String> {
    let choices = items(spec, "choices");
    for c in choices {
        eprintln!("  {}  {}", text(c, "value"), text(c, "label"))
    }
    let mut s = prompt(text(spec, "label"), spec["kind"] == "secret")?;
    if s.is_empty() {
        s = text(spec, "default").to_owned()
    }
    if s.is_empty() {
        if spec["required"] == false {
            return Ok(s);
        }
        return Err(invalid("An answer is required"));
    }
    match text(spec, "kind") {
        "url" => return server_answer(text(spec, "label"), &s),
        "email" if !s.contains('@') => return Err(invalid("Invalid email")),
        "choice" if !choices.iter().any(|c| c["value"] == s) => {
            return Err(invalid("Invalid choice"));
        }
        "file" if !Path::new(&s).is_file() => return Err(invalid("File not found")),
        _ => {}
    }
    Ok(s)
}
fn invoke(path: &Path, mut input: Value) -> Result<Value> {
    input["path"] = json!(path);
    let mut child = Command::new("bun")
        .args(["-e", include_str!("host.mjs")])
        .env_remove("AGENTIO_TOKEN")
        .env_remove("AGENTIO_PASSPHRASE")
        .env_remove("AGENTIO_VAULT_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| config("External JavaScript and TypeScript plugins require Bun on PATH"))?;
    let result = (|| -> Result<Value> {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{input}")?;
        let mut pending = None;
        for line in BufReader::new(child.stdout.take().unwrap()).lines() {
            let v: Value =
                serde_json::from_str(&line?).map_err(|_| config("Invalid plugin response"))?;
            if let Some(spec) = v.get("oauthReserve") {
                if pending.is_some() || !matches!(text(&input, "action"), "setup" | "reauth") {
                    return Err(invalid("Unexpected OAuth setup request"));
                }
                let flow = oauth::Pending::reserve(spec)?;
                writeln!(stdin, "{}", json!({"redirectUri":flow.redirect}))?;
                pending = Some(flow);
                continue;
            }
            if let Some(auth) = v["oauthAuthorize"].as_str() {
                let flow = pending
                    .take()
                    .ok_or_else(|| invalid("OAuth callback was not reserved"))?;
                let answer = flow.finish(auth, input["options"]["noBrowser"] == true)?;
                writeln!(stdin, "{answer}")?;
                continue;
            }
            if let Some(spec) = v.get("ask") {
                writeln!(stdin, "{}", json!({"answer":ask(spec)?}))?;
                continue;
            }
            if let Some(err) = v["error"].as_str() {
                let code = match text(&v, "code") {
                    "INVALID_PARAMS" => "INVALID_PARAMS",
                    "AUTH_FAILED" => "AUTH_FAILED",
                    "NOT_FOUND" => "NOT_FOUND",
                    "NETWORK_ERROR" => "NETWORK_ERROR",
                    "PERMISSION_DENIED" => "PERMISSION_DENIED",
                    "RATE_LIMITED" => "RATE_LIMITED",
                    "CONFIG_ERROR" => "CONFIG_ERROR",
                    "AUTH_EXPIRED" => "AUTH_EXPIRED",
                    "TOKEN_EXPIRED" => "TOKEN_EXPIRED",
                    "PROFILE_NOT_FOUND" => "PROFILE_NOT_FOUND",
                    "READ_ONLY_PROFILE" => "READ_ONLY_PROFILE",
                    "PREMIUM_REQUIRED" => "PREMIUM_REQUIRED",
                    "NO_ACTIVE_DEVICE" => "NO_ACTIVE_DEVICE",
                    "QUOTA_EXCEEDED" => "QUOTA_EXCEEDED",
                    "API_ERROR" => "API_ERROR",
                    _ => "UNKNOWN_ERROR",
                };
                return Err(Error(
                    code,
                    format!(
                        "{err}{}",
                        v["suggestion"]
                            .as_str()
                            .map(|s| format!("\nSuggestion: {s}"))
                            .unwrap_or_default()
                    ),
                ));
            }
            return Ok(v["result"].clone());
        }
        Err(config("External plugin stopped without returning a result"))
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}
struct Plugin {
    file: PathBuf,
    spec: Value,
}
fn plugin_error(message: impl Into<String>) -> Error {
    Error("UNKNOWN_ERROR", message.into())
}
fn module(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("js" | "mjs" | "ts")
    )
}
fn load(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<Plugin>> {
    let mut files = vec![];
    for path in paths {
        let raw = path.to_string_lossy();
        if raw.trim().is_empty() {
            continue;
        }
        let path = crate::vault::resolve_path(raw.trim())?;
        if module(&path) {
            files.push(path);
            continue;
        }
        let entries = fs::read_dir(&path).map_err(|e| {
            let reason = match e.kind() {
                std::io::ErrorKind::NotFound => "ENOENT: no such file or directory",
                std::io::ErrorKind::NotADirectory => "ENOTDIR: not a directory",
                std::io::ErrorKind::PermissionDenied => "EACCES: permission denied",
                _ => return plugin_error(e.to_string()),
            };
            plugin_error(format!("{reason}, scandir '{}'", path.display()))
        })?;
        let mut dir = vec![];
        for entry in entries {
            let entry = entry?;
            let file = entry.path();
            if entry.file_type()?.is_file()
                && module(&file)
                && !file.to_string_lossy().ends_with(".d.ts")
            {
                dir.push(file)
            }
        }
        dir.sort();
        files.extend(dir)
    }
    let mut list = vec![];
    let mut ids = HashSet::new();
    for file in files {
        let spec = invoke(&file, json!({"action":"describe"}))?;
        schema::validate(&spec)?;
        let id = text(&spec, "id");
        if !ids.insert(id.to_owned()) {
            return Err(plugin_error(format!("Duplicate service id: {id}")));
        }
        list.push(Plugin { file, spec });
    }
    Ok(list)
}
pub fn verify(raw: &[String]) -> Result<()> {
    let list = load(raw.iter().flat_map(env::split_paths))?;
    if list.is_empty() {
        return Err(invalid("No plugin modules found"));
    }
    for p in list {
        println!(
            "{}\tAPI 1\t{} commands\tvalid",
            text(&p.spec, "id"),
            items(&p.spec, "commands").len()
        )
    }
    Ok(())
}
pub fn register(cat: &mut Value, raw: &[&str]) -> Result<bool> {
    if env::var("AGENTIO_SAFE_MODE").as_deref() == Ok("1") {
        return Ok(false);
    }
    let Some(paths) = env::var_os("AGENTIO_PLUGIN_PATHS") else {
        return Ok(false);
    };
    let mut found = false;
    let mut docs = vec![];
    let mut rows = vec![];
    let mut profiles = vec![];
    for p in load(env::split_paths(&paths))? {
        let id = text(&p.spec, "id");
        if cat["help"].get(id).is_some() {
            return Err(invalid(format!("Duplicate service id: {id}")));
        }
        schema::register(cat, &p.spec, &mut docs)?;
        rows.push((id.to_owned(), text(&p.spec, "description").to_owned()));
        if p.spec["profile"].is_object() {
            profiles.push(id.to_owned())
        }
        cat["external"][id] = json!({"file":p.file,"spec":p.spec});
        if raw.first() == Some(&id) {
            found = true
        }
    }
    crate::dynamic::install(cat, rows, &profiles, docs);
    Ok(found)
}
pub fn show_help(cat: &Value, args: &[&str]) -> Result<bool> {
    let mut path = args[0].to_owned();
    let mut rest = &args[1..];
    let mut explicit = false;
    while cat["syntax"].get(format!("agentio {path}")).is_none() {
        let Some((&word, tail)) = rest.split_first() else {
            if explicit {
                break;
            }
            eprint!("{}", text(&cat["help"], &path));
            return Err(Error("PARTIAL_FAILURE", String::new()));
        };
        rest = tail;
        if word == "help" {
            explicit = true;
            continue;
        }
        if word.starts_with('-') {
            return Ok(false);
        }
        let next = format!("{path} {word}");
        if cat["help"].get(&next).is_none() {
            let prefix = format!("{path} ");
            let names = cat["help"]
                .as_object()
                .unwrap()
                .keys()
                .filter_map(|s| s.strip_prefix(&prefix))
                .filter(|s| !s.contains(' '));
            return Err(unknown_command(word, names.chain(["help"])));
        }
        path = next;
    }
    if explicit {
        print!("{}", text(&cat["help"], &path))
    }
    Ok(explicit)
}
fn camel(k: &str) -> String {
    let mut segments = k.split('-');
    let mut out = segments.next().unwrap_or("").to_owned();
    for s in segments {
        if let Some(c) = s.chars().next() {
            out.push(c.to_ascii_uppercase());
            out.push_str(&s[1..])
        }
    }
    out
}
fn options(a: &Args, cat: &Value) -> Value {
    let path = format!("agentio {}", a.path.join(" "));
    let mut o = json!({});
    let Some(c) = items(&cat["docs"], "commands")
        .iter()
        .find(|c| c["command"] == path)
    else {
        return o;
    };
    let flags = items(c, "options");
    for flag in flags {
        let k = text(flag, "long").trim_start_matches('-');
        if let Some(name) = k.strip_prefix("no-") {
            if !flags.iter().any(|f| f["long"] == format!("--{name}")) {
                o[camel(name)] = true.into()
            }
        } else if flag["repeatable"] != true
            && let Some(v) = cat["pluginDefaults"][&path]
                .get(text(flag, "long"))
                .or_else(|| flag.get("defaultValue"))
        {
            o[camel(k)] = v.clone()
        }
    }
    for (name, bare) in &a.supplied {
        let Some(flag) = flags
            .iter()
            .find(|f| text(f, "long").trim_start_matches('-') == name)
        else {
            continue;
        };
        if let Some(key) = name.strip_prefix("no-") {
            o[camel(key)] = false.into();
            continue;
        }
        o[camel(name)] = if flag["repeatable"] == true || flag["variadic"] == true {
            json!(a.flags.get(name))
        } else if *bare {
            true.into()
        } else {
            json!(a.get(name))
        };
    }
    o
}
fn plugin<'a>(cat: &'a Value, id: &str) -> (&'a Path, &'a Value) {
    let p = &cat["external"][id];
    (Path::new(text(p, "file")), &p["spec"])
}
pub fn reauth(cat: &Value, id: &str, profile: &str, c: &Value, manual: bool) -> Result<Value> {
    let (path, _) = plugin(cat, id);
    let result = invoke(
        path,
        json!({"action":"reauth","credentials":c,"profile":profile,"options":{"noBrowser":manual}}),
    )?;
    if !result.is_object() {
        return Err(config("Invalid replacement credentials"));
    }
    Ok(result)
}
pub fn check(cat: &Value, id: &str, profile: &str, c: &Value) -> Result<Value> {
    let (path, _) = plugin(cat, id);
    invoke(
        path,
        json!({"action":"validate","credentials":c,"profile":profile}),
    )
}
pub fn refresh(
    cat: &Value,
    id: &str,
    c: &Value,
    policy: crate::lifecycle::Refresh,
) -> Result<Option<Value>> {
    let (path, spec) = plugin(cat, id);
    if !spec["profile"]["refresh"].is_array() {
        return Ok(None);
    }
    let result = invoke(
        path,
        json!({"action":"refresh","credentials":c,"buffer":policy.buffer_ms(),"force":policy==crate::lifecycle::Refresh::Forced}),
    )?;
    if result.is_null() {
        return Ok(None);
    }
    if !result.is_object() {
        return Err(config("Invalid refreshed credentials"));
    }
    Ok(Some(result))
}
pub fn setup(cat: &Value, id: &str, st: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    let (file, spec) = plugin(cat, id);
    if !spec["profile"].is_object() {
        return Err(invalid("This plugin does not use profiles"));
    }
    let mut opts = options(a, cat);
    opts["noBrowser"] = json!(a.has("no-browser"));
    let r = invoke(file, json!({"action":"setup","options":opts}))?;
    if !r["credentials"].is_object() {
        return Err(config("Invalid setup credentials"));
    }
    profiles::add(
        st,
        a,
        id,
        text(&r, "suggestedProfileName"),
        r["credentials"].clone(),
        r["info"].as_str(),
    )?;
    Ok(())
}
pub fn run(cat: &Value, home: PathBuf, a: &Args) -> Result<()> {
    let id = &a.path[0];
    if !cat["external"][id]["spec"]["profile"].is_object() {
        return prepare(cat, a)?.execute("", json!({}));
    }
    if let Some(hub) = crate::remote::Hub::from_home(&home)? {
        return hub.run(&home, cat, a);
    }
    if a.path[1] == "profile" {
        let mut st = Store::open(home, a)?;
        if a.path[2] == "add" {
            return setup(cat, id, &mut st, a);
        }
        return profiles::run(&mut st, a, id, &a.path[2], false);
    }
    let command = prepare(cat, a)?;
    let mut st = Store::open(home, a)?;
    let entry = profiles::resolve(&st.data, id, a)?;
    let profile = vault::name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    command.authorize(&profile, entry["readOnly"] == true, false)?;
    crate::lifecycle::update(&mut st, id, &profile, cat, crate::lifecycle::Refresh::Local)?;
    crate::usage::local(&st, id, &profile, a);
    let credentials = st.data["credentials"][id][&profile].clone();
    drop(st);
    command.execute(&profile, credentials)
}
pub struct Prepared<'a> {
    file: &'a Path,
    id: &'a str,
    op: String,
    write: bool,
    input: Value,
}
pub fn prepare<'a>(cat: &'a Value, a: &'a Args) -> Result<Prepared<'a>> {
    let id = &a.path[0];
    let (file, spec) = plugin(cat, id);
    let opts = options(a, cat);
    let cmd = items(spec, "commands")
        .iter()
        .find(|v| {
            text(v, "path")
                .split_whitespace()
                .eq(a.path[1..].iter().map(String::as_str))
        })
        .ok_or_else(|| invalid("Unknown plugin command"))?;
    let mut args = json!({});
    for (i, d) in items(cmd, "arguments").iter().enumerate() {
        if d["variadic"] == true {
            args[text(d, "name")] = json!(a.pos.get(i..).unwrap_or_default())
        } else if let Some(v) = a.pos.get(i) {
            args[text(d, "name")] = json!(v)
        }
    }
    let mut input = json!({"args":args,"options":opts});
    if matches!(text(cmd, "input"), "json" | "text") {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            let raw = services::input("-")?;
            if !raw.is_empty() {
                let raw = raw.trim();
                input["stdin"] = if cmd["input"] == "json" {
                    serde_json::from_str(raw).map_err(|e| {
                        invalid(format!(
                            "Invalid JSON on stdin: JSON Parse error: {}",
                            json_error(raw, &e)
                        ))
                    })?
                } else {
                    json!(raw)
                }
            }
        }
    }
    let op = text(cmd, "path").to_owned();
    Ok(Prepared {
        file,
        id,
        op,
        write: cmd["access"] == "write",
        input,
    })
}
impl Prepared<'_> {
    pub fn authorize(&self, profile: &str, read_only: bool, remote: bool) -> Result<()> {
        if self.write && read_only {
            return Err(crate::plugins::read_only_error(
                self.id, profile, &self.op, remote,
            ));
        }
        Ok(())
    }
    pub fn execute(self, profile: &str, credentials: Value) -> Result<()> {
        if !credentials.is_object() {
            return Err(config("Missing plugin credentials"));
        }
        let v = invoke(
            self.file,
            json!({"action":"run","command":self.op,"input":self.input,"profile":profile,"credentials":credentials}),
        )?;
        if let Some(x) = v["formatted"].as_str() {
            if !x.is_empty() {
                println!("{x}")
            }
        } else if let Some(x) = v.get("raw") {
            if self.input["options"]["json"] != true && x.is_string() {
                println!("{}", x.as_str().unwrap())
            } else {
                println!("{x:#}")
            }
        }
        Ok(())
    }
}
