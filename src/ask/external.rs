use crate::cli::*;
use std::{
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Follow os.tmpdir() on Unix, including callers that only set TMP or TEMP.
/// Keep absolute paths across the working-directory change in the child.
pub(crate) fn workspace(prefix: &str) -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    let root = ["TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    // Name the candidate here so a failed mkdtemp can report its path.
    // TempDir still creates it exclusively and owns recursive cleanup.
    let mut retries = 10;
    loop {
        let suffix: String = crate::keys::random::<9>()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(6)
            .collect();
        if suffix.len() != 6 {
            continue;
        }
        let name = format!("{prefix}{suffix}");
        match tempfile::Builder::new()
            .prefix(&name)
            .rand_bytes(0)
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(&root)
        {
            Ok(dir) => return Ok(dir),
            Err(e) if retries > 0 && e.kind() == std::io::ErrorKind::AlreadyExists => retries -= 1,
            Err(e) => return Err(paths::file_error(&root.join(name), "mkdtemp", e)),
        }
    }
}

pub enum Tool {
    Claude,
    Codex,
}
impl Tool {
    pub(crate) fn info(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Claude => (
                "claude",
                "Claude Code",
                "curl -fsSL https://claude.ai/install.sh | bash",
            ),
            Self::Codex => ("codex", "Codex", "npm i -g @openai/codex"),
        }
    }
    pub fn path(&self) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        paths::on_path(self.info().0, &path)
    }
    pub fn command(&self) -> Result<Command> {
        let (name, label, install) = self.info();
        let path=self.path().ok_or_else(||config(format!("The {name} CLI ({label}) is not installed on this machine; agentio runs it with the profile's credentials\nSuggestion: Install it with `{install}`, check with `{name} --version`, then run the same agentio command again")))?;
        Ok(Command::new(path))
    }
    pub fn prompt_command(&self, home: &std::path::Path) -> Result<Command> {
        let mut command = self.command()?;
        command.env_clear().env("HOME", home);
        // Keep network and locale settings without exposing vault variables,
        // unrelated credentials or provider endpoint overrides.
        for key in [
            "PATH",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TERM",
            "TMPDIR",
            "TZ",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "NODE_EXTRA_CA_CERTS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        Ok(command)
    }
    pub fn run(&self, command: &mut Command, input: String) -> Result<Output> {
        run(command, input, self.info().0, Duration::from_secs(600))
    }
}

// Read both streams while writing the prompt. A grandchild can outlive the
// vendor CLI with a pipe open, so the same deadline covers exit and EOF.
fn run(command: &mut Command, input: String, name: &str, timeout: Duration) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            paths::file_error(std::path::Path::new(command.get_program()), "posix_spawn", e)
        })?;
    let deadline = Instant::now() + timeout;
    let mut pipe = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = pipe.write_all(input.as_bytes());
    });
    let (tx, rx) = mpsc::channel();
    let streams: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    for (index, mut stream) in streams.into_iter().enumerate() {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut data = Vec::new();
            let read = stream.read_to_end(&mut data);
            let _ = tx.send((index, read.map(|_| data)));
        });
    }
    drop(tx);
    let mut buffers = [Vec::new(), Vec::new()];
    let result = (|| {
        let expired = || {
            Error(
                "API_ERROR",
                format!(
                    "{name} did not answer within {} seconds\nSuggestion: Try a shorter prompt, or retry",
                    timeout.as_secs()
                ),
            )
        };
        for _ in 0..2 {
            let (index, bytes) = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| expired())?;
            buffers[index] = bytes?;
        }
        loop {
            if let Some(status) = child.try_wait()? {
                let [stdout, stderr] = buffers;
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            if Instant::now() >= deadline {
                return Err(expired());
            }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_pipes_and_deadline() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 200000 /dev/zero >&2; cat"]);
        let out = run(
            &mut cmd,
            "x".repeat(200000),
            "fixture",
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!((out.stdout.len(), out.stderr.len()), (200000, 200000));
        for script in [
            "exec sleep 2",
            "sleep 2 & exit 0",
            "exec 1>&- 2>&-; exec sleep 2",
        ] {
            let start = Instant::now();
            let err = run(
                Command::new("sh").args(["-c", script]),
                String::new(),
                "fixture",
                Duration::from_millis(100),
            )
            .unwrap_err();
            assert_eq!(err.0, "API_ERROR");
            assert!(start.elapsed() < Duration::from_secs(1));
        }
    }
}
