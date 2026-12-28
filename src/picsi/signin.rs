use super::*;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const IMPORT: &str =
    "Use agentio picsi profile add --token to paste an existing Picsi session instead";

fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AGENTIO_CHROME").filter(|s| !s.is_empty()) {
        let path = std::path::absolute(path).ok()?;
        return paths::executable(&path).then_some(path);
    }
    for path in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ] {
        if paths::executable(Path::new(path)) {
            return Some(path.into());
        }
    }
    let path = std::env::var_os("PATH")?;
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "msedge",
    ] {
        if let Some(found) = paths::on_path(name, &path) {
            return Some(found);
        }
    }
    None
}

// This process owns only the temporary sign-in window. Session import is
// explicit and never reads a browser profile, cookies, or network traffic.
struct Window {
    child: Child,
    _profile: tempfile::TempDir,
}
impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Window {
    fn open(hint: &str) -> Result<Self> {
        eprintln!(
            "Opening a separate Picsi sign-in window. Sign in with Discord, then return here."
        );
        eprintln!(
            "This window is separate from your normal browser profile and closes when sign-in finishes."
        );
        let browser = find_browser().ok_or_else(|| {
            config(format!(
                "Picsi sign-in needs Chrome, Chromium or Edge\nSuggestion: {hint}, or set AGENTIO_CHROME to your browser executable"
            ))
        })?;
        let profile = paths::private_tempdir("agentio-picsi-signin-")?;
        let mut cmd = Command::new(browser);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("AGENTIO_") {
                cmd.env_remove(key);
            }
        }
        let child = cmd
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-extensions",
                "--disable-sync",
                "--new-window",
                "https://www.picsi.ai/studio",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| {
                Error(
                    "AUTH_FAILED",
                    format!("Could not open the Picsi sign-in window\nSuggestion: {hint}"),
                )
            })?;
        Ok(Self {
            child,
            _profile: profile,
        })
    }
}
pub(super) fn session(a: &Args) -> Result<String> {
    let spec = json!({"label":"Picsi session token", "kind":"secret"});
    if a.has("token") || a.has("no-browser") {
        let bare = a
            .supplied
            .iter()
            .rev()
            .find(|(key, _)| key == "token")
            .is_some_and(|(_, bare)| *bare);
        return setup::answer_or_ask(&spec, if bare { None } else { a.get("token") });
    }
    let retry;
    let hint = if a.path.last().is_some_and(|op| op == "reauth") {
        let name = match a.pos.get(1) {
            None => String::new(),
            Some(id) if !id.starts_with('-') && !id.contains(char::is_control) => {
                format!(" '{}'", id.replace('\'', "'\\''"))
            }
            Some(_) => " <profile>".into(),
        };
        retry = format!("Retry with agentio profile reauth picsi{name} --no-browser to renew the existing profile");
        retry.as_str()
    } else {
        IMPORT
    };
    let mut window = Window::open(hint)?;
    eprintln!("Paste your Picsi session token here to finish. Do not enter a Discord token.");
    let deadline = Instant::now() + Duration::from_secs(180);
    let value = setup::pending_secret(text(&spec, "label"), || {
        let fail = |reason: &str| Error("AUTH_FAILED", format!("{reason}\nSuggestion: {hint}"));
        if window.child.try_wait()?.is_some() {
            return Err(fail(
                "The Picsi sign-in window was closed before sign-in completed",
            ));
        }
        if Instant::now() >= deadline {
            return Err(fail("Picsi sign-in timed out"));
        }
        Ok(())
    })?;
    setup::answer_or_ask(&spec, Some(&value))
}
