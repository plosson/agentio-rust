use crate::{
    cli::*,
    google::{items, text},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{IsTerminal, Read, Write},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::Path,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempPath};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
mod github;
use github::Release;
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
// Bun compares the first three Number() values, using zero for a
// missing part or NaN. Display the original version even for short tags.
fn version(v: &str) -> [f64; 3] {
    let mut parts = v.strip_prefix('v').unwrap_or(v).split('.');
    std::array::from_fn(|_| {
        let n = js_string_number(parts.next().unwrap_or_default());
        if n.is_nan() { 0. } else { n }
    })
}
fn asset<'a>(release: &'a Value, bin: &str) -> Result<(&'a str, &'a str)> {
    let platform = platform()?;
    let name = format!("{bin}-{platform}");
    let entry = items(release, "assets")
        .iter()
        .find(|a| a["name"] == name)
        .ok_or_else(|| {
            let names = items(release, "assets")
                .iter()
                .map(|a| text(a, "name"))
                .collect::<Vec<_>>()
                .join(", ");
            let target = if bin == "agentio" { &platform } else { &name };
            Error(
                "NOT_FOUND",
                format!("No binary found for {target}\nSuggestion: Available assets: {names}"),
            )
        })?;
    let url = text(entry, "browser_download_url");
    let expected = format!(
        "https://github.com/plosson/agentio-rust/releases/download/{}/{name}",
        text(release, "tag_name")
    );
    // Build metadata can include a plus sign. GitHub may percent-encode
    // it in browser_download_url. Keep every other path delimiter literal.
    if !url.eq_ignore_ascii_case(&expected)
        && !url.eq_ignore_ascii_case(&expected.replace('+', "%2B"))
    {
        return Err(api("Unexpected release URL"));
    }
    let digest = text(entry, "digest")
        .strip_prefix("sha256:")
        .filter(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| api("Missing SHA-256 digest"))?;
    Ok((url, digest))
}
fn progress(size: u64, total: u64) {
    let mb = |n: u64| n as f64 / 1048576.;
    if total == 0 {
        eprint!("\r\x1b[K  Downloaded {:.1} MB", mb(size));
    } else {
        let percent = (size * 100 / total).min(100);
        let filled = (percent * 30 / 100) as usize;
        eprint!(
            "\r\x1b[K  [{}{}] {percent}% ({:.1}/{:.1} MB)",
            "█".repeat(filled),
            "░".repeat(30 - filled),
            mb(size),
            mb(total)
        );
    }
}
fn stage(dir: &Path, mut input: impl Read, digest: &str, total: u64) -> Result<TempPath> {
    let mut temp = NamedTempFile::new_in(dir)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    let mut size = 0u64;
    let show = std::io::stderr().is_terminal();
    let mut last: Option<Instant> = None;
    loop {
        let n = input.read(&mut buf).map_err(|e| {
            crate::services::body_disconnect(&e)
                .unwrap_or_else(|| api("Could not read release download"))
        })?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > 512 * 1024 * 1024 {
            return Err(api("Release asset too large"));
        }
        hash.update(&buf[..n]);
        temp.write_all(&buf[..n])?;
        if show && last.is_none_or(|t| t.elapsed() > Duration::from_millis(100)) {
            progress(size, total);
            last = Some(Instant::now());
        }
    }
    if show {
        progress(size, total);
        eprintln!()
    }
    if total != 0 && size != total {
        return Err(crate::services::incomplete_body());
    }
    if size == 0 {
        return Err(api("Downloaded file is empty"));
    }
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(digest) {
        return Err(api("Release checksum mismatch"));
    }
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    temp.as_file().sync_all()?;
    // Close the writable descriptor before trying to execute the staged file.
    Ok(temp.into_temp_path())
}

fn check_binary(dir: &Path, file: &Path, name: &str, expected: &str) -> Result<()> {
    use std::io::Seek;
    use std::process::{Command, Stdio};

    // A valid digest does not guarantee a matching worker or a compatible
    // runtime. Keep startup probes independent of the caller's vault and stdin.
    let mut output = tempfile::tempfile_in(dir)?;
    let mut child = Command::new(file)
        .arg("--version")
        .current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("AGENTIO_HOME", dir.join("config"))
        .env("AGENTIO_SAFE_MODE", "1")
        .env("AGENTIO_NO_AUTO_UPDATE", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(output.try_clone()?)
        .spawn()
        .map_err(|e| api(format!("Could not start downloaded {name}: {e}")))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(api(format!("Downloaded {name} failed its version check")));
            }
            break;
        }
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(api(format!("Downloaded {name} version check timed out")));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    output.rewind()?;
    let mut reported = Vec::new();
    output
        .take(expected.len() as u64 + 2)
        .read_to_end(&mut reported)?;
    if reported.strip_suffix(b"\n").unwrap_or(&reported) != expected.as_bytes() {
        return Err(api(format!(
            "Downloaded {name} does not report version {expected}"
        )));
    }
    Ok(())
}

fn replace(exe: &Path, cli: TempPath, worker: TempPath) -> Result<()> {
    let path = exe.with_file_name("agentio-session");
    let backup = tempfile::tempdir_in(exe.parent().unwrap())?;
    let old = backup.path().join("worker");
    let saved_worker = match fs::hard_link(&path, &old) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    for (target, file) in [(exe, &cli), (path.as_path(), &worker)] {
        if let Ok(meta) = fs::metadata(target) {
            let mode = meta.permissions().mode() & 0o777;
            // A forced reinstall can repair an accidentally disabled worker.
            fs::set_permissions(file, fs::Permissions::from_mode(mode | 0o100))?;
        }
    }
    worker.persist(&path).map_err(|e| e.error)?;
    if let Err(e) = cli.persist(exe) {
        if saved_worker {
            fs::rename(old, path)?
        } else {
            fs::remove_file(path)?
        }
        return Err(e.error.into());
    }
    Ok(())
}
fn install(installation: &Installation, release: &Value) -> Result<()> {
    let exe = &installation.exe;
    let staging = paths::private_tempdir_in(exe.parent().unwrap(), ".agentio-update-")?;
    let dir = staging.path();
    let download = |bin: &str| {
        let (url, sha) = asset(release, bin)?;
        let (body, size) = github::download(url)?;
        stage(dir, body.into_reader(), sha, size)
    };
    eprintln!("Downloading update...");
    let cli = download("agentio")?;
    let worker = download("agentio-session")?;
    let tag = text(release, "tag_name");
    let expected = tag.strip_prefix('v').unwrap_or(tag);
    check_binary(dir, &cli, "agentio", expected)?;
    check_binary(dir, &worker, "agentio-session", expected)?;
    // The lock only coordinates agentio updaters. A separate installer
    // may have changed either path during the downloads or startup probes.
    installation.ensure_unchanged()?;
    eprintln!("Installing update...");
    replace(exe, cli, worker)
}
fn lock(dir: &Path) -> Result<fs::File> {
    let f = fs::File::open(dir)?;
    f.try_lock()
        .map_err(|_| api("Another update is in progress"))?;
    Ok(f)
}
// Do not hold the directory lock across a network check or an interactive
// prompt. Remember both directory entries and validate them under the lock.
#[derive(PartialEq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    changed: (i64, i64),
    size: u64,
}
impl FileIdentity {
    fn read(path: &Path) -> Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            // A rename can silently replace a FIFO or a socket. Only
            // ordinary binaries and links belong to this installation.
            Ok(m) if !m.is_file() && !m.is_symlink() => Err(api(format!(
                "Expected a regular file or symlink at {}",
                path.display()
            ))),
            Ok(m) => Ok(Some(Self {
                device: m.dev(),
                inode: m.ino(),
                changed: (m.ctime(), m.ctime_nsec()),
                size: m.len(),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(PartialEq)]
struct Installation {
    exe: std::path::PathBuf,
    cli: FileIdentity,
    worker: Option<FileIdentity>,
}
impl Installation {
    fn changed() -> Error {
        api("Installation changed while checking for updates. Run agentio update again")
    }

    fn capture() -> Result<Self> {
        let exe = executable()?;
        let cli = FileIdentity::read(&exe)?.ok_or_else(Self::changed)?;
        let worker = FileIdentity::read(&exe.with_file_name("agentio-session"))?;
        Ok(Self { exe, cli, worker })
    }

    fn ensure_unchanged(&self) -> Result<()> {
        if &Self::capture()? != self {
            return Err(Self::changed());
        }
        Ok(())
    }

    fn lock(&self) -> Result<fs::File> {
        let guard = lock(self.exe.parent().unwrap())?;
        self.ensure_unchanged()?;
        Ok(guard)
    }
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
    let installation = (!a.has("check")).then(Installation::capture);
    let release = Release::latest(30)?;
    let tag = release.version();
    let current = version(CURRENT);
    let next = version(tag);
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
    let Some(installation) = installation else {
        return Ok(());
    };
    let assets = release.assets()?;
    if !a.has("yes") {
        let answer = setup::question(&format!("Update from {CURRENT} to {tag}? [y/N] "), false)?;
        if !matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes") {
            eprintln!("Update cancelled");
            return Ok(());
        }
    }
    let installation = installation?;
    let _lock = installation.lock()?;
    if let Err(e) = install(&installation, &assets) {
        eprintln!(
            "\nAutomatic update failed. You can update manually:\n\n  https://github.com/plosson/agentio-rust/releases\n"
        );
        return Err(e);
    }
    println!("Successfully updated to version {tag}");
    Ok(())
}
fn due(state: &Value, now: i64) -> bool {
    state["lastCheck"]
        .as_f64()
        .is_none_or(|t| t > now as f64 || now as f64 - t >= 86_400_000.)
}

// Coordinate with other installations that share this configuration directory.
// The directory lock still protects the CLI/worker pair across distinct homes.
struct CheckLock {
    path: std::path::PathBuf,
    file: fs::File,
}
impl CheckLock {
    fn acquire(home: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(home)?;
        let path = home.join("update.lock");
        let mut pending = NamedTempFile::new_in(home)?;
        write!(pending, "{}", std::process::id())?;
        let file = match pending.persist_noclobber(&path) {
            Ok(f) => f,
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&path)?;
                if !meta.is_file()
                    || meta.modified()?.elapsed().unwrap_or_default() < Duration::from_secs(600)
                {
                    return Err(e.error);
                }
                fs::remove_file(&path)?;
                e.file.persist_noclobber(&path).map_err(|e| e.error)?
            }
            Err(e) => return Err(e.error),
        };
        Ok(Self { path, file })
    }
}
impl Drop for CheckLock {
    fn drop(&mut self) {
        // A slow update can outlive its lease. Do not remove its successor.
        if let (Ok(own), Ok(current)) = (self.file.metadata(), fs::symlink_metadata(&self.path))
            && (own.dev(), own.ino()) == (current.dev(), current.ino())
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn executable() -> Result<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(path) = env::var_os("UPDATE_TEST_EXE") {
        return Ok(path.into());
    }
    Ok(env::current_exe()?)
}
// Keep the previous inodes alive without leaving backup files behind on
// successful exec. Like the directory lock, these descriptors close on exec.
enum Previous {
    File(fs::File),
    Link(std::path::PathBuf),
    Missing,
}

impl Previous {
    fn capture(path: &Path) -> std::io::Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_symlink() => fs::read_link(path).map(Self::Link),
            Ok(meta) if meta.is_file() => fs::File::open(path).map(Self::File),
            Ok(_) => Err(std::io::Error::other("Expected an executable file")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::Missing),
            Err(e) => Err(e),
        }
    }

    fn restore(self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap();
        match self {
            Self::Missing => fs::remove_file(path),
            Self::Link(target) => {
                let tmp = paths::private_tempdir_in(dir, ".tmp")?;
                let link = tmp.path().join("link");
                std::os::unix::fs::symlink(target, &link)?;
                fs::rename(link, path)
            }
            Self::File(mut old) => {
                let mut tmp = NamedTempFile::new_in(dir)?;
                std::io::copy(&mut old, &mut tmp)?;
                tmp.as_file()
                    .set_permissions(fs::Permissions::from_mode(old.metadata()?.mode() & 0o777))?;
                tmp.as_file().sync_all()?;
                tmp.persist(path).map_err(|e| e.error)?;
                Ok(())
            }
        }
    }
}

fn automatic(home: &Path) -> Result<()> {
    let installation = Installation::capture()?;
    let Ok(_guard) = installation.lock() else {
        return Ok(());
    };
    let exe = &installation.exe;
    let dir = exe.parent().unwrap();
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
    crate::cli::paths::test_writable(&home.join("update.lock"), "update lock")?;
    let Ok(check_lock) = CheckLock::acquire(home) else {
        return Ok(());
    };
    crate::cli::paths::test_writable(&file, "update state")?;
    crate::store::private(
        &file,
        format!("{{\"lastCheck\":{now}}}\n").as_bytes(),
        false,
    )?;
    let release = Release::latest(3)?;
    let tag = release.version();
    let next = version(tag);
    let current = version(CURRENT);
    if next <= current {
        return Ok(());
    }
    if next[0] > current[0] {
        eprintln!("agentio {tag} is available (major version). Run: agentio update");
        return Ok(());
    }
    let assets = release.assets()?;
    let worker = exe.with_file_name("agentio-session");
    let previous_cli = Previous::capture(exe)?;
    let previous_worker = Previous::capture(&worker)?;
    eprintln!("Updating agentio {CURRENT} -> {tag}...");
    install(&installation, &assets)?;
    drop(check_lock);
    eprintln!("Updated agentio to {tag}");
    let launch = std::process::Command::new(exe)
        .env("AGENTIO_AUTO_UPDATED", "1")
        .args(env::args_os().skip(1))
        .exec();
    // exec only returns on failure. Restore both paths under the installation
    // lock before continuing the requested command in the original process.
    let cli_result = previous_cli.restore(exe);
    let worker_result = previous_worker.restore(&worker);
    if let Err(e) = cli_result.and(worker_result) {
        return Err(api(format!(
            "Could not launch {tag}: {launch}. Could not restore installation: {e}"
        )));
    }
    Err(api(format!(
        "Could not launch {tag}: {launch}. Restored previous installation"
    )))
}
fn disabled(path: &[impl AsRef<str>]) -> bool {
    path.iter()
        .any(|s| matches!(s.as_ref(), "update" | "daemon"))
        || ["CI", "AGENTIO_NO_AUTO_UPDATE", "AGENTIO_AUTO_UPDATED"]
            .iter()
            .any(|s| env::var_os(s).is_some_and(|v| !v.is_empty()))
}
pub fn maybe(path: &[impl AsRef<str>]) {
    if option_env!("AGENTIO_RELEASE_BUILD") != Some("1")
        || env::var("NODE_ENV").as_deref() == Ok("test")
        || disabled(path)
    {
        return;
    }
    if let Some(home) = crate::config_dir()
        && let Err(e) = automatic(&home)
    {
        eprintln!(
            "agentio: automatic update skipped: {}",
            e.1.lines().next().unwrap_or_default()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_lock_preserves_new_owner() {
        let dir = tempfile::tempdir().unwrap();
        let lock = CheckLock::acquire(dir.path()).unwrap();
        assert!(CheckLock::acquire(dir.path()).is_err());
        let path = dir.path().join("update.lock");
        fs::remove_file(&path).unwrap();
        fs::write(&path, "successor").unwrap();
        drop(lock);
        assert_eq!(fs::read_to_string(path).unwrap(), "successor");
    }
    #[test]
    fn release_policy() {
        assert!(version("v3.10.0") > version("3.9.9"));
        assert_eq!(version("v3.10.1-dev"), version("3.10"));
        assert_eq!(version("3.10.1.2"), version("3.10.1"));
        assert_eq!(version("nightly"), [0.; 3]);
        assert!(!due(&json!({"lastCheck":1}), 86_400_000));
        assert!(due(&json!({"lastCheck":1}), 86_400_001));
        assert!(due(&json!({"lastCheck":1}), 0));
        let name = format!("agentio-{}", platform().unwrap());
        let release = json!({"tag_name":"v1.2.3","assets":[{
            "name":name,
            "browser_download_url":format!("https://github.com/plosson/agentio/releases/download/v1.2.3/{name}"),
            "digest":format!("sha256:{}", "a".repeat(64))
        }]});
        assert_eq!(
            asset(&release, "agentio").unwrap_err().1,
            "Unexpected release URL"
        );
    }
    #[test]
    fn restore_after_failed_launch() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let path = d.join("worker");
        let missing = Previous::capture(&path).unwrap();
        fs::write(&path, "new").unwrap();
        missing.restore(&path).unwrap();
        assert!(!path.exists());

        std::os::unix::fs::symlink("previous", &path).unwrap();
        let link = Previous::capture(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "new").unwrap();
        link.restore(&path).unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), Path::new("previous"));
        fs::remove_file(&path).unwrap();

        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        let previous = Previous::capture(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "new").unwrap();
        previous.restore(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o750);
    }

    #[test]
    fn verified_pair_and_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let cli = d.join("agentio");
        let worker = d.join("agentio-session");
        fs::write(&worker, "original").unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o600)).unwrap();
        let make =
            |s: &str| stage(d, s.as_bytes(), &format!("{:x}", Sha256::digest(s)), 0).unwrap();
        assert!(stage(d, "corrupt".as_bytes(), "abc", 0).is_err());
        let bytes = b"short";
        let digest = format!("{:x}", Sha256::digest(bytes));
        let short = stage(d, bytes.as_slice(), &digest, 6).unwrap_err();
        assert_eq!(short.1, crate::services::incomplete_body().1);
        fs::create_dir(&cli).unwrap();
        assert!(replace(&cli, make("cli"), make("worker")).is_err());
        assert_eq!(fs::read_to_string(&worker).unwrap(), "original");
        fs::remove_dir(&cli).unwrap();
        replace(&cli, make("cli"), make("worker")).unwrap();
        assert_eq!(fs::read_to_string(cli).unwrap(), "cli");
        assert_eq!(fs::metadata(&worker).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::read_to_string(worker).unwrap(), "worker");
    }
}

#[cfg(test)]
mod comparison {
    use super::*;
    #[test]
    #[ignore = "spawned only inside the Docker release fixture"]
    fn fixture() {
        assert!(Path::new("/.dockerenv").exists());
        let home = crate::config_dir().unwrap();
        assert!(home.starts_with("/tmp"));
        assert_eq!(executable().unwrap(), home.join("agentio"));
        assert!(
            env::var("UPDATE_FIXTURE")
                .unwrap()
                .starts_with("http://127.0.0.1:")
        );
        let args: Vec<String> = serde_json::from_str(&env::var("UPDATE_ARGS").unwrap()).unwrap();
        println!("BEGIN OUTPUT");
        if args.is_empty() {
            let path: Vec<String> =
                serde_json::from_str(&env::var("UPDATE_PATH").unwrap_or_else(|_| "[]".into()))
                    .unwrap();
            if !disabled(&path)
                && let Err(e) = automatic(&home)
            {
                eprintln!(
                    "agentio: automatic update skipped: {}",
                    e.1.lines().next().unwrap_or_default()
                )
            }
        } else {
            crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
        }
        std::process::exit(0);
    }
    #[test]
    #[ignore = "requires Docker with the pinned Bun reference"]
    fn compare_bun_update() {
        let staging = tempfile::tempdir().unwrap();
        for name in ["agentio", "agentio-session"] {
            let path = env::current_dir()
                .unwrap()
                .join("target/release")
                .join(name);
            check_binary(staging.path(), &path, name, CURRENT).unwrap();
        }
        let status = std::process::Command::new("bun")
            .arg("tests/update.ts")
            .env("RUST_TEST_BIN", env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
