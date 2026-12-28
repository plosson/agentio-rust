use crate::{cli::*, google::query};
use std::net::TcpListener;
use std::time::{Duration, Instant};

pub(crate) mod desktop;

// GitHub may pick port 3000, which Google requires for its callback.
#[cfg(test)]
pub(crate) static CALLBACK_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Raw, form-encoded, URI-encoded and JSON-escaped versions of a secret.
pub(crate) fn secret_forms(secret: &str) -> [String; 4] {
    let escaped = serde_json::to_string(secret).unwrap();
    [
        secret.to_owned(),
        url::form_urlencoded::byte_serialize(secret.as_bytes()).collect(),
        crate::services::encode_component(secret),
        escaped[1..escaped.len() - 1].to_owned(),
    ]
}

/// A token endpoint can echo either the decoded grant or a fragment of
/// the posted form. Match longer values first when one token prefixes another.
pub(crate) fn redact<'a>(detail: String, secrets: impl IntoIterator<Item = &'a str>) -> String {
    redact_with(detail, secrets, "[redacted]")
}
pub(crate) fn redact_with<'a>(
    mut detail: String,
    secrets: impl IntoIterator<Item = &'a str>,
    placeholder: &str,
) -> String {
    let mut variants = Vec::new();
    for secret in secrets.into_iter().filter(|v| !v.is_empty()) {
        variants.extend(secret_forms(secret));
    }
    variants.sort_unstable_by_key(|s| std::cmp::Reverse(s.len()));
    variants.dedup();
    for variant in variants {
        detail = detail.replace(&variant, placeholder);
    }
    detail
}

/// A failed exchange can include newly issued tokens as well as the
/// submitted credentials. Never print an unreadable object or a grant,
/// even if its keys or values were escaped in the wire representation.
pub(crate) fn token_diagnostic<'a>(
    raw: &str,
    private: impl IntoIterator<Item = &'a str>,
) -> String {
    fn contains_grant(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(fields) => fields.iter().any(|(key, value)| {
                matches!(key.as_str(), "access_token" | "refresh_token" | "id_token")
                    || contains_grant(value)
            }),
            serde_json::Value::Array(items) => items.iter().any(contains_grant),
            _ => false,
        }
    }
    if raw.trim_start().starts_with(['{', '['])
        && !parse_bounded(raw.as_bytes()).is_ok_and(|value| !contains_grant(&value))
    {
        return "[redacted]".into();
    }
    redact(raw.to_owned(), private)
}

#[test]
fn token_diagnostics_hide_unreadable_or_issued_grants() {
    for raw in [
        r#"{"access_token":"new""#,
        r#"[{"refresh\u005ftoken":"new"}]"#,
        r#"{"data":{"id_token":"new"}}"#,
    ] {
        assert_eq!(token_diagnostic(raw, []), "[redacted]");
    }
    assert_eq!(
        token_diagnostic(r#"{"error":"denied old"}"#, ["old"]),
        r#"{"error":"denied [redacted]"}"#
    );
}

pub(crate) fn private_fields<'a>(fields: &'a [(&str, &'a str)]) -> impl Iterator<Item = &'a str> {
    fields.iter().filter_map(|&(key, value)| {
        matches!(
            key,
            "code" | "code_verifier" | "refresh_token" | "client_secret"
        )
        .then_some(value)
    })
}

#[test]
fn redact_reflected_grants() {
    let fields = [
        ("client_id", "public"),
        ("code", "a+b"),
        ("code_verifier", "a+b/c d"),
        ("client_secret", r"p\q"),
    ];
    let detail = r"public a+b/c d a%2Bb%2Fc+d a%2Bb%2Fc%20d p\\q a+b".to_owned();
    assert_eq!(
        redact(detail, private_fields(&fields)),
        "public [redacted] [redacted] [redacted] [redacted] [redacted]"
    );
}

/// All first-party OAuth clients use the same RFC 7636 S256 pair.
pub(crate) fn pkce() -> (String, String) {
    let verifier = crate::keys::random::<64>();
    let challenge = pkce_challenge(&verifier);
    (verifier, challenge)
}
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The printed URL remains usable on a headless machine. Never pass a URL
/// through a shell or open a local file supplied by an authorization server.
pub(crate) fn launch_browser(raw: &str) -> bool {
    use std::process::{Command, Stdio};
    let Ok(url) = url::Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let Some(path) = std::env::var_os("PATH").and_then(|path| paths::on_path(opener, &path)) else {
        return false;
    };
    let mut cmd = Command::new(path);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("AGENTIO_") {
            cmd.env_remove(key);
        }
    }
    let Ok(mut child) = cmd
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

// A browser can resolve localhost to either loopback address. Reserve both
// before constructing the URL, without exposing the callback on the LAN.
pub(crate) struct Listeners {
    ipv4: TcpListener,
    ipv6: Option<TcpListener>,
}

impl Listeners {
    pub(crate) fn port(&self) -> std::io::Result<u16> {
        Ok(self.ipv4.local_addr()?.port())
    }

    fn bind(host: &str, port: u16) -> std::io::Result<Self> {
        use std::io::ErrorKind;
        let ipv4 = TcpListener::bind(("127.0.0.1", port))?;
        let ipv6 = if host == "localhost" {
            match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)) {
                Ok(socket) => Some(socket),
                Err(e) if matches!(e.kind(), ErrorKind::AddrNotAvailable | ErrorKind::Unsupported)
                    || e.raw_os_error() == Some(rustix::io::Errno::AFNOSUPPORT.raw_os_error()) =>
                {
                    None
                }
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        Ok(Self { ipv4, ipv6 })
    }
}

// Reserve the socket while building the authorization URL so another
// process cannot claim the chosen port between discovery and use.
pub(crate) fn listen(service: &str, host: &str, port: u16) -> Result<Listeners> {
    let bind = |port| {
        // tiny_http releases its accept sockets asynchronously. A declined
        // login can immediately start the next profile on the same port.
        // Retry only address conflicts, with a bounded delay per candidate.
        let mut result = Listeners::bind(host, port);
        for delay in [1, 4, 10] {
            if !matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::AddrInUse) {
                break;
            }
            std::thread::sleep(Duration::from_millis(delay));
            result = Listeners::bind(host, port);
        }
        result
    };
    if port == 0 {
        return (3000..=3010).find_map(|p| bind(p).ok()).ok_or_else(|| {
            Error(
                "UNKNOWN_ERROR",
                "No available port found in range 3000-3010".into(),
            )
        });
    }
    bind(port).map_err(|e|{
        if e.kind()==std::io::ErrorKind::AddrInUse {
            config(format!("{service} sign-in needs port {port} on {host}, and another program is using it\nSuggestion: Stop the program using {host}:{port}, then try again"))
        }else{config(e.to_string())}
    })
}

pub fn authorize(
    svc: &str,
    manual: bool,
    port: u16,
    base: &str,
    mut params: Vec<(&str, String)>,
) -> Result<(String, String)> {
    let host = "localhost";
    let listener = listen(svc, host, port)?;
    let port = listener.port()?;
    let path = if svc == "ChatGPT" {
        "/auth/callback"
    } else {
        "/callback"
    };
    let redirect = format!("http://{host}:{port}{path}");
    let state = crate::crypto::random_key();
    params.push(("redirect_uri", redirect.clone()));
    params.push(("state", state.clone()));
    let auth = query(base, &params);
    let code = wait(listener, &redirect, svc, &auth, manual, |raw, pasted| {
        parse_redirect(svc, raw, &redirect, &state, pasted)
    })?;
    Ok((code, redirect))
}

pub(crate) fn wait<T>(
    listener: Listeners,
    redirect: &str,
    svc: &str,
    auth: &str,
    manual: bool,
    parse: impl FnOnce(&str, bool) -> Result<T>,
) -> Result<T> {
    let callback = Callback::start(listener, redirect, svc, auth, manual)?;
    wait_for_answer(callback, RedirectInput::start()?, parse)
}

fn wait_for_answer<T>(
    callback: Callback,
    mut input: RedirectInput,
    parse: impl FnOnce(&str, bool) -> Result<T>,
) -> Result<T> {
    // tiny_http waits on a queue, not a pollable descriptor. Closing this
    // socket wakes the same poll that waits for pasted input. Only the main
    // thread ever reads stdin, so cancellation cannot steal a later answer.
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (wake, ready) = UnixStream::pair()?;
    let stopped = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let browser = std::thread::Builder::new().spawn_scoped(scope, || {
            let _wake_on_exit = wake;
            while !stopped.load(Ordering::Acquire) {
                if let Some(incoming) = callback.poll(Duration::from_secs(300))? {
                    return Ok(incoming);
                }
            }
            Err(sign_in_failed("OAuth listener stopped"))
        })?;
        // Unblock the listener on every paste or input error before the
        // scope joins it, including when the prompt unwinds.
        struct Stop<'a>(&'a AtomicBool, &'a tiny_http::Server);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
                self.1.unblock();
            }
        }
        let _stop = Stop(&stopped, &callback.server);
        while input.reading {
            use rustix::event::{PollFd, PollFlags, poll};
            let stdin = std::io::stdin();
            let mut fds = [
                PollFd::new(&ready, PollFlags::IN),
                PollFd::new(&stdin, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(std::io::Error::from(e).into()),
                Ok(_) if !fds[0].revents().is_empty() => break,
                Ok(_) => {}
            }
            if let Some(raw) = input.poll()? {
                return parse(raw, true);
            }
        }
        let incoming = browser
            .join()
            .map_err(|_| sign_in_failed("OAuth listener stopped"))??;
        input.cancel();
        incoming.finish(parse)
    })
}

/// Each authorization owns its listener and deadline. Native commands can
/// wait here, while a plugin host polls several callbacks between IPC frames.
pub(crate) struct Callback {
    server: tiny_http::Server,
    ipv6: Option<tiny_http::Server>,
    expected: url::Url,
    deadline: Instant,
}
impl Callback {
    pub fn start(
        listener: Listeners,
        redirect: &str,
        svc: &str,
        auth: &str,
        manual: bool,
    ) -> Result<Self> {
        let expected = url::Url::parse(redirect).map_err(|_| config("Invalid callback address"))?;
        // Start the accept thread only once the provider URL is ready. Cancelling
        // a reservation before this point releases its port synchronously.
        let serve = |socket: TcpListener| {
            tiny_http::Server::from_listener(socket, None).map_err(|e| config(e.to_string()))
        };
        let server = serve(listener.ipv4)?;
        let ipv6 = listener.ipv6.map(serve).transpose()?;
        if manual {
            eprintln!(
                "\nOpen this URL in a browser on any machine to authorize {svc}:\n\n  {auth}\n"
            );
        } else {
            eprintln!("\nOpening browser for {svc} authorization...");
            eprintln!("If the browser doesn't open, visit:\n{auth}\n");
            if !launch_browser(auth) {
                eprintln!("No browser could be opened on this machine.\n");
            }
        }
        eprintln!(
            "Waiting for the browser to come back.\nOn a remote machine the redirect lands on this host and your browser cannot\nreach it - approve access anyway, then paste the address bar contents here.\n"
        );
        Ok(Self {
            server,
            ipv6,
            expected,
            deadline: Instant::now() + Duration::from_secs(300),
        })
    }

    pub fn poll(&self, delay: Duration) -> Result<Option<Incoming>> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(sign_in_failed("OAuth flow timed out after 5 minutes"));
        }
        // Each tiny_http server has its own queue. Limit the IPv4 wait when
        // IPv6 is available so either family can complete the same flow.
        let req = if let Some(ipv6) = &self.ipv6 {
            match ipv6.try_recv()? {
                Some(req) => Some(req),
                None if delay.is_zero() => self.server.try_recv()?,
                None => self
                    .server
                    .recv_timeout(remaining.min(delay).min(Duration::from_millis(50)))?,
            }
        } else if delay.is_zero() {
            self.server.try_recv()?
        } else {
            self.server.recv_timeout(remaining.min(delay))?
        };
        let Some(req) = req else { return Ok(None) };
        if req.url().split('?').next() != Some(self.expected.path())
            || !matches!(
                req.method(),
                tiny_http::Method::Get | tiny_http::Method::Post
            )
        {
            let _ =
                req.respond(tiny_http::Response::from_string("Not found").with_status_code(404));
            return Ok(None);
        }
        Ok(Some(Incoming {
            req,
            origin: self.expected.origin().ascii_serialization(),
        }))
    }
}

fn sign_in_failed(message: impl std::fmt::Display) -> Error {
    Error(
        "AUTH_FAILED",
        format!("{message}\nSuggestion: Run the command again and approve access in the browser"),
    )
}

/// Poll stdin only while waiting for the callback. A detached blocking reader
/// could consume the next prompt's answer after a browser has completed login.
pub(crate) struct RedirectInput {
    reading: bool,
    terminal: Option<PendingPrompt>,
    pasted: zeroize::Zeroizing<Vec<u8>>,
}
impl RedirectInput {
    pub fn start() -> Result<Self> {
        Ok(Self {
            reading: true,
            terminal: PendingPrompt::start("? Redirect URL (or code): ")?,
            pasted: zeroize::Zeroizing::new(Vec::new()),
        })
    }

    pub fn poll(&mut self) -> Result<Option<&str>> {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use std::io::BufRead;
        let input = std::io::stdin();
        let mut fds = [PollFd::new(&input, PollFlags::IN)];
        if !self.reading
            || poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                }),
            )
            .map_err(std::io::Error::from)?
                == 0
        {
            return Ok(None);
        }
        let mut stdin = input.lock();
        let bytes = stdin.fill_buf()?;
        // Bun closes this readline question at the first line ending. Drop
        // the rest of this read so a multiline paste cannot answer a later
        // prompt. Do not flush stdin, which may already have a new answer.
        let read = bytes.len();
        let end = bytes.iter().position(|b| matches!(b, b'\r' | b'\n'));
        let n = end.map_or(read, |i| i + 1);
        if let Some(editor) = self.terminal.as_mut() {
            let event = editor.feed(&bytes[..n])?;
            stdin.consume(read);
            match event {
                PromptEvent::Pending => return Ok(None),
                PromptEvent::Submitted(answer) => self.pasted.extend_from_slice(answer.as_bytes()),
                PromptEvent::Closed => {
                    self.terminal.take();
                    self.reading = false;
                    return Ok(None);
                }
            }
        } else {
            self.pasted.extend_from_slice(&bytes[..n]);
            stdin.consume(read);
            if self.pasted.len() > 64 * 1024 {
                return Err(invalid("Redirect URL too long"));
            }
            // EOF closes the paste prompt without submitting a partial line.
            // The browser callback remains active until it answers or times out.
            self.reading = n != 0;
            if end.is_none() {
                return Ok(None);
            }
        }
        let raw = std::str::from_utf8(&self.pasted)
            .map_err(|_| invalid("Invalid redirect URL"))?
            .trim_matches(js_space);
        if raw.is_empty() {
            return Err(invalid("An authorization code is required"));
        }
        Ok(Some(raw))
    }

    pub fn cancel(self) {
        use std::io::IsTerminal;
        if self.terminal.is_some() && std::io::stdin().is_terminal() {
            // Discard keys queued for the cancelled question only on a TTY.
            use rustix::termios::{QueueSelector, tcflush};
            let _ = tcflush(std::io::stdin(), QueueSelector::IFlush);
        }
    }
}

pub(crate) struct Incoming {
    req: tiny_http::Request,
    origin: String,
}
impl Incoming {
    pub fn finish<T>(self, parse: impl FnOnce(&str, bool) -> Result<T>) -> Result<T> {
        let Self { req, origin } = self;
        let code = parse(&format!("{origin}{}", req.url()), false);
        let (status, html) = match &code {
            Ok(_) => (
                200,
                "<html><body><h1>Authorization Successful!</h1><p>You can close this window and return to the terminal.</p></body></html>",
            ),
            Err(Error(_, msg)) if msg.contains(" OAuth error: ") => (
                200,
                "<html><body><h1>Authorization Failed</h1><p>You can close this window.</p></body></html>",
            ),
            Err(Error(_, msg)) if msg.starts_with("OAuth state") => (
                400,
                "<html><body><h1>State Mismatch</h1><p>You can close this window.</p></body></html>",
            ),
            Err(Error(_, msg)) if msg.starts_with("Missing authorization") => (
                400,
                "<html><body><h1>Missing Authorization Code</h1><p>You can close this window.</p></body></html>",
            ),
            _ => (
                400,
                "<html><body><h1>Authorization Failed</h1><p>You can close this window.</p></body></html>",
            ),
        };
        // A callback listener serves a single authorization. The next one
        // may immediately reuse its port. tiny_http filters Connection out
        // of Response headers, so write this fixed reply directly to keep
        // browsers from sending the next callback to the retired listener.
        use std::io::Write;
        let mut writer = req.into_writer();
        let reason = if status == 200 { "OK" } else { "Bad Request" };
        // Closing the tab after sending the callback does not cancel it.
        let _ = write!(
            writer,
            "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        )
        .and_then(|()| writer.flush());
        code
    }
}
pub(crate) fn parse_redirect(
    svc: &str,
    raw: &str,
    redirect: &str,
    state: &str,
    pasted: bool,
) -> Result<String> {
    Ok(answer(svc, raw, redirect, Some(state), pasted)?.code)
}

pub(crate) struct Answer {
    pub bare: bool,
    pub code: String,
    pub state: Option<String>,
    pub issuer: Option<String>,
}

pub(crate) fn answer(
    svc: &str,
    raw: &str,
    redirect: &str,
    expected: Option<&str>,
    pasted: bool,
) -> Result<Answer> {
    if pasted && !raw.starts_with("http://") && !raw.starts_with("https://") {
        if raw.trim_matches(js_space).is_empty() {
            return Err(invalid("An authorization code is required"));
        }
        return Ok(Answer {
            bare: true,
            code: raw.trim_matches(js_space).to_owned(),
            state: None,
            issuer: None,
        });
    }
    let url=url::Url::parse(raw).map_err(|_|invalid("Could not parse the pasted redirect URL\nSuggestion: Copy the whole address bar, starting with http://"))?;
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let failed = |msg: String| {
        if pasted {
            Error("AUTH_FAILED", msg)
        } else {
            sign_in_failed(msg)
        }
    };
    if let Some(err) = param("error").filter(|e| !e.is_empty()) {
        let detail = param("error_description")
            .filter(|s| !s.is_empty())
            .map(|v| format!(" - {v}"))
            .unwrap_or_default();
        let reason = if pasted {
            "denied the authorization"
        } else {
            "OAuth error"
        };
        return Err(failed(format!("{svc} {reason}: {err}{detail}")));
    }
    let state = param("state").filter(|v| !v.is_empty());
    if expected.is_some() && state.as_deref() != expected {
        return Err(failed("OAuth state mismatch - possible CSRF attack".into()));
    }
    let code=param("code").filter(|s|!s.is_empty()).ok_or_else(|| if pasted{
        invalid("No \"code\" parameter found in the pasted redirect URL\nSuggestion: Copy the full URL from the browser address bar after approving access")
    }else{
        sign_in_failed("Missing authorization code in OAuth callback")
    })?;
    if raw.split_once('?').map(|s| s.0) != Some(redirect)
        || ["code", "state", "iss", "error"]
            .iter()
            .any(|key| url.query_pairs().filter(|(k, _)| k == *key).count() > 1)
    {
        return Err(Error("AUTH_FAILED", "Invalid OAuth callback".into()));
    }
    Ok(Answer {
        bare: false,
        code,
        state,
        issuer: param("iss"),
    })
}
#[test]
fn fixed_callback_port_respects_loopback_family() {
    let occupied = TcpListener::bind("[::1]:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let Err(error) = listen("ChatGPT", "localhost", port) else {
        panic!("reserved a localhost redirect already occupied on IPv6");
    };
    assert_eq!(error.0, "CONFIG_ERROR");
    assert!(error.1.contains(&format!("localhost:{port}")));
    let explicit = listen("Spotify", "127.0.0.1", port).unwrap();
    assert!(explicit.ipv6.is_none());
    drop(explicit);
    drop(occupied);
    let reserved = listen("ChatGPT", "localhost", port).unwrap();
    assert_eq!(reserved.port().unwrap(), port);
    assert!(reserved.ipv6.is_some());
}

#[test]
fn callback_timeout_after_input_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let expected = url::Url::parse(&format!("http://{addr}/callback")).unwrap();
    let callback = Callback {
        server: tiny_http::Server::from_listener(listener, None).unwrap(),
        ipv6: None,
        expected,
        deadline: Instant::now() + Duration::from_millis(20),
    };
    let closed = RedirectInput {
        reading: false,
        terminal: None,
        pasted: Default::default(),
    };
    let error = wait_for_answer(callback, closed, |_, _| Ok(())).unwrap_err();
    assert_eq!(error.0, "AUTH_FAILED");
    assert!(error.1.starts_with("OAuth flow timed out after 5 minutes"));
    // A follow-up sign-in must be able to reserve the same callback
    // without requiring the caller to wait for the HTTP worker to exit.
    let next = listen("Spotify", "127.0.0.1", addr.port()).unwrap();
    assert_eq!(next.port().unwrap(), addr.port());
}

#[test]
fn validate_redirect() {
    let callback = |raw: &str, redirect: &str, state: &str| {
        parse_redirect("Example", raw, redirect, state, false)
    };
    let redirect = "http://localhost:9000/callback";
    for suffix in [
        "?code=a",
        "?state=bad&code=x",
        "?state=ok&state=ok&code=x",
        "/more?state=ok&code=y",
        "?state=ok&code=x&error=denied",
    ] {
        assert!(callback(&format!("{redirect}{suffix}"), redirect, "ok").is_err())
    }
    assert_eq!(
        callback(&format!("{redirect}?code=a%2Bb&state=ok"), redirect, "ok").unwrap(),
        "a+b"
    )
}

#[test]
#[ignore = "Docker dev image with a fake browser on PATH"]
fn compare_browser() {
    assert!(!launch_browser("file:///example"));
    assert!(!launch_browser("https://user:pass@example.test"));
    assert!(!launch_browser("javascript:void(0)"));
    for svc in ["Google", "Spotify", "GitHub", "ChatGPT"] {
        let (code, redirect) = authorize(
            svc,
            false,
            0,
            "https://example.test/authorize",
            vec![("client_id", "demo".into())],
        )
        .unwrap();
        assert_eq!(code, "fixture+code");
        if svc == "ChatGPT" {
            assert!(redirect.ends_with("/auth/callback"))
        }
        assert!(redirect.ends_with("/callback"));
    }
}

/// A provider may rotate its refresh token before the response reaches us.
/// Validate the complete document, but only materialize the fields consumed
/// by this provider if unrelated metadata exceeds the normal decoder limits.
/// Never retry a token exchange to recover fields from the response.
pub(crate) fn parse_grant(raw: &str, fields: &[&str]) -> serde_json::Result<serde_json::Value> {
    use serde_json::{Value, value::RawValue};
    type Object<'a> = std::collections::HashMap<String, &'a RawValue>;
    fn select(raw: &str, fields: &[&str]) -> serde_json::Result<Value> {
        let object: Object<'_> = serde_json::from_str(raw)?;
        let mut result = serde_json::json!({});
        for &key in fields {
            if let Some(value) = object.get(key) {
                let text = value.get();
                result[key] = match key {
                    "account" if text.starts_with('{') => select(text, &["email_address"])?,
                    "error" if text.starts_with('{') => select(text, &["message"])?,
                    _ => parse_bounded(text.as_bytes())?,
                };
            }
        }
        Ok(result)
    }
    parse_bounded(raw.as_bytes()).or_else(|error| {
        if raw.trim_start().starts_with('{') {
            select(raw, fields).map_err(|_| error)
        } else {
            Err(error)
        }
    })
}

// Claude and ChatGPT start with an empty object when parsing fails. A
// literal JSON null parses successfully and fails on the first field read.
pub(crate) fn account_tokens(
    response: &mut ureq::http::Response<ureq::Body>,
    fields: &[&str],
    error_field: &str,
) -> Result<serde_json::Value> {
    let data = token_json(response, 10 * 1024 * 1024, fields)
        .unwrap_or_else(|| serde_json::json!({}));
    if data.is_null() {
        let field = if response.status().is_success() {
            "tokens.access_token"
        } else {
            error_field
        };
        return Err(js_missing_object(Some(&data), field));
    }
    Ok(data)
}

pub(crate) fn token_json(
    response: &mut ureq::http::Response<ureq::Body>,
    limit: u64,
    fields: &[&str],
) -> Option<serde_json::Value> {
    // A provider can rotate a refresh token in a reply with large, unrelated
    // metadata. Read and validate that reply once before retaining the grant.
    let bytes =
        crate::services::response::read_object(response.body_mut(), limit, "OAuth", fields).ok()?;
    parse_grant(&crate::services::fetch_text(&bytes), fields).ok()
}

#[test]
fn grant_recovery_requires_complete_json_and_decodable_fields() {
    let fields = &["access_token", "expires_in", "account"];
    let result = parse_grant(r#"{"meta":1e400,"access_token":"old","access_token":"new","account":{"email_address":"demo","extra":1e400}}"#, fields).unwrap();
    assert_eq!(
        result,
        serde_json::json!({"access_token":"new","account":{"email_address":"demo"}})
    );
    for raw in [
        r#"{"access_token":"new","expires_in":1e400}"#,
        r#"{"access_token":"new","extra":1e400"#,
        r#"{"access_token":"new","extra":1e400} trailing"#,
    ] {
        assert!(parse_grant(raw, fields).is_err());
    }
}

#[cfg(test)]
pub(crate) fn account_fixture(endpoint: &str) -> String {
    let Ok(origin) = std::env::var("ACCOUNT_FIXTURE") else {
        return endpoint.into();
    };
    assert!(origin.starts_with("http://127.0.0.1:"));
    format!("{origin}{}", url::Url::parse(endpoint).unwrap().path())
}

#[test]
#[ignore = "Docker account sign-in subprocess"]
fn account_cli() {
    let args: Vec<String> = serde_json::from_str(&std::env::var("ACCOUNT_ARGS").unwrap()).unwrap();
    println!("BEGIN OUTPUT");
    crate::cli_main(&args.iter().map(String::as_str).collect::<Vec<_>>());
    std::process::exit(0)
}

#[test]
#[ignore = "Docker with the pinned Bun reference"]
fn compare_bun_account_oauth() {
    assert!(
        std::process::Command::new("bun")
            .arg("tests/account-oauth.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap()
            .success()
    );
}
