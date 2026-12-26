use crate::{
    cli::*,
    google::{items, text},
    profiles,
    store::Store,
    vault,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::{io::OwnedFd, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
mod oauth;
mod schema;
mod setup;
pub use setup::setup;
fn exception(v: &Value) -> Option<Error> {
    let err = v["error"].as_str()?;
    if v["thrownValue"] == true {
        return Some(Error("PLUGIN_THROWN_VALUE", err.into()));
    }
    let code = match text(v, "code") {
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
        "VAULT_LOCKED" => "VAULT_LOCKED",
        "VAULT_NOT_CONFIGURED" => "VAULT_NOT_CONFIGURED",
        "VAULT_CORRUPT" => "VAULT_CORRUPT",
        _ => "UNKNOWN_ERROR",
    };
    Some(Error(
        code,
        format!(
            "{err}{}",
            v["suggestion"]
                .as_str()
                .map(|s| format!("\nSuggestion: {s}"))
                .unwrap_or_default()
        ),
    ))
}
// A CLI invocation, status report or keepalive pass owns one lazy host.
// Its sequential workers can move between threads without re-importing the
// plugin between hooks. Independent operations never wait on this lock.
#[derive(Clone, Default)]
pub(crate) struct Runtime {
    host: std::sync::Arc<std::sync::Mutex<Option<Host>>>,
    redirect_logs: bool,
}
thread_local! {
    static RUNTIME: std::cell::RefCell<Runtime> = Default::default();
}

pub struct Session;
impl Session {
    // Set the policy before a worker imports its first module. A replacement
    // host after a transport failure must inherit the same output policy.
    pub(crate) fn worker(mut runtime: Runtime, json: bool) -> Self {
        runtime.redirect_logs = json;
        RUNTIME.set(runtime);
        Self
    }
    pub fn redirect_logs(&self) {
        RUNTIME.with_borrow_mut(|runtime| runtime.redirect_logs = true);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        RUNTIME.with_borrow_mut(|runtime| *runtime = Runtime::default());
    }
}

struct Host {
    child: std::process::Child,
    channel: BufReader<UnixStream>,
}
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Host {
    fn start() -> Result<Self> {
        // fd 0 carries the private duplex protocol. A hook's stdout and
        // stderr stay attached, even if it writes JSON or binary output.
        let (parent, child) = UnixStream::pair()?;
        let child = Command::new("bun")
            .args(["-e", include_str!("host.mjs")])
            .env_remove("AGENTIO_TOKEN")
            .env_remove("AGENTIO_PASSPHRASE")
            .env_remove("AGENTIO_VAULT_KEY")
            .stdin(Stdio::from(OwnedFd::from(child)))
            .spawn()
            .map_err(|_| {
                config("External JavaScript and TypeScript plugins require Bun on PATH")
            })?;
        Ok(Self {
            child,
            channel: BufReader::new(parent),
        })
    }
    fn send(&mut self, message: &Value) -> Result<()> {
        let mut bytes = zeroize::Zeroizing::new(
            serde_json::to_vec(message).map_err(|_| config("Invalid plugin request"))?,
        );
        bytes.push(b'\n');
        self.channel.get_mut().write_all(&bytes)?;
        Ok(())
    }
    fn request(&mut self, input: &Value) -> Result<Value> {
        self.send(input)?;
        let mut questions = crate::cli::setup::Questions::default();
        let mut pending = None;
        loop {
            let mut line = zeroize::Zeroizing::new(String::new());
            if self.channel.read_line(&mut line)? == 0 {
                return Err(config("External plugin stopped without returning a result"));
            }
            let v: Value =
                serde_json::from_str(&line).map_err(|_| config("Invalid plugin response"))?;
            if let Some(spec) = v.get("oauthReserve") {
                if pending.is_some() || !matches!(text(input, "action"), "setup" | "reauth") {
                    return Err(invalid("Unexpected OAuth setup request"));
                }
                let result = oauth::Pending::reserve(spec).map(|flow| {
                    let value = json!({"redirectUri":flow.redirect});
                    pending = Some(flow);
                    value
                });
                self.send(&setup::reply(result))?;
            } else if v["oauthCancel"] == true {
                pending.take();
                self.send(&setup::reply(Ok(Value::Null)))?;
            } else if let Some(auth) = v["oauthAuthorize"].as_str() {
                let flow = pending
                    .take()
                    .ok_or_else(|| invalid("OAuth callback was not reserved"))?;
                self.send(&setup::reply(
                    flow.finish(auth, input["options"]["noBrowser"] == true),
                ))?;
            } else if let Some(response) = setup::respond(&mut questions, &v, text(input, "action"))
            {
                self.send(&response?)?;
            } else {
                return Ok(v);
            }
        }
    }
}
fn invoke(path: &Path, mut input: Value) -> Result<Value> {
    input["path"] = json!(path);
    let mut reply = RUNTIME.with_borrow_mut(|runtime| {
        let mut slot = runtime
            .host
            .lock()
            .map_err(|_| config("Plugin worker stopped"))?;
        if slot.is_none() {
            *slot = Some(Host::start()?);
        }
        let host = slot.as_mut().unwrap();
        if runtime.redirect_logs {
            input["redirectLogs"] = json!(true);
        }
        let result = host.request(&input);
        // Discard a broken transport. Never replay a possibly mutating hook.
        if result.is_err() {
            slot.take();
        }
        result
    })?;
    if let Some(error) = exception(&reply) {
        return Err(error);
    }
    Ok(reply["result"].take())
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
fn load(paths: impl Iterator<Item = PathBuf>, mut ids: HashSet<String>) -> Result<Vec<Plugin>> {
    let mut files = vec![];
    for path in paths {
        let raw = path.to_string_lossy();
        let raw = raw.trim_matches(js_space);
        if raw.is_empty() {
            continue;
        }
        let path = crate::vault::resolve_path(raw)?;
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
        // JavaScript sorts filenames by UTF-16 code unit, without locale rules.
        dir.sort_by_cached_key(|p| p.to_string_lossy().encode_utf16().collect::<Vec<_>>());
        files.extend(dir)
    }
    // Import all modules before checking the registry. A load failure in
    // a later file takes precedence over a schema error in an earlier one.
    let mut list = Vec::with_capacity(files.len());
    for file in files {
        let spec = invoke(&file, json!({"action":"describe"}))?;
        list.push(Plugin { file, spec });
    }
    for plugin in &list {
        schema::validate(&plugin.spec, &mut ids)?;
    }
    Ok(list)
}
pub fn verify(raw: &[String]) -> Result<()> {
    let list = load(raw.iter().flat_map(env::split_paths), HashSet::new())?;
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
    if crate::plugins::safe_mode() {
        return Ok(false);
    }
    let Some(paths) = env::var_os("AGENTIO_PLUGIN_PATHS") else {
        return Ok(false);
    };
    let mut found = false;
    let mut docs = vec![];
    let mut rows = vec![];
    let mut profiles = vec![];
    let builtins = crate::plugins::REGISTRY
        .iter()
        .map(|s| s.id().to_owned())
        .collect();
    for p in load(env::split_paths(&paths), builtins)? {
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
fn camel(k: &str) -> String {
    let mut segments = k.split('-');
    let mut out = segments.next().unwrap_or("").to_owned();
    for s in segments {
        if let Some(c) = s.chars().next() {
            out.push(c.to_ascii_uppercase());
            out.push_str(&s[c.len_utf8()..])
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
pub fn reauth(
    cat: &Value,
    id: &str,
    profile: &str,
    c: Option<&str>,
    manual: bool,
) -> Result<Value> {
    let (path, _) = plugin(cat, id);
    let result = invoke(
        path,
        json!({"action":"reauth","credentialsJson":c,"profile":profile,"options":{"noBrowser":manual}}),
    )?;
    if !result.is_object() {
        return Err(config("Invalid replacement credentials"));
    }
    Ok(result)
}
pub fn check(cat: &Value, id: &str, profile: &str, c: &str, initial_local: bool) -> Result<Value> {
    let (path, _) = plugin(cat, id);
    invoke(
        path,
        json!({"action":"validate","credentialsJson":c,"profile":profile,"initialLocal":initial_local}),
    )
}
pub fn refresh(
    cat: &Value,
    id: &str,
    name: &str,
    c: &Value,
    policy: crate::lifecycle::Refresh,
) -> Result<Option<Value>> {
    let (path, spec) = plugin(cat, id);
    if !spec["profile"]["refresh"].is_array() {
        return Ok(None);
    }
    let mut result = invoke(
        path,
        json!({"action":"refresh","credentials":c,"buffer":policy.buffer_ms(),"force":policy==crate::lifecycle::Refresh::Forced}),
    )?;
    if result.is_null() {
        return Ok(None);
    }
    if let Some(error) = exception(&result["failure"]) {
        return Err(crate::lifecycle::exchange_failure(id, name, error));
    }
    if !result["credentials"].is_object() {
        return Err(crate::lifecycle::exchange_failure(
            id,
            name,
            config("Invalid refreshed credentials"),
        ));
    }
    Ok(Some(result["credentials"].take()))
}
pub fn run(
    cat: &Value,
    home: PathBuf,
    a: &Args,
    hub: Result<Option<crate::remote::Hub>>,
) -> Result<()> {
    let id = &a.path[0];
    if !cat["external"][id]["spec"]["profile"].is_object() {
        return prepare(cat, a)?.execute("", json!({}));
    }
    if let Some(hub) = hub? {
        return hub.run(&home, cat, a);
    }
    if a.path[1] == "profile" {
        let mut st = Store::open(home, a)?;
        if a.path[2] == "add" {
            return profiles::setup_local(cat, id, st, a);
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
    crate::usage::local(&st, id, &profile, a);
    crate::lifecycle::update(&mut st, id, &profile, cat, crate::lifecycle::Refresh::Local)?;
    command.authorize(
        &profile,
        crate::lifecycle::read_only(&st.data, id, &profile)?,
        false,
    )?;
    let credentials = st.data["credentials"][id][&profile].clone();
    drop(st);
    command.execute(&profile, credentials)
}
pub struct Prepared<'a> {
    file: &'a Path,
    id: &'a str,
    op: String,
    write: bool,
}
pub fn prepare<'a>(cat: &'a Value, a: &'a Args) -> Result<Prepared<'a>> {
    let id = &a.path[0];
    let (file, spec) = plugin(cat, id);
    let opts = options(a, cat);
    let cmd = items(spec, "commands")
        .iter()
        .find(|v| schema::segments(text(v, "path")).eq(a.path[1..].iter().map(String::as_str)))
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
    if matches!(text(cmd, "input"), "json" | "text")
        && let Some(data) = read_stdin()?
    {
        input["stdin"] = data.into();
    }
    let op = text(cmd, "path").to_owned();
    // Parse before resolving a profile and keep JS values in the same
    // module instance during credential lookup and any required refresh.
    invoke(file, json!({"action":"prepare","command":op,"input":input}))?;
    Ok(Prepared {
        file,
        id,
        op,
        write: cmd["access"] == "write",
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
        if !vault::credential_present(&credentials) {
            return Err(crate::plugins::no_credentials(self.id, profile));
        }
        self.execute_json(profile, &credentials.to_string())
    }
    pub fn execute_json(self, profile: &str, credentials: &str) -> Result<()> {
        invoke(
            self.file,
            json!({"action":"run","command":self.op,"profile":profile,"credentialsJson":credentials}),
        )?;
        Ok(())
    }
}
