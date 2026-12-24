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
        "url" => {
            if !s.contains("://") {
                s = format!("https://{s}")
            }
            crate::keys::origin(&s)?;
        }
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
                    _ => "API_ERROR",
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
fn load(paths: impl Iterator<Item = PathBuf>) -> Result<Vec<Plugin>> {
    let mut list = vec![];
    let mut ids = HashSet::new();
    for path in paths.filter(|p| !p.as_os_str().is_empty()) {
        let mut files = if path.is_file() {
            vec![path]
        } else {
            fs::read_dir(path)?
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .filter(|p| {
                    matches!(
                        p.extension().and_then(|s| s.to_str()),
                        Some("js" | "mjs" | "ts")
                    ) && !p.to_string_lossy().ends_with(".d.ts")
                })
                .collect::<Vec<_>>()
        };
        files.sort();
        for f in files {
            let file = fs::canonicalize(f)?;
            let spec = invoke(&file, json!({"action":"describe"}))?;
            schema::validate(&spec)?;
            let id = text(&spec, "id");
            if !ids.insert(id.to_owned()) {
                return Err(invalid(format!("Duplicate service id: {id}")));
            }
            list.push(Plugin { file, spec })
        }
    }
    Ok(list)
}
pub fn verify(raw: &[&str]) -> Result<()> {
    let list = load(raw.iter().map(PathBuf::from))?;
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
    for p in load(env::split_paths(&paths))? {
        let id = text(&p.spec, "id");
        if cat["help"].get(id).is_some() {
            return Err(invalid(format!("Duplicate service id: {id}")));
        }
        schema::register(cat, &p.spec)?;
        cat["external"][id] = json!({"file":p.file,"spec":p.spec});
        if raw.first() == Some(&id) {
            found = true
        }
    }
    Ok(found)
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
    if let Some(c) = items(&cat["docs"], "commands")
        .iter()
        .find(|c| c["command"] == path)
    {
        for flag in items(c, "options") {
            let k = text(flag, "long").trim_start_matches('-');
            let mut key = camel(k);
            if let Some(name) = k.strip_prefix("no-") {
                key = camel(name);
                o[key] = json!(!a.has(k));
                continue;
            }
            if let Some(vals) = a.flags.get(k) {
                o[key] = if flag["repeatable"] == true {
                    json!(vals)
                } else if flag["takesValue"].is_null() {
                    json!(true)
                } else {
                    json!(a.get(k))
                }
            } else if let Some(v) = flag.get("defaultValue") {
                o[key] = v.clone()
            }
        }
    }
    o
}
fn plugin<'a>(cat: &'a Value, id: &str) -> (&'a Path, &'a Value) {
    let p = &cat["external"][id];
    (Path::new(text(p, "file")), &p["spec"])
}
pub fn reauth(
    cat: &Value,
    id: &str,
    profile: &str,
    c: &Value,
    manual: bool,
) -> Result<Option<Value>> {
    let (path, spec) = plugin(cat, id);
    if spec["profile"]["reauth"] != true {
        return Ok(None);
    }
    let result = invoke(
        path,
        json!({"action":"reauth","credentials":c,"profile":profile,"options":{"noBrowser":manual}}),
    )?;
    if !result.is_object() {
        return Err(config("Invalid replacement credentials"));
    }
    Ok(Some(result))
}
pub fn check(cat: &Value, id: &str, profile: &str, c: &Value) -> Result<String> {
    let (path, _) = plugin(cat, id);
    let v = invoke(
        path,
        json!({"action":"validate","credentials":c,"profile":profile}),
    )?;
    if v["valid"] != true {
        return Err(config(text(&v, "error")));
    }
    Ok(text(&v, "info").into())
}
pub fn refresh(cat: &Value, id: &str, c: &Value, buffer: i64) -> Result<Option<Value>> {
    let (path, spec) = plugin(cat, id);
    if !spec["profile"]["refresh"].is_array() {
        return Ok(None);
    }
    let result = invoke(
        path,
        json!({"action":"refresh","credentials":c,"buffer":buffer}),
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
    )?;
    Ok(())
}
pub fn run(cat: &Value, home: PathBuf, a: &Args) -> Result<()> {
    let id = &a.path[0];
    if !cat["external"][id]["spec"]["profile"].is_object() {
        return execute(cat, a, "", json!({}), false);
    }
    if let Some(hub) = crate::remote::Hub::from_home(&home)? {
        return hub.run(&home, cat, a);
    }
    let mut st = Store::open(home, a)?;
    if a.path[1] == "profile" {
        if a.path[2] == "add" {
            return setup(cat, id, &mut st, a);
        }
        return profiles::run(&mut st, a, id, &a.path[2], false);
    }
    let entry = profiles::resolve(&st.data, id, a)?;
    let ro = entry["readOnly"] == true;
    let profile = vault::name(entry)
        .ok_or_else(|| config("Malformed profile"))?
        .to_owned();
    if let Some(fresh) = refresh(cat, id, &st.data["credentials"][id][&profile], 300000)? {
        st.data["credentials"][id][&profile] = fresh;
        st.save()?;
    }
    crate::usage::local(&st, id, &profile, a);
    let credentials = st.data["credentials"][id][&profile].clone();
    drop(st);
    execute(cat, a, &profile, credentials, ro)
}
pub fn execute(
    cat: &Value,
    a: &Args,
    profile: &str,
    credentials: Value,
    read_only: bool,
) -> Result<()> {
    let id = &a.path[0];
    let (file, spec) = plugin(cat, id);
    let op = a.path[1..].join(" ");
    let opts = options(a, cat);
    if !credentials.is_object() {
        return Err(config("Missing plugin credentials"));
    }
    let cmd = items(spec, "commands")
        .iter()
        .find(|v| v["path"] == op)
        .ok_or_else(|| invalid("Unknown plugin command"))?;
    if read_only && cmd["access"] == "write" {
        return Err(Error("PERMISSION_DENIED", "Profile is read-only".into()));
    }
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
            let raw = raw.trim_end();
            if !raw.is_empty() {
                input["stdin"] = if cmd["input"] == "json" {
                    serde_json::from_str(raw).map_err(|_| invalid("Invalid JSON on stdin"))?
                } else {
                    json!(raw)
                }
            }
        }
    }
    let v = invoke(
        file,
        json!({"action":"run","command":op,"input":input,"profile":profile,"credentials":credentials}),
    )?;
    if let Some(x) = v["formatted"].as_str() {
        if !x.is_empty() {
            println!("{x}")
        }
    } else if let Some(x) = v.get("raw") {
        if !a.has("json") && x.is_string() {
            println!("{}", x.as_str().unwrap())
        } else {
            println!("{x:#}")
        }
    }
    Ok(())
}
