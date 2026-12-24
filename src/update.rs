use crate::{
    cli::*,
    google::{items, text},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const API: &str = "https://api.github.com/repos/plosson/agentio-rust/releases/latest";
fn api(e: impl ToString) -> Error {
    Error("API_ERROR", e.to_string())
}
fn platform() -> Result<String> {
    let os = match env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => return Err(api("Unsupported platform")),
    };
    let arch = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return Err(api("Unsupported architecture")),
    };
    Ok(format!("{os}-{arch}"))
}
fn version(v: &str) -> Result<[u64; 3]> {
    let mut parts = v.trim_start_matches('v').split('.');
    let mut n = [0; 3];
    for digit in &mut n {
        *digit = parts
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| api("Invalid release version"))?;
    }
    if parts.next().is_some() {
        return Err(api("Invalid release version"));
    }
    Ok(n)
}
fn get(url: &str, timeout: u64) -> Result<ureq::Body> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .build()
        .into();
    let res = agent
        .get(url)
        .header("User-Agent", "agentio-rust-updater")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => api("No matching Rust release found on GitHub"),
            _ => api(e),
        })?;
    Ok(res.into_body())
}
fn latest(timeout: u64) -> Result<Value> {
    get(API, timeout)?.read_json().map_err(api)
}
fn asset<'a>(release: &'a Value, name: &str) -> Result<(&'a str, &'a str)> {
    let entry = items(release, "assets")
        .iter()
        .find(|a| a["name"] == name)
        .ok_or_else(|| api(format!("Missing release asset {name}")))?;
    let url = text(entry, "browser_download_url");
    let expected = format!(
        "https://github.com/plosson/agentio-rust/releases/download/{}/{name}",
        text(release, "tag_name")
    );
    if !url.eq_ignore_ascii_case(&expected) {
        return Err(api("Unexpected release URL"));
    }
    let digest = text(entry, "digest")
        .strip_prefix("sha256:")
        .ok_or_else(|| api("Missing SHA-256 digest"))?;
    Ok((url, digest))
}
fn stage(dir: &Path, mut input: impl Read, digest: &str) -> Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(dir)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut size = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > 512 * 1024 * 1024 {
            return Err(api("Release asset too large"));
        }
        hash.update(&buf[..n]);
        temp.write_all(&buf[..n])?;
    }
    if size == 0 || format!("{:x}", hash.finalize()) != digest {
        return Err(api("Release checksum mismatch"));
    }
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    temp.as_file().sync_all()?;
    Ok(temp)
}
fn replace(exe: &Path, cli: NamedTempFile, worker: NamedTempFile) -> Result<()> {
    let path = exe.with_file_name("agentio-session");
    let backup = tempfile::tempdir_in(exe.parent().unwrap())?;
    let old = backup.path().join("worker");
    if path.try_exists()? {
        fs::hard_link(&path, &old)?
    }
    worker.persist(&path).map_err(|e| e.error)?;
    if let Err(e) = cli.persist(exe) {
        if old.exists() {
            fs::rename(old, path)?
        } else {
            fs::remove_file(path)?
        }
        return Err(e.error.into());
    }
    Ok(())
}
fn install(exe: &Path, release: &Value) -> Result<()> {
    let download = |bin: &str| {
        let (url, sha) = asset(release, &format!("{bin}-{}", platform()?))?;
        stage(exe.parent().unwrap(), get(url, 180)?.into_reader(), sha)
    };
    replace(exe, download("agentio")?, download("agentio-session")?)
}
fn lock(dir: &Path) -> Result<fs::File> {
    let f = fs::File::open(dir)?;
    f.try_lock()
        .map_err(|_| api("Another update is in progress"))?;
    Ok(f)
}
pub fn run(a: &Args) -> Result<()> {
    if a.has("json") && !a.has("check") {
        return Err(invalid(
            "--json works only with --check\nSuggestion: Run: agentio update --check --json",
        ));
    }
    if !a.has("json") {
        eprintln!(
            "Current version: {CURRENT}\nPlatform: {}\n\nChecking for updates...",
            platform()?
        )
    }
    let release = latest(30)?;
    let tag = text(&release, "tag_name").trim_start_matches('v');
    let current = version(CURRENT)?;
    let next = version(tag)?;
    if a.has("json") {
        println!(
            "{}",
            json!({"v":1,"event":"version","current":CURRENT,"latest":tag,"updateAvailable":next>current})
        );
        return Ok(());
    }
    if next == current && !a.has("force") {
        println!("Already on the latest version ({CURRENT})");
        return Ok(());
    }
    if next < current {
        println!("Current version ({CURRENT}) is newer than latest release ({tag})");
        if !a.has("force") {
            return Ok(());
        }
    }
    println!("New version available: {tag}");
    if a.has("check") {
        return Ok(());
    }
    if !a.has("yes")
        && !matches!(
            prompt(&format!("Update from {CURRENT} to {tag}? [y/N]"), false)?
                .to_lowercase()
                .as_str(),
            "y" | "yes"
        )
    {
        eprintln!("Update cancelled");
        return Ok(());
    }
    let exe = env::current_exe()?;
    let _lock = lock(exe.parent().unwrap())?;
    install(&exe, &release)?;
    println!("Successfully updated to version {tag}");
    Ok(())
}
fn due(state: &Value, now: i64) -> bool {
    state["lastCheck"]
        .as_i64()
        .is_none_or(|t| t > now || now.saturating_sub(t) >= 86_400_000)
}
fn automatic(home: &Path) -> Result<()> {
    let exe = env::current_exe()?;
    let dir = exe.parent().unwrap();
    let Ok(guard) = lock(dir) else { return Ok(()) };
    let now = chrono::Utc::now().timestamp_millis();
    let file = home.join("update-check.json");
    if let Ok(data) = fs::read(&file)
        && let Ok(state) = serde_json::from_slice(&data)
        && !due(&state, now)
    {
        return Ok(());
    }
    if NamedTempFile::new_in(dir).is_err() {
        return Ok(());
    }
    crate::store::private(
        &file,
        json!({"lastCheck":now}).to_string().as_bytes(),
        false,
    )?;
    let release = latest(3)?;
    let tag = text(&release, "tag_name");
    let next = version(tag)?;
    let current = version(CURRENT)?;
    if next <= current {
        return Ok(());
    }
    if next[0] > current[0] {
        eprintln!("agentio {tag} is available (major version). Run: agentio update");
        return Ok(());
    }
    install(&exe, &release)?;
    drop(guard);
    eprintln!("Updated agentio to {tag}");
    Err(std::process::Command::new(exe)
        .env("AGENTIO_AUTO_UPDATED", "1")
        .args(env::args_os().skip(1))
        .exec()
        .into())
}
pub fn maybe(home: &Path, a: &Args) {
    if option_env!("AGENTIO_RELEASE_BUILD") != Some("1")
        || env::var("NODE_ENV").as_deref() == Ok("test")
        || a.path
            .iter()
            .any(|s| matches!(s.as_str(), "update" | "daemon"))
        || ["CI", "AGENTIO_NO_AUTO_UPDATE", "AGENTIO_AUTO_UPDATED"]
            .iter()
            .any(|s| crate::present(s))
    {
        return;
    }
    if let Err(e) = automatic(home) {
        eprintln!("agentio: automatic update skipped: {}", e.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_policy() {
        assert!(version("v3.10.0").unwrap() > version("3.9.9").unwrap());
        assert!(version("v3.10.0-dev").is_err());
        assert!(!due(&json!({"lastCheck":1}), 86_400_000));
        assert!(due(&json!({"lastCheck":1}), 86_400_001));
        assert!(due(&json!({"lastCheck":1}), 0));
        assert!(asset(&json!({"tag_name":"v1.2.3","assets":[{"name":"agentio","browser_download_url":"https://github.com/plosson/agentio/releases/download/v1.2.3/agentio","digest":"sha256:abc"}]}),"agentio").is_err());
    }
    #[test]
    fn verified_pair_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let cli = d.join("agentio");
        let worker = d.join("agentio-session");
        fs::write(&worker, "original").unwrap();
        let make = |s: &str| stage(d, s.as_bytes(), &format!("{:x}", Sha256::digest(s))).unwrap();
        assert!(stage(d, "corrupt".as_bytes(), "abc").is_err());
        fs::create_dir(&cli).unwrap();
        assert!(replace(&cli, make("cli"), make("worker")).is_err());
        assert_eq!(fs::read_to_string(&worker).unwrap(), "original");
        fs::remove_dir(&cli).unwrap();
        replace(&cli, make("cli"), make("worker")).unwrap();
        assert_eq!(fs::read_to_string(cli).unwrap(), "cli");
        assert_eq!(fs::read_to_string(worker).unwrap(), "worker");
    }
}
