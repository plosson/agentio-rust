//! Discovery for status, doctor and local session clients.
use super::*;

pub(crate) fn running(home: &Path) -> Option<Value> {
    let record: Value = serde_json::from_slice(&fs::read(home.join("daemon.json")).ok()?).ok()?;
    record["url"].as_str()?;
    // JSON numbers such as 123.0 are integer PIDs in the Bun client.
    let pid = record["pid"].as_f64()?;
    if pid.fract() != 0.0 || !(1.0..=f64::from(i32::MAX)).contains(&pid) {
        return None;
    }
    let id = rustix::process::Pid::from_raw(pid as i32)?;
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
        .and_then(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
        })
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
        println!("{out}");
    } else {
        println!("{}", diagnostic(home));
    }
}
