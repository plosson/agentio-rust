//! Discovery for status, doctor and local session clients.
use super::*;
use crate::services::{
    self,
    fields::Shape::{Display, Keep, Object, Output},
};

fn read_record(home: &Path) -> Option<(i32, Value)> {
    let raw = fs::read_to_string(home.join("daemon.json")).ok()?;
    let record = Object(&[("url", Keep), ("pid", Keep), ("token", Keep)])
        .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
        .ok()?;
    record["url"].as_str()?;
    // JSON numbers such as 123.0 are integer PIDs in the Bun client.
    let pid = record["pid"].as_f64()?;
    if pid.fract() != 0.0 || !(1.0..=f64::from(i32::MAX)).contains(&pid) {
        return None;
    }
    Some((pid as i32, record))
}

pub(crate) fn running(home: &Path) -> Option<Value> {
    let (pid, record) = read_record(home)?;
    let id = rustix::process::Pid::from_raw(pid)?;
    matches!(
        rustix::process::test_kill_process(id),
        Ok(()) | Err(rustix::io::Errno::PERM)
    )
    .then_some(record)
}

// The daemon record is replaced atomically, so its inode cannot serve as
// the lock. Keep a stable private lock independent of both the vault writer
// and supervisors that hold a lock on the config directory itself.
fn discovery_lock(home: &Path) -> Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = home.join("rust-daemon.lock");
    paths::test_writable(&path, "daemon lock")?;
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(config("Invalid daemon lock file"));
    }
    // Discovery is best effort. A stalled publisher must not prevent
    // serving requests or completing shutdown.
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::Error(err)) => return Err(err.into()),
            Err(fs::TryLockError::WouldBlock) => {
                if start.elapsed() >= Duration::from_millis(500) {
                    return Err(config("Daemon record is busy"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// A successful publication owns cleanup on all exit paths.
pub(super) struct Registration<'a>(&'a Path);

impl<'a> Registration<'a> {
    pub fn publish(
        home: &'a Path,
        url: &str,
        token: &str,
        cancelled: impl FnOnce() -> bool,
    ) -> Result<Option<Self>> {
        let path = home.join("daemon.json");
        paths::test_writable(&path, "daemon record")?;
        let _lock = discovery_lock(home)?;
        if cancelled() {
            return Ok(None);
        }
        let info = json!({"url":url,"pid":std::process::id(),"token":token});
        crate::store::private(&path, format!("{info}\n").as_bytes(), false)?;
        Ok(Some(Self(home)))
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let path = self.0.join("daemon.json");
        if paths::test_writable(&path, "daemon record").is_ok()
            && let Ok(_lock) = discovery_lock(self.0)
            && read_record(self.0).is_some_and(|(pid, _)| pid as u32 == std::process::id())
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn health(home: &Path, json: bool) -> (String, Option<JsonDocument>) {
    let record = running(home).unwrap_or_default();
    let url = record["url"].as_str().unwrap_or("http://127.0.0.1:7890");
    // This public probe sends no daemon token, including on redirects.
    let health = services::request_following_redirects(
        "GET",
        &format!("{url}/health"),
        None,
        &Value::Null,
        "*/*",
        Duration::from_millis(1500),
        services::FETCH_REDIRECT_LIMIT,
    )
    .ok()
    .filter(|r| r.status().is_success())
    .and_then(|mut r| r.body_mut().read_to_vec().ok())
    .and_then(|bytes| {
        let raw = services::fetch_text(&bytes);
        JsonDocument::project(&raw, |safe| {
            let raw = safe.trim_start_matches([' ', '\t', '\r', '\n']);
            // Older daemons can return a scalar. Its truthiness determines
            // reachability, even when it has no status fields.
            if !raw.starts_with('{') {
                return Display.read(raw);
            }
            if json {
                Object(&[("locked", Output), ("uptime", Output)]).read(raw)
            } else {
                Object(&[("locked", Display)]).read(raw)
            }
        })
        .ok()
    })
    .filter(|doc| js_truthy(&doc.value));
    (url.to_owned(), health)
}

pub(crate) fn diagnostic(home: &Path) -> &'static str {
    match health(home, false).1 {
        None => "! Daemon             — not running\n    fix: agentio daemon start",
        Some(v) if js_truthy(&v.value["locked"]) => "! Daemon             — running, vault locked",
        Some(_) => "✓ Daemon             — running",
    }
}

pub(crate) fn status(home: &Path, json: bool) {
    if json {
        let (url, health) = health(home, true);
        let running = health.is_some();
        let doc = health.unwrap_or_else(|| Value::Null.into());
        let url = doc.literal(&url.into());
        let mut out = json!({"v":1,"event":"daemon","running":running,"url":url});
        for field in ["locked", "uptime"] {
            if let Some(value) = doc.value.get(field) {
                out[field] = value.clone();
            }
        }
        println!("{}", doc.render_part(&out, false));
    } else {
        println!("{}", diagnostic(home));
    }
}
