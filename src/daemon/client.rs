//! Discovery for status, doctor and local session clients.
use super::*;

pub(crate) fn running(home: &Path) -> Option<Value> {
    let record: Value = serde_json::from_slice(&fs::read(home.join("daemon.json")).ok()?).ok()?;
    record["url"].as_str()?;
    let pid = i32::try_from(record["pid"].as_u64()?)
        .ok()
        .filter(|n| *n > 0)?;
    let id = rustix::process::Pid::from_raw(pid)?;
    matches!(
        rustix::process::test_kill_process(id),
        Ok(()) | Err(rustix::io::Errno::PERM)
    )
    .then_some(record)
}

fn health(home: &Path) -> (String, Option<Value>) {
    let record = running(home).unwrap_or_default();
    let url = record["url"].as_str().unwrap_or("http://127.0.0.1:7890");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .max_redirects(0)
        .build()
        .into();
    let health = agent
        .get(format!("{url}/health"))
        .call()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|mut r| r.body_mut().read_json::<Value>().ok())
        .filter(|v| !v.is_null());
    (url.to_owned(), health)
}

pub(crate) fn diagnostic(home: &Path) -> &'static str {
    match health(home).1 {
        None => "! Daemon             — not running\n    fix: agentio daemon start",
        Some(v) if v["locked"] == true => "! Daemon             — running, vault locked",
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
        println!("{out}");
    } else {
        println!("{}", diagnostic(home));
    }
}
