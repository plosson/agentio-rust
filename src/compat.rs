//! Optional Docker integration. Dispatch once, before any action runs. In
//! particular, an error from a native write must never retry it in Bun.
use crate::{config_dir, present};
use std::{env, fs, io::IsTerminal, os::unix::process::CommandExt, process::Command};

pub fn dispatch(args: &[&str]) {
    if args.first() == Some(&"update") {
        return;
    }
    let dynamic =
        env::var("AGENTIO_SAFE_MODE").as_deref() != Ok("1") && present("AGENTIO_PLUGIN_PATHS");
    let remote = present("AGENTIO_TOKEN") || config_dir().is_some_and(|p| p.join("token").exists());
    let interactive = std::io::stdin().is_terminal();
    let native = match args {
        ["--version" | "-V" | "logout"] => true,
        ["rss", ..] => true,
        ["notes" | "elastic" | "memory" | "secrets", ..] => {
            !interactive && !remote && !args.contains(&"profile")
        }
        ["status", tail @ ..] if tail.contains(&"--no-test") => !remote,
        ["profile", "list", ..] | ["key", ..] => !remote,
        ["vault", "status", ..] => !remote,
        ["vault", "export", ..] => !remote && args.contains(&"--all"),
        ["vault", "init", ..] => {
            !interactive
                && !remote
                && args.contains(&"--no-migrate")
                && config_dir().is_some_and(|p| {
                    !p.join("vault.path").exists() && !p.join("passkeys.json").exists()
                })
        }
        ["docs", ..] | ["--help" | "-h"] | [] => {
            !remote && config_dir().is_some_and(|p| !p.join("vault.path").exists())
        }
        _ => false,
    };
    if native && !dynamic && !args.iter().skip(1).any(|s| matches!(*s, "--help" | "-h")) {
        return;
    }
    const ENTRY: &str = "/opt/agentio/src/index.ts";
    if fs::metadata(ENTRY).is_err() {
        eprintln!("Missing Docker compatibility runtime");
        std::process::exit(1);
    }
    let err = Command::new("/usr/local/bin/bun")
        .arg(ENTRY)
        .args(env::args_os().skip(1))
        .env("AGENTIO_NO_AUTO_UPDATE", "1")
        .exec();
    eprintln!("Cannot launch the Docker compatibility runtime: {err}");
    std::process::exit(1);
}
