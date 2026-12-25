use super::*;

fn page(target: &Value, title: &str, message: &str) -> Result<()> {
    if target.is_null() {
        return Err(Error("NOT_FOUND", "No restart notification is set".into()));
    }
    crate::pagerio::post(
        text(target, "url"),
        Some(json!({"title":title,"message":message,"url":format!("{}/ui",text(target,"hubUrl"))})),
        None,
    )?;
    Ok(())
}

// The hub can page its owner while the vault is locked. The copy of the
// target in the passkey store is private, including on failure.
fn boot_outcome(home: &Path, unlocked: bool) -> String {
    if unlocked {
        return "unlocked".into();
    }
    let file = match load(home) {
        Ok(file) => file,
        Err(e) => return format!("failed reason=store code={}", e.0),
    };
    let target = &file["notify"];
    if target.is_null() {
        return "no-target".into();
    }
    if crate::pagerio::parse_url(text(target, "url")).is_err() {
        return "failed reason=store".into();
    }
    match page(target, "agentio hub restarted", "Tap to unlock the vault.") {
        Ok(()) => "sent".into(),
        Err(e) => {
            let reason = if e.0 == "NETWORK_ERROR" {
                "network"
            } else {
                "pager"
            };
            format!("failed reason={reason} code={}", e.0)
        }
    }
}

pub(in crate::daemon) fn page_on_boot(home: &Path, unlocked: bool, json: bool) {
    let dir = home.to_owned();
    std::thread::spawn(move || {
        let outcome = boot_outcome(&dir, unlocked);
        let line = format!("{} boot-page outcome={outcome}", now());
        if json {
            eprintln!("{line}")
        } else {
            println!("{line}")
        }
    });
}

/// An authorized delivery owns only a snapshot of the notification target.
/// Keep the browser request on the daemon loop to check the session again
/// before returning any diagnostics from the pager.
pub(in crate::daemon) struct TestPage {
    pub sid: String,
    worker: std::thread::JoinHandle<Result<()>>,
}

impl TestPage {
    pub fn start(vault: VaultRef<'_>, sid: String) -> Result<Self> {
        let target = load_for(vault)?["notify"].take();
        if target.is_null() {
            return Err(Error("NOT_FOUND", "No restart notification is set".into()));
        }
        let worker = std::thread::Builder::new().spawn(move || {
            page(
                &target,
                "agentio test",
                "Pages like this arrive when the hub restarts locked.",
            )
        })?;
        Ok(Self { sid, worker })
    }
    pub fn ready(&self) -> bool {
        self.worker.is_finished()
    }
    pub fn finish(self) -> (u16, Value) {
        match self
            .worker
            .join()
            .unwrap_or_else(|_| Err(config("Notification worker stopped")))
        {
            Ok(()) => (204, Value::Null),
            Err(error) => error_response(error),
        }
    }
}
