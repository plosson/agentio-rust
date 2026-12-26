//! Discovery for status, doctor and local session clients.
use super::*;

fn read_record(home: &Path) -> Option<(i32, Value)> {
    let record: Value = serde_json::from_slice(&fs::read(home.join("daemon.json")).ok()?).ok()?;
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

/// A successful publication owns cleanup on all exit paths. Serialize
/// the ownership check and unlink with other local daemon publications.
/// Never take the vault writer lock just to update discovery.
pub(super) struct Registration<'a>(&'a Path);

impl<'a> Registration<'a> {
    pub fn publish(home: &'a Path, url: &str, token: &str) -> Result<Self> {
        let path = home.join("daemon.json");
        paths::test_writable(&path, "daemon record")?;
        let info = json!({"url":url,"pid":std::process::id(),"token":token});
        let directory = fs::File::open(home)?;
        directory.lock()?;
        crate::store::private(&path, format!("{info}\n").as_bytes(), false)?;
        Ok(Self(home))
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let path = self.0.join("daemon.json");
        if paths::test_writable(&path, "daemon record").is_ok()
            && let Ok(directory) = fs::File::open(self.0)
            && directory.lock().is_ok()
            && read_record(self.0).is_some_and(|(pid, _)| pid as u32 == std::process::id())
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn health(home: &Path) -> (String, Option<Value>) {
    let record = running(home).unwrap_or_default();
    let url = record["url"].as_str().unwrap_or("http://127.0.0.1:7890");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        // This public probe sends no daemon token. Keep one timeout for
        // the complete Fetch redirect chain, including the response body.
        .max_redirects(126) // Bun stops after 127 requests, counting the first GET.
        .build()
        .into();
    let health = agent
        .get(format!("{url}/health"))
        .call()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|mut r| r.body_mut().read_to_vec().ok())
        .and_then(|bytes| serde_json::from_str(&crate::services::fetch_text(&bytes)).ok())
        .filter(js_truthy);
    (url.to_owned(), health)
}

pub(crate) fn diagnostic(home: &Path) -> &'static str {
    match health(home).1 {
        None => "! Daemon             — not running\n    fix: agentio daemon start",
        Some(v) if js_truthy(&v["locked"]) => "! Daemon             — running, vault locked",
        Some(_) => "✓ Daemon             — running",
    }
}

pub(crate) fn status(home: &Path, json: bool) {
    if json {
        let (url, health) = health(home);
        let mut out = json!({"v":1,"event":"daemon","running":health.is_some(),"url":url});
        if let Some(v) = health {
            for field in ["locked", "uptime"] {
                if let Some(value) = v.get(field) {
                    out[field] = value.clone();
                }
            }
        }
        println!("{}", js_json(&out, false));
    } else {
        println!("{}", diagnostic(home));
    }
}
