use super::*;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const IMPORT: &str =
    "Use agentio picsi profile add --token to paste an existing Picsi session instead";

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    path.is_file()
}

fn find_browser() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AGENTIO_CHROME").filter(|s| !s.is_empty()) {
        let path = PathBuf::from(path);
        return executable(&path).then_some(path);
    }
    for path in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ] {
        if executable(Path::new(path)) {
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
        if let Some(found) = std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(name))
            .find(|p| executable(p))
        {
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
    fn open() -> Result<Self> {
        eprintln!(
            "Opening a separate Picsi sign-in window. Sign in with Discord, then return here."
        );
        eprintln!(
            "This window is separate from your normal browser profile and closes when sign-in finishes."
        );
        let browser=find_browser().ok_or_else(||config(format!("Picsi sign-in needs Chrome, Chromium or Edge\nSuggestion: {IMPORT}, or set AGENTIO_CHROME to your browser executable")))?;
        let profile = tempfile::Builder::new()
            .prefix("agentio-picsi-signin-")
            .tempdir()?;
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
                    format!("Could not open the Picsi sign-in window\nSuggestion: {IMPORT}"),
                )
            })?;
        Ok(Self {
            child,
            _profile: profile,
        })
    }
}
pub(super) fn session(a: &Args) -> Result<String> {
    if let Some(raw) = a.get("token").filter(|v| *v != "true") {
        return Ok(raw.trim().into());
    }
    let _window = if a.has("token") || a.has("no-browser") {
        None
    } else {
        let window = Window::open()?;
        eprintln!("Paste your Picsi session token here to finish. Do not enter a Discord token.");
        Some(window)
    };
    prompt("Picsi session token", true)
}
