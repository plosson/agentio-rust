// Keep the familiar formatting syntax throughout the service modules.
// Console diagnostics and raw progress lines use separate terminal styles.
macro_rules! println {
    () => { println!("") };
    ($($arg:tt)*) => { $crate::cli::streams::stdout(format_args!($($arg)*), $crate::cli::streams::Output::Line) };
}
macro_rules! print {
    ($($arg:tt)*) => { $crate::cli::streams::stdout(format_args!($($arg)*), $crate::cli::streams::Output::Text) };
}
macro_rules! eprint {
    ($($arg:tt)*) => { $crate::cli::streams::raw_stderr(format_args!($($arg)*)) };
}
macro_rules! eprintln {
    () => { eprintln!("") };
    ($($arg:tt)*) => { $crate::cli::streams::stderr(format_args!($($arg)*), true) };
}
macro_rules! raw_stderr_line {
    ($($arg:tt)*) => { $crate::cli::streams::stderr(format_args!($($arg)*), false) };
}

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
        && !dir.trim_matches(js_space).is_empty()
    {
        return cli::paths::resolve(dir.trim_matches(js_space)).ok();
    }
    Some(cli::paths::normalized(
        PathBuf::from(env::var_os("HOME")?).join(".config/agentio"),
    ))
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
    if confirm_default_no(&format!("{message}: "))? {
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
    let plugin_session = external::Session;
    let external = external::register(cat, args)?;
    let home = config_dir();
    let credential = home.as_deref().and_then(remote::Token::load);
    let mut hub = credential.as_ref().map(remote::Token::hub).transpose();
    let credential = credential.filter(|_| matches!(args.first(), Some(&"login" | &"logout")));
    // Load external plugins first so a hub service cannot shadow them.
    // Discovery is best effort, including for help and local-only actions.
    if !plugins::safe_mode()
        && let Some(dir) = home.as_deref()
        && let Ok(remote) = &hub
    {
        if let Some(client) = remote {
            let _ = client.discover(dir, cat);
        }
        // An unknown command with --help falls back to root help, which
        // includes every successfully registered MCP plugin.
        let root_help = routing::help_requested(args)
            && args
                .first()
                .is_some_and(|cmd| cat["help"].get(*cmd).is_none());
        if root_help
            || matches!(
                args,
                [] | ["--help" | "-h"] | ["docs" | "skill", ..] | ["profile", _, "--help" | "-h"]
            )
        {
            mcp::register(cat, dir, remote.as_ref());
        }
    }
    if matches!(args, ["--version" | "-V"]) {
        streams::version();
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
        // Local discovery is best effort too. Failure to load definitions
        // leaves the root parser in charge of unknown commands and help.
        if home.join("vault.path").exists()
            && let Ok(mut store) = store::Store::open(home.clone(), &Args::default())
        {
            return mcp::dynamic(mcp::Backend::Local(&mut store), cat, args);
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
            crate::cli::paths::test_writable(&token, "token")?;
            fs::remove_file(&token).map_err(|e| paths::file_error(&token, "unlink", e))?;
            println!(
                "Removed {}. The key still exists on the hub; revoke it there if it should stop working.",
                token.display()
            );
        } else if matches!(credential, Some(remote::Token::Env(_))) {
            println!(
                "No stored login. This machine uses AGENTIO_TOKEN; unset it to leave remote mode."
            );
        } else {
            println!("No stored login on this machine.");
        }
        return Ok(());
    }
    // Discovery and dispatch must use the same token snapshot. A malformed
    // token still selects remote mode and reports its own configuration error.
    let remote = !matches!(hub, Ok(None));
    // Keep a read failure until the command actually needs the pointer.
    // Syntax, help and update input validation must retain precedence.
    let selection = if remote {
        Ok(None)
    } else {
        store::selected_path(&home).map(|p| p.filter(|s| !s.is_empty()))
    };
    let path = selection.as_ref().ok().and_then(|p| p.as_deref());
    let configured = remote || path.is_some_and(|p| Path::new(p).exists());
    let unavailable = || match &selection {
        Err(e) => Error(Error::PRE_ACTION_IO, e.1.clone()),
        Ok(_) => no_vault(),
    };
    if args.is_empty() || args == ["--"] {
        if !configured {
            return Err(unavailable());
        }
        update::maybe(&[] as &[&str]);
        streams::help(cat["help"][""].as_str().unwrap());
        return Ok(());
    }
    if args.first() == Some(&"reauth") {
        let options = catalog::parse_hidden(cat, args)?;
        if let Some(hub) = hub? {
            return Err(hub.local_only("reauth"));
        }
        update::maybe(&options.path);
        if !configured {
            return Err(unavailable());
        }
        eprintln!("Checking profile credentials...\n");
        return status::reauth(home, &options, cat);
    }
    if args.first() == Some(&"skill") {
        let options = catalog::parse_hidden(cat, args)?;
        update::maybe(&options.path);
        if !configured {
            return Err(unavailable());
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
        return Err(unavailable());
    }
    let mut a = Args::parse(cat, args)?;
    // A replacement process must inherit the original, unread stdin.
    update::maybe(&a.path);
    remote::check_command(&a.path, hub.as_ref().map(Option::as_ref))?;
    if !configured
        && !a.path.iter().rev().take(2).any(|s| {
            matches!(
                s.as_str(),
                "docs" | "update" | "doctor" | "vault" | "login" | "logout" | "plugin"
            )
        })
        && a.path != ["daemon", "status"]
    {
        return Err(unavailable());
    }
    if a.path == ["status"] {
        if a.has("json") {
            plugin_session.redirect_logs();
        }
        return status::run(home, &a, cat, hub);
    }
    // Commands named update bypass the initial vault check in Bun. Their
    // ordinary input validation still runs before opening a local profile.
    plugins::prepare(&mut a)?;
    if a.path == ["update"] {
        return update::run(&a);
    }
    if !remote
        && a.path.last().is_some_and(|op| op == "add")
        && a.path.get(1).is_some_and(|s| s == "profile")
        && let Some(d) = a.get("description")
    {
        profiles::description(d)?;
    }
    if external {
        if !configured {
            return Err(unavailable());
        }
        return external::run(cat, home, &a, hub);
    }
    match a.path.first().and_then(|id| plugins::find(id)) {
        Some(plugins::Service::Session(session))
            if a.path.get(1).is_none_or(|s| s != "profile")
                || a.path.get(2).is_some_and(|s| s == "add") =>
        {
            return (session.run)(&home, &a, hub?);
        }
        Some(plugins::Service::Stateless { run, .. }) => {
            // Stateless commands need a configured host but never use a
            // profile. A failed discovery probe must not block their work.
            return run(&a, &a.path[1]);
        }
        _ => (),
    }
    if a.path == ["login"] {
        return login::run(&home, &a, cat, credential.as_ref());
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
            let mut backend = mcp::Backend::management(hub, &home, &a, cat)?;
            return mcp::manage(&mut backend, &a, cat);
        }
        return hub.run(&home, cat, &a);
    }
    // A session profile owns a live worker. Only the daemon can safely
    // rename it or log it out and remove its encrypted store.
    let command = a.path.iter().map(String::as_str).collect::<Vec<_>>();
    match command.as_slice() {
        ["key", op] => return keys::run(home, &a, op),
        ["vault", "set"] => return store::select_vault(&home, &a),
        [_, "profile", "update"] => {
            profiles::update_options(&a)?;
        }
        ["profile", op @ ("rename" | "remove")]
            if let Some(session) = plugins::session(a.arg(0)?) =>
        {
            let to = if *op == "rename" {
                Some(a.arg(2)?)
            } else {
                None
            };
            return (session.edit)(&home, a.arg(1)?, to);
        }
        [svc, "profile", op @ ("rename" | "remove")]
            if let Some(session) = plugins::session(svc) =>
        {
            let id = a
                .get("profile")
                .ok_or_else(|| invalid("Missing --profile"))?;
            let to = if *op == "rename" {
                Some(a.get("to").ok_or_else(|| invalid("Missing --to"))?)
            } else {
                None
            };
            return (session.edit)(&home, id, to);
        }
        _ => (),
    }
    if a.path == ["usage"]
        && let Some(path) = path
    {
        return usage::report(Path::new(path), &a);
    }
    if a.path == ["doctor"] {
        return status::doctor(&home, selection?.as_deref(), &a);
    }
    if a.path[0] == "daemon" {
        return daemon::run(&home, path, &a, cat, daemon_password);
    }
    if a.path == ["vault", "status"] {
        return vault::status(&home, selection?.as_deref(), a.has("json"));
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
    if let ["profile", op] = command.as_slice() {
        return profiles::run_global(home, &a, cat, op);
    }
    let mut store = store::Store::open(home, &a)?;
    match command.as_slice() {
        ["mcp", _] => mcp::manage(&mut mcp::Backend::Local(&mut store), &a, cat),
        ["vault", "init" | "passphrase" | "import"] => Ok(()),
        ["vault", "clear"] => {
            if !a.has("force") && path != store.path.to_str() {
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
        [svc, "profile", "add"] => profiles::setup_local(cat, svc, store, &a),
        [svc, "profile", op] => profiles::run(&mut store, &a, svc, op, false),
        _ => plugins::dispatch(plugins::Backend::Local(store), &a),
    }
}
fn main() {
    let raw: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = raw.iter().map(String::as_str).collect();
    // The Bun script launcher consumes one leading separator before Commander.
    let args = args.strip_prefix(&["--"]).unwrap_or(&args);
    let mut password = None;
    if args.starts_with(&["daemon", "start"])
        || args.starts_with(&["daemon", "--", "start"])
        || args.starts_with(&["--", "daemon", "start"])
    {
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
    dispatch_cli(args, password);
    if streams::output_failed() {
        std::process::exit(1);
    }
}

#[cfg(test)]
fn cli_main(args: &[&str]) {
    dispatch_cli(args, None)
}

fn dispatch_cli(args: &[&str], daemon_password: Option<zeroize::Zeroizing<String>>) {
    let mut cat = catalog::load();
    let mut canonical = args.to_vec();
    routing::canonicalize(&cat, &mut canonical);
    let args = &canonical[..];
    // A successful negative answer reserves exit 1 for Jev scripts.
    let failure = if args.starts_with(&["jev", "yesno"]) {
        6
    } else {
        1
    };
    if let Err(error) = run(&mut cat, args, daemon_password) {
        // Shared pre-action errors occur before the Jev action's exit override.
        let failure = if error.0 == Error::PRE_ACTION_IO {
            1
        } else {
            failure
        };
        let unlabelled = matches!(error.0, "UNKNOWN_ERROR" | Error::PRE_ACTION_IO);
        let code = error.public_code();
        let message = error.1;
        if code == "PROMPT_CLOSED" {
            return;
        }
        if code == "REPORTED_ERROR" {
            let status = cat["docs"]["errors"][&message].as_i64().unwrap_or(1) as i32;
            std::process::exit(if status == 1 { failure } else { status });
        }
        if code == "MAIL_PARTIAL_FAILURE" {
            std::process::exit(5)
        }
        if code == "OUTPUT_FAILED" || (code == "PARTIAL_FAILURE" && message.is_empty()) {
            std::process::exit(1)
        }
        if matches!(code, "CLI_HELP" | "CLI_USAGE")
            && let Some(help) = cat["help"][&message].as_str()
        {
            if code == "CLI_USAGE" {
                eprint!("{help}");
                std::process::exit(failure);
            }
            streams::help(help);
            return;
        }
        if code == "STATUS_FAILED" {
            eprintln!("Error: {message}");
            std::process::exit(1)
        }
        if code == "CLI_SYNTAX" {
            raw_stderr_line!("error: {message}");
            std::process::exit(failure)
        }
        let structured = Args::parse(&cat, args).ok().is_some_and(|a| {
            a.has("json")
                && cat["docs"]["commands"].as_array().unwrap().iter().any(|c| {
                    c["command"] == format!("agentio {}", a.path.join(" ")) && c["output"] != "text"
                })
        });
        let (code, message) = if code == "PLUGIN_THROWN_VALUE" {
            if !structured {
                eprintln!("An unexpected error occurred");
                std::process::exit(failure);
            }
            (
                "UNKNOWN_ERROR",
                String::from("An unexpected error occurred"),
            )
        } else {
            (code, message)
        };
        if structured {
            println!("{}", Error::event(code, &message));
        } else if unlabelled {
            eprintln!("Error: {message}");
        } else {
            let (detail, suggestion) = message
                .split_once("\nSuggestion: ")
                .unwrap_or((&message, ""));
            eprintln!("Error [{code}]: {detail}");
            if !suggestion.is_empty() {
                eprintln!("Suggestion: {suggestion}");
            }
        }
        let status = cat["docs"]["errors"][code].as_i64().unwrap_or(1) as i32;
        std::process::exit(if status == 1 { failure } else { status });
    }
}
