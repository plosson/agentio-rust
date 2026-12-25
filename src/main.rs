mod ask;
mod atlassian;
mod attachment;
mod claude;
mod cli;
mod daemon;
mod discourse;
mod dropbox;
mod dynamic;
mod elastic;
mod external;
mod falco;
mod github;
mod google;
mod higgsfield;
mod jev;
mod keys;
mod kite;
mod lifecycle;
mod login;
mod mcp;
mod memory;
mod metube;
mod migration;
mod notes;
mod oauth;
mod pagerio;
mod passphrase;
mod picsi;
mod plugin_cache;
mod plugins;
mod profiles;
mod recommand;
mod remote;
mod revolut;
mod rss;
mod secrets;
mod services;
mod slack;
mod spotify;
mod sql;
mod status;
mod store;
mod update;
mod usage;
mod webhook;
use cli::*;
mod catalog;
mod crypto;
mod vault;
mod whatsapp;

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn config_dir() -> Option<PathBuf> {
    if let Ok(dir) = env::var("AGENTIO_HOME")
        && !dir.trim().is_empty()
    {
        return Some(env::current_dir().ok()?.join(dir.trim()));
    }
    Some(PathBuf::from(env::var_os("HOME")?).join(".config/agentio"))
}

fn present(key: &str) -> bool {
    env::var(key).is_ok_and(|s| !s.trim().is_empty())
}

fn confirm_wipe(a: &Args, message: &str) -> Result<bool> {
    use std::io::IsTerminal;
    if a.has("force") {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err(invalid(
            "Refusing to reset without confirmation and no terminal is available to prompt\nSuggestion: Re-run with --force if you are sure",
        ));
    }
    if matches!(
        prompt(message, false)?.to_ascii_lowercase().as_str(),
        "y" | "yes"
    ) {
        return Ok(true);
    }
    eprintln!("Aborted");
    Ok(false)
}
fn no_vault() -> Error {
    Error(
        "VAULT_NOT_CONFIGURED",
        "No vault configured\nSuggestion: Run: agentio vault init".into(),
    )
}
fn run(
    cat: &mut serde_json::Value,
    args: &[&str],
    daemon_password: Option<zeroize::Zeroizing<String>>,
) -> Result<()> {
    let external = external::register(cat, args)?;
    let home = config_dir();
    let mut hub = match home.as_deref() {
        Some(dir) => remote::Hub::from_home(dir),
        None => Ok(None),
    };
    // Load external plugins first so a hub service cannot shadow them.
    // Discovery is best effort, including for help and local-only actions.
    if !plugins::safe_mode()
        && let Some(dir) = home.as_deref()
        && let Ok(remote) = &hub
    {
        if let Some(client) = remote {
            let _ = client.discover(dir, cat);
        }
        if matches!(
            args,
            [] | ["--help" | "-h"] | ["docs" | "skill", ..] | ["profile", _, "--help" | "-h"]
        ) {
            mcp::register(cat, dir, remote.as_ref());
        }
    }
    if matches!(args, ["--version" | "-V"]) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.starts_with(&["plugin", "verify"]) {
        let parsed = Args::parse(cat, args)?;
        update::maybe(&parsed.path);
        return external::verify(&parsed.pos);
    }
    if let Some(&cmd) = args.first()
        && !cmd.starts_with('-')
        && cmd != "help"
        && !crate::plugins::safe_mode()
        && cat["help"].get(cmd).is_none()
        && let Some(home) = home.as_ref()
    {
        if let Some(hub) = hub.as_mut().map_err(|e| Error(e.0, e.1.clone()))?.take() {
            // The plugin loader leaves the command unregistered when
            // discovery fails. Explicit hub operations still surface errors.
            return match mcp::Backend::remote(hub, home, Some(cmd), cat) {
                Ok(backend) => mcp::dynamic(backend, cat, args),
                Err(_) => routing::root(cat, args).map(|_| ()),
            };
        }
        if home.join("vault.path").exists() {
            return mcp::dynamic(
                mcp::Backend::Local(&mut store::Store::open(home.clone(), &Args::default())?),
                cat,
                args,
            );
        }
    }
    if routing::route(cat, args)? {
        return Ok(());
    }
    if args.first() == Some(&"docs") {
        let options = catalog::parse_hidden(cat, args)?;
        update::maybe(&options.path);
        let output = catalog::docs(cat, &options).ok_or_else(|| {
            invalid(format!(
                "Unknown format: {}\nSuggestion: Use --format markdown or --format json",
                options.get("format").unwrap_or_default()
            ))
        })?;
        println!("{output}");
        return Ok(());
    }
    let home = home.ok_or_else(|| config("Missing HOME"))?;
    let token = home.join("token");
    if args.first() == Some(&"logout") {
        Args::parse(cat, args)?;
        update::maybe(&["logout"]);
        if token.exists() {
            fs::remove_file(&token)?;
            println!(
                "Removed {}. The key still exists on the hub; revoke it there if it should stop working.",
                token.display()
            );
        } else if present("AGENTIO_TOKEN") {
            println!(
                "No stored login. This machine uses AGENTIO_TOKEN; unset it to leave remote mode."
            );
        } else {
            println!("No stored login on this machine.");
        }
        return Ok(());
    }
    let remote =
        present("AGENTIO_TOKEN") || fs::read_to_string(&token).is_ok_and(|s| !s.trim().is_empty());
    let pointer = home.join("vault.path");
    let path = fs::read_to_string(&pointer).ok();
    let path = path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let configured = remote || path.is_some_and(|p| Path::new(p).exists());
    if args.is_empty() || args == ["--"] {
        if !configured {
            return Err(no_vault());
        }
        update::maybe(&[] as &[&str]);
        print!("{}", cat["help"][""].as_str().unwrap());
        return Ok(());
    }
    if args.first() == Some(&"reauth") {
        let options = catalog::parse_hidden(cat, args)?;
        if let Some(hub) = hub? {
            return Err(hub.local_only("reauth"));
        }
        update::maybe(&options.path);
        if !configured {
            return Err(no_vault());
        }
        eprintln!("Checking profile credentials...\n");
        return status::reauth(home, &options, cat);
    }
    if args.first() == Some(&"skill") {
        let options = catalog::parse_hidden(cat, args)?;
        update::maybe(&options.path);
        if !configured {
            return Err(no_vault());
        }
        if options.has("list") {
            println!("{}", catalog::skill(cat, "--list").unwrap());
        } else if options.has("all") {
            for id in catalog::skill(cat, "--list").unwrap().lines() {
                let file = format!("claude/skills/agentio-{id}/SKILL.md");
                fs::create_dir_all(Path::new(&file).parent().unwrap())?;
                fs::write(&file, catalog::skill(cat, id).unwrap())?;
                eprintln!("wrote {file}");
            }
        } else {
            let id = options
                .pos
                .first()
                .ok_or_else(|| invalid("specify a service, --all, or --list"))?;
            println!(
                "{}",
                catalog::skill(cat, id).ok_or_else(|| Error(
                    "NOT_FOUND",
                    format!("no commands found for service \"{id}\"")
                ))?
            );
        }
        return Ok(());
    }
    if let [cmd @ ("setup" | "config"), ..] = args {
        if configured {
            let replacement = if *cmd == "setup" {
                "agentio vault init"
            } else {
                "agentio vault export | import | clear"
            };
            eprintln!(
                "Error [INVALID_PARAMS]: `agentio {cmd}` was removed in 2.0\nSuggestion: use `{replacement}` (see: agentio vault --help)"
            );
            std::process::exit(1)
        }
        return Err(no_vault());
    }
    let mut a = Args::parse(cat, args)?;
    // A replacement process must inherit the original, unread stdin.
    update::maybe(&a.path);
    if !configured
        && !a.path.iter().rev().take(2).any(|s| {
            matches!(
                s.as_str(),
                "docs" | "update" | "doctor" | "vault" | "login" | "logout" | "plugin"
            )
        })
        && a.path != ["daemon", "status"]
    {
        return Err(no_vault());
    }
    if a.path == ["status"] {
        return status::run(home, &a, cat, hub);
    }
    if a.path == ["claude", "ask"] || a.path == ["chatgpt", "ask"] {
        ask::prepare(&mut a)?
    }
    if configured {
        match a.path.first().map(String::as_str) {
            Some("sql") if a.path == ["sql", "query"] => sql::prepare(&mut a)?,
            Some("gdrive" | "gdocs" | "gsheets" | "gslides" | "gscript") => {
                google::files::prepare(&mut a)?
            }
            Some("github")
                if matches!(
                    a.path.get(1).map(String::as_str),
                    Some("install" | "uninstall")
                ) =>
            {
                github::repository(&a)?;
            }
            Some("discourse") if a.path == ["discourse", "get"] => {
                discourse::topic_id(&a)?;
            }
            Some("elastic") => elastic::prepare(&mut a)?,
            Some("claude") => claude::prepare(&mut a)?,
            Some("slack") => slack::prepare(&mut a)?,
            Some("revolut") => revolut::prepare(&a)?,
            Some("falco") => falco::prepare(&a)?,
            Some("picsi") => picsi::prepare(&a)?,
            Some("recommand") => recommand::prepare(&mut a)?,
            Some("higgsfield") => higgsfield::validate_args(&a)?,
            Some("jev") => jev::prepare(&mut a)?,
            Some("pagerio") => pagerio::prepare(&a)?,
            Some("notes") => notes::prepare(&mut a)?,
            Some("metube") => metube::prepare(&a)?,
            Some("memory") => memory::prepare(&mut a)?,
            Some("jira" | "confluence") => atlassian::prepare(&mut a)?,
            Some("gchat") => google::chat::prepare(&mut a)?,
            Some("gmail") => google::gmail::prepare(&mut a)?,
            Some("gcal") => google::calendar::validate(&a)?,
            Some("gtasks") => google::tasks::validate(&a)?,
            _ => (),
        }
    }
    if a.path == ["update"] {
        return update::run(&a);
    }
    if !remote
        && a.path.last().is_some_and(|op| op == "add")
        && a.path.contains(&"profile".to_string())
        && let Some(d) = a.get("description")
    {
        profiles::description(d)?;
    }
    if external {
        if !configured {
            return Err(no_vault());
        }
        return external::run(cat, home, &a, hub);
    }
    if a.path.first().is_some_and(|s| s == "whatsapp")
        && (a.path.get(1).is_none_or(|s| s != "profile")
            || a.path.get(2).is_some_and(|s| s == "add"))
    {
        return whatsapp::run(&home, &a, hub?);
    }
    if a.path == ["login"] {
        return login::run(&home, &a, cat);
    }
    if matches!(a.path.first().map(String::as_str), Some("gmail"))
        && matches!(a.path.get(1).map(String::as_str), Some("archive" | "label"))
        && a.has("dry-run")
        && (remote || path.is_some_and(|p| Path::new(p).exists()))
    {
        return google::gmail::dry_run(&a);
    }
    if let Some(hub) = hub? {
        if a.path[0] == "mcp" {
            let mut backend = if a.path[1] == "list" {
                mcp::Backend::remote_list(hub, &home, cat)?
            } else {
                hub.require_management()?;
                mcp::Backend::remote(hub, &home, a.pos.first().map(String::as_str), cat)?
            };
            return mcp::manage(&mut backend, &a, cat);
        }
        if a.path[0] == "rss" {
            return rss::run(&a, &a.path[1]);
        }
        return hub.run(&home, cat, &a);
    }
    // A session profile owns a live worker. Only the daemon can safely
    // rename it or log it out and remove its encrypted store.
    let command = a.path.iter().map(String::as_str).collect::<Vec<_>>();
    match command.as_slice() {
        ["profile", "rename"] if a.arg(0)? == "whatsapp" => {
            return whatsapp::edit_profile(&home, a.arg(1)?, Some(a.arg(2)?));
        }
        ["profile", "remove"] if a.arg(0)? == "whatsapp" => {
            return whatsapp::edit_profile(&home, a.arg(1)?, None);
        }
        ["whatsapp", "profile", op @ ("rename" | "remove")] => {
            let id = a
                .get("profile")
                .ok_or_else(|| invalid("Missing --profile"))?;
            let to = if *op == "rename" {
                Some(a.get("to").ok_or_else(|| invalid("Missing --to"))?)
            } else {
                None
            };
            return whatsapp::edit_profile(&home, id, to);
        }
        _ => (),
    }
    if a.path == ["usage"]
        && let Some(path) = path
    {
        return usage::report(Path::new(path), &a);
    }
    if a.path == ["doctor"] {
        return status::doctor(&home, path, &a);
    }
    if a.path[0] == "daemon" {
        return daemon::run(&home, path, &a, cat, daemon_password);
    }
    if a.path == ["vault", "status"] {
        return vault::status(&home, path, a.has("json"));
    }
    if a.path == ["vault", "reset"] {
        if !confirm_wipe(
            &a,
            "This will delete the vault, pointer, and stored passphrase. Continue? [y/N]",
        )? {
            return Ok(());
        }
        store::reset(&home, path)?;
        println!("Vault reset. Run `agentio vault init` to start fresh.");
        return Ok(());
    }
    if a.path.first().is_some_and(|s| s == "rss")
        && (remote || path.is_some_and(|p| Path::new(p).exists()))
    {
        return rss::run(&a, &a.path[1]);
    }
    if a.path == ["vault", "export"] {
        return vault::export(home, &a);
    }
    if a.path == ["vault", "clear"] && !a.has("force") {
        if !cli::confirm("This will delete all profiles, credentials, and API keys. Are you sure?")?
        {
            eprintln!("Aborted");
            return Ok(());
        }
    }
    let mut store = store::Store::open(home, &a)?;
    let mcp_ids = profiles::local_mcp(&store.data, cat);
    profiles::check_service(cat, &store.data, &a, &mcp_ids)?;
    match command.as_slice() {
        ["profile", "add"] if mcp_ids.contains(&a.arg(0)?) => {
            mcp::add_profile(&mut mcp::Backend::Local(&mut store), &a, a.arg(0)?)
        }
        ["mcp", _] => mcp::manage(&mut mcp::Backend::Local(&mut store), &a, cat),
        ["vault", "init" | "set" | "passphrase" | "import"] => Ok(()),
        ["vault", "clear"] => {
            if !a.has("force") && path.map(Path::new) != Some(store.path.as_path()) {
                return Err(config("Vault changed while waiting for confirmation"));
            }
            let empty = serde_json::json!({"profiles":{}});
            if store.data["config"] != empty || store.data["credentials"] != serde_json::json!({}) {
                store.data["config"] = empty;
                store.data["credentials"] = serde_json::json!({});
                store.save()?;
            }
            println!("Configuration cleared");
            Ok(())
        }
        ["profile", "list"] => {
            println!(
                "{}",
                vault::profiles(
                    &store.data,
                    &cat["services"],
                    a.pos.first().map(String::as_str)
                )
                .ok_or_else(|| invalid("Unknown service"))?
            );
            Ok(())
        }
        ["profile", "reauth"] => profiles::renew_local(store, &a, cat),
        ["profile", "add"] => profiles::setup_local(cat, a.arg(0)?, store, &a),
        ["profile", op] => profiles::run(&mut store, &a, a.arg(0)?, op, true),
        [svc, "profile", "add"] => profiles::setup_local(cat, svc, store, &a),
        [svc, "profile", op] => profiles::run(&mut store, &a, svc, op, false),
        ["key", op] => keys::run(&mut store, &a, op),
        _ => plugins::dispatch(plugins::Backend::Local(store), &a),
    }
}
fn main() {
    let raw: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = raw.iter().map(String::as_str).collect();
    let mut password = None;
    if args.starts_with(&["daemon", "start"]) {
        password = env::var("AGENTIO_PASSPHRASE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(zeroize::Zeroizing::new);
        // SAFETY: single-threaded startup, before plugin registration, HTTP
        // clients or any other worker. Only the daemon's resident copy survives.
        unsafe {
            env::remove_var("AGENTIO_PASSPHRASE");
        }
    }
    dispatch_cli(&args, password)
}

#[cfg(test)]
fn cli_main(args: &[&str]) {
    dispatch_cli(args, None)
}

fn dispatch_cli(args: &[&str], daemon_password: Option<zeroize::Zeroizing<String>>) {
    // Commander aliases share the canonical handler and help page.
    let mut canonical = args.to_vec();
    if let [service, op, ..] = args
        && let Some(name) = routing::alias(service, op)
    {
        canonical[1] = name;
    }
    let args = &canonical[..];
    // A successful negative answer reserves exit 1 for Jev scripts.
    let failure = if args.starts_with(&["jev", "yesno"]) {
        6
    } else {
        1
    };
    let mut cat = catalog::load();
    if let Err(Error(code, message)) = run(&mut cat, args, daemon_password) {
        if code == "MAIL_PARTIAL_FAILURE" {
            std::process::exit(5)
        }
        if code == "PARTIAL_FAILURE" && message.is_empty() {
            std::process::exit(1)
        }
        if code == "CLI_HELP" {
            if let Some(help) = cat["help"][&message].as_str() {
                print!("{help}");
                return;
            }
        }
        if code == "STATUS_FAILED" {
            eprintln!("Error: {message}");
            std::process::exit(1)
        }
        if code == "CLI_SYNTAX" {
            eprintln!("error: {message}");
            std::process::exit(failure)
        }
        let structured = Args::parse(&cat, args).ok().is_some_and(|a| {
            a.has("json")
                && cat["docs"]["commands"].as_array().unwrap().iter().any(|c| {
                    c["command"] == format!("agentio {}", a.path.join(" ")) && c["output"] != "text"
                })
        });
        if structured {
            let (message, suggestion) = message
                .split_once("\nSuggestion: ")
                .map_or((message.as_str(), None), |(m, s)| (m, Some(s)));
            let mut out = serde_json::json!({"v":1,"event":"error","code":code,"message":message});
            if let Some(s) = suggestion {
                out["suggestion"] = s.into();
            }
            println!("{out}");
        } else if code == "UNKNOWN_ERROR" {
            eprintln!("Error: {message}");
        } else {
            eprintln!("Error [{code}]: {message}");
        }
        let status = cat["docs"]["errors"][code].as_i64().unwrap_or(1) as i32;
        std::process::exit(if status == 1 { failure } else { status });
    }
}
