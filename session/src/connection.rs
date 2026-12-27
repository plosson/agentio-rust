use super::*;
use whatsapp_rust::wacore::types::events::ConnectFailureReason as Reason;
use whatsapp_rust::{ConflictKind, ProtocolTerminalReason as Terminal, RunCompletionReason};

#[derive(Default)]
pub struct Connection {
    phase: Phase,
    account: Option<String>,
    link: Option<Link>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Link {
    Qr,
    Phone,
}

#[derive(Default)]
enum Phase {
    #[default]
    Connecting,
    Pairing(Value),
    Open,
    Unlinked(&'static str),
    Replaced,
    Closed(String),
    CodeRefused(Option<&'static str>),
    Expired,
    Stopped,
}

impl Connection {
    pub fn pairing(method: Link) -> Self {
        Self {
            link: Some(method),
            ..Self::default()
        }
    }

    pub fn resume(&mut self, account: String) {
        self.account = Some(account);
    }

    pub fn missing(&mut self) {
        self.phase = Phase::Unlinked("no linked account in the store");
    }

    fn terminal(&self) -> bool {
        matches!(
            self.phase,
            Phase::Unlinked(_)
                | Phase::Replaced
                | Phase::Closed(_)
                | Phase::Expired
                | Phase::CodeRefused(_)
        )
    }

    pub fn challenge(&mut self, challenge: Value) {
        if matches!(self.phase, Phase::Connecting | Phase::Pairing(_)) {
            self.phase = Phase::Pairing(challenge);
        }
    }

    pub fn connected(&mut self, account: Option<String>) {
        if !self.terminal() && !matches!(self.phase, Phase::Stopped) {
            self.link = None;
            self.phase = Phase::Open;
            self.account = account;
        }
    }

    fn disconnected(&mut self) {
        // The SDK emits Disconnected only for unexpected transport loss.
        // A pending challenge belongs to the lost socket. PairSuccess clears
        // link before the normal post-scan restart.
        if self.link.is_some() {
            self.phase = Phase::Stopped;
        } else if matches!(self.phase, Phase::Open) {
            self.phase = Phase::Connecting;
        }
    }

    // The run loop and its callbacks can finish in either order. A generic
    // stop hides stale challenges immediately but allows a late cause through.
    pub fn finished(&mut self, result: Option<&RunCompletionReason>) -> bool {
        if self.terminal() {
            return false;
        }
        let cause = match result {
            Some(RunCompletionReason::AutoReconnectDisabled { protocol_error, .. }) => {
                *protocol_error
            }
            _ => None,
        };
        self.close(cause)
    }

    fn close(&mut self, cause: Option<Terminal>) -> bool {
        self.phase = match cause {
            Some(
                Terminal::Conflict(ConflictKind::DeviceRemoved)
                | Terminal::StreamErrorCode(401 | 516)
                | Terminal::ConnectFailure(Reason::LoggedOut | Reason::UnknownLogout),
            ) => Self::logged_out(),
            Some(
                Terminal::Conflict(ConflictKind::Replaced) | Terminal::StreamErrorCode(409 | 440),
            ) => Phase::Replaced,
            Some(
                Terminal::ConnectFailure(Reason::AccountLocked) | Terminal::StreamErrorCode(403),
            ) => Self::forbidden(),
            Some(Terminal::ConnectFailure(reason)) if self.link.is_some() => {
                Self::pairing_failure(reason.code())
            }
            Some(Terminal::StreamErrorCode(code))
                if self.link.is_some() || matches!(self.phase, Phase::Pairing(_)) =>
            {
                Self::pairing_failure(i32::from(code))
            }
            _ => Phase::Stopped,
        };
        matches!(self.phase, Phase::Unlinked(_))
    }

    // Keep only the numeric cause. The original stanza can contain private
    // account details. An unclassified stop may still get a late cause.
    fn pairing_failure(code: i32) -> Phase {
        match code {
            408 => Phase::Expired,
            440 => Phase::Replaced,
            515 => Phase::Stopped,
            100..=599 => Phase::Closed(format!("the connection closed ({code})")),
            _ => Phase::Stopped,
        }
    }

    fn logged_out() -> Phase {
        Phase::Unlinked("the phone logged this device out")
    }

    fn forbidden() -> Phase {
        Phase::Closed("WhatsApp refused the connection (403); the number may be banned".into())
    }

    // The SDK handles socket retries, including the restart after a successful scan.
    // A transport close may also follow a terminal event and must preserve its cause.
    pub fn event(&mut self, event: &Event) -> bool {
        if self.terminal() {
            return false;
        }
        let reason = match event {
            Event::LoggedOut(e) => Some(e.reason),
            Event::ConnectFailure(e) => Some(e.reason),
            Event::ClientOutdated(_) => Some(Reason::ClientOutdated),
            Event::TemporaryBan(_) => Some(Reason::TempBanned),
            _ => None,
        };
        match reason {
            Some(r) if self.link.is_some() || r.is_logged_out() => {
                return self.close(Some(Terminal::ConnectFailure(r)));
            }
            Some(r) if r.should_reconnect() => self.disconnected(),
            Some(_) => self.phase = Phase::Closed("WhatsApp refused the connection".into()),
            None => match event {
                Event::StreamReplaced(_) => self.phase = Phase::Replaced,
                Event::PairingQrCode(qr) if self.link == Some(Link::Qr) => {
                    self.challenge(json!({"state":"pairing","qr":qr.code}));
                }
                Event::PairingCode(code) if self.link == Some(Link::Phone) => {
                    self.challenge(json!({"state":"pairing","code":code.code}));
                }
                Event::PairingCodeError(error) if self.link == Some(Link::Phone) => {
                    // Never echo raw SDK diagnostics into the pairing endpoint.
                    self.phase = Phase::CodeRefused(error.rejection.and_then(|r| r.text()));
                }
                // QR rotation can finish while a phone code is still valid.
                Event::PairingQrCodesExhausted(qr)
                    if self.link == Some(Link::Qr)
                        || (self.link == Some(Link::Phone) && qr.disconnected) =>
                {
                    self.phase = Phase::Expired;
                }
                Event::PairSuccess(_)
                    if self.link.is_some() && !matches!(self.phase, Phase::Stopped) =>
                {
                    self.link = None;
                    // Stop serving the challenge during the post-link restart.
                    // Only the subsequent open event can commit the account.
                    self.phase = Phase::Connecting;
                }
                Event::PairError(_) if self.link.is_some() => {
                    self.phase = Phase::Closed("WhatsApp pairing failed".into())
                }
                // Stream errors can arrive while the SDK is still retrying,
                // without ever reaching the run-completion callback.
                Event::StreamError(error) => match error.code.parse::<u16>() {
                    // The SDK handles the normal post-scan restart itself.
                    Ok(515) => {}
                    Ok(code @ 100..=599)
                        if self.link.is_some() || matches!(code, 401 | 403 | 409 | 440 | 516) =>
                    {
                        return self.close(Some(Terminal::StreamErrorCode(code)));
                    }
                    _ => {}
                },
                Event::Disconnected(_) => self.disconnected(),
                _ => {}
            },
        }
        false
    }

    fn snapshot(&self, live: bool) -> (&'static str, Option<&str>) {
        match self.phase {
            Phase::Open if live => ("connected", None),
            Phase::Connecting | Phase::Open => ("connecting", None),
            Phase::Pairing(_) => ("pairing", None),
            Phase::Unlinked(detail) => ("needs_pairing", Some(detail)),
            Phase::Closed(ref detail) => ("closed", Some(detail)),
            Phase::Replaced => (
                "replaced",
                Some("the account was opened by another client with the same link"),
            ),
            Phase::Stopped => ("closed", Some("the connection closed (no code)")),
            Phase::CodeRefused(_) => ("closed", Some("WhatsApp refused a pairing code")),
            Phase::Expired => ("expired", None),
        }
    }
    pub fn status(&self, live: bool) -> Value {
        if let Phase::CodeRefused(reason) = self.phase {
            let reason = reason.unwrap_or("the request failed");
            return json!({"state":"error","message":format!("WhatsApp refused a pairing code: {reason}")});
        }
        if let Phase::Pairing(v) = &self.phase {
            return v.clone();
        }
        let (state, detail) = self.snapshot(live);
        let mut v = json!({"state":state});
        if let Some(account) = &self.account {
            v["account"] = json!(account)
        }
        if let Some(detail) = detail {
            v["detail"] = json!(detail)
        }
        v
    }

    pub fn require_open(&self, live: bool) -> Result<(), RecipientError> {
        let (state, detail) = self.snapshot(live);
        if state == "connected" {
            return Ok(());
        }
        if let Phase::Unlinked(reason) = self.phase {
            return Err(RecipientError(
                "AUTH_EXPIRED",
                format!(
                    "This WhatsApp profile needs pairing: {reason}\nSuggestion: Run: agentio whatsapp profile add --profile <name>"
                ),
            ));
        }
        let suggestion = if state == "replaced" {
            "Another client uses this link; stop it, then restart the daemon"
        } else {
            "Try again in a moment, or check `agentio whatsapp status`"
        };
        let suffix = detail.map(|d| format!(": {d}")).unwrap_or_default();
        Err(RecipientError(
            "API_ERROR",
            format!("WhatsApp is not connected ({state}{suffix})\nSuggestion: {suggestion}"),
        ))
    }
}

#[test]
fn reconnect_and_expire() {
    let mut c = Connection::default();
    c.connected(Some("+123".into()));
    assert_eq!(
        c.status(true),
        json!({"state":"connected","account":"+123"})
    );
    c.disconnected();
    assert!(c.require_open(true).is_err());
    c.connected(Some("+123".into()));
    assert!(c.require_open(true).is_ok());
    assert!(c.require_open(false).is_err());
    let mut c = Connection::default();
    c.challenge(json!({"state":"pairing","qr":"private"}));
    c.phase = Phase::Expired;
    c.challenge(json!({"code":"ignored"}));
    assert_eq!(c.status(false), json!({"state":"expired"}));
}

#[test]
fn completion_clears_challenges_and_preserves_terminal_causes() {
    for (cause, state, unlink) in [
        (
            Terminal::Conflict(ConflictKind::DeviceRemoved),
            "needs_pairing",
            true,
        ),
        (Terminal::StreamErrorCode(401), "needs_pairing", true),
        (Terminal::StreamErrorCode(516), "needs_pairing", true),
        (
            Terminal::Conflict(ConflictKind::Replaced),
            "replaced",
            false,
        ),
        (
            Terminal::ConnectFailure(Reason::AccountLocked),
            "closed",
            false,
        ),
        (Terminal::StreamErrorCode(408), "expired", false),
        (Terminal::Conflict(ConflictKind::Unknown), "closed", false),
    ] {
        let mut c = Connection::default();
        c.challenge(json!({"state":"pairing","qr":"private"}));
        let result = RunCompletionReason::AutoReconnectDisabled {
            connection: None,
            connect_error: None,
            protocol_error: Some(cause),
        };
        assert_eq!(c.finished(Some(&result)), unlink);
        assert!(!c.finished(None));
        c.connected(Some("+123".into()));
        c.challenge(json!({"code":"ignored"}));
        let v = c.status(true);
        assert_eq!(v["state"], state);
        assert!(v.get("qr").is_none());
        assert!(c.require_open(true).is_err());
    }
}

#[test]
fn unexpected_worker_exit_closes_an_open_session() {
    let mut c = Connection::default();
    c.connected(Some("+123".into()));
    assert!(!c.finished(None));
    assert_eq!(
        c.status(true),
        json!({"state":"closed","account":"+123","detail":"the connection closed (no code)"})
    );
    assert!(c.require_open(true).is_err());
}

#[test]
fn phone_link_survives_qr_rotation_until_open() {
    use whatsapp_rust::wacore::types::events::{
        PairSuccess, PairingCode, PairingCodeError, PairingQrCodesExhausted,
    };
    let mut c = Connection::pairing(Link::Phone);
    let code = Event::PairingCode(
        PairingCode::builder()
            .code("ABCD1234".into())
            .timeout(std::time::Duration::from_secs(60))
            .build(),
    );
    c.event(&code);
    c.event(&Event::StreamError(
        whatsapp_rust::wacore::types::events::StreamError::builder()
            .code("515".into())
            .build(),
    ));
    let exhausted = Event::PairingQrCodesExhausted(
        PairingQrCodesExhausted::builder()
            .disconnected(false)
            .build(),
    );
    c.event(&exhausted);
    assert_eq!(c.status(false)["code"], "ABCD1234");
    c.event(&Event::PairSuccess(
        PairSuccess::builder()
            .id("33600000000@s.whatsapp.net".parse().unwrap())
            .lid("909@lid".parse().unwrap())
            .business_name(String::new())
            .platform(String::new())
            .build(),
    ));
    let failure = Event::PairingCodeError(
        PairingCodeError::builder()
            .error("sensitive diagnostic".into())
            .build(),
    );
    c.disconnected();
    for stale in [&code, &exhausted, &failure] {
        c.event(stale);
        assert_eq!(c.status(false), json!({"state":"connecting"}));
    }
    c.connected(Some("+33600000000".into()));
    assert_eq!(c.status(true)["state"], "connected");
    let mut qr = Connection::pairing(Link::Qr);
    qr.event(&exhausted);
    assert_eq!(qr.status(false), json!({"state":"expired"}));
    let mut rejected = Connection::pairing(Link::Phone);
    rejected.event(&failure);
    rejected.connected(None);
    assert_eq!(
        rejected.status(true),
        json!({"state":"error","message":"WhatsApp refused a pairing code: the request failed"})
    );
}

#[test]
fn resumed_device_keeps_account_during_reconnect() {
    let mut c = Connection::default();
    c.resume("+33600000000".into());
    let waiting = json!({"state":"connecting","account":"+33600000000"});
    assert_eq!(c.status(false), waiting);
    c.connected(Some("+33600000000".into()));
    c.disconnected();
    assert_eq!(c.status(false), waiting);
}

#[test]
fn transport_loss_invalidates_pending_links_and_allows_late_timeout() {
    use whatsapp_rust::wacore::net::DisconnectReason;
    use whatsapp_rust::wacore::types::events::{Disconnected, StreamError};
    let lost = Event::Disconnected(
        Disconnected::builder()
            .reason(DisconnectReason::StreamEnded)
            .build(),
    );
    let stream = |code: &str| Event::StreamError(StreamError::builder().code(code.into()).build());
    for (link, key) in [(Link::Qr, "qr"), (Link::Phone, "code")] {
        for timeout_first in [true, false] {
            let mut c = Connection::pairing(link);
            c.challenge(json!({"state":"pairing", (key):"private"}));
            if timeout_first {
                c.event(&stream("408"));
            }
            c.event(&lost);
            c.challenge(json!({"state":"pairing", (key):"stale"}));
            c.connected(None);
            if !timeout_first {
                assert_eq!(
                    c.status(true),
                    json!({"state":"closed","detail":"the connection closed (no code)"})
                );
                c.event(&stream("408"));
            }
            assert_eq!(c.status(true), json!({"state":"expired"}));
        }
    }
    let mut c = Connection::default();
    c.connected(Some("+123".into()));
    c.event(&stream("408"));
    c.event(&lost);
    assert_eq!(c.status(false)["state"], "connecting");
    c.connected(Some("+123".into()));
    assert!(c.require_open(true).is_ok());
    c.event(&stream("440"));
    c.event(&lost);
    assert_eq!(c.status(false)["state"], "replaced");
    assert!(c.require_open(true).is_err());
}

#[test]
fn pairing_rejections_survive_worker_completion_in_either_order() {
    use whatsapp_rust::wacore::types::events::{ClientOutdated, TempBanReason, TemporaryBan};

    let ban = Event::TemporaryBan(Box::new(
        TemporaryBan::builder()
            .code(TempBanReason::from(101))
            .expire(std::time::Duration::from_secs(60))
            .message("private diagnostic".into())
            .url("https://example.test/private".into())
            .build(),
    ));
    let outdated = Event::ClientOutdated(ClientOutdated::builder().build());
    for (event, reason) in [(ban, Reason::TempBanned), (outdated, Reason::ClientOutdated)] {
        let completion = RunCompletionReason::AutoReconnectDisabled {
            connection: None,
            connect_error: None,
            protocol_error: Some(Terminal::ConnectFailure(reason)),
        };
        for link in [Link::Qr, Link::Phone] {
            for event_first in [true, false] {
                let mut c = Connection::pairing(link);
                c.challenge(json!({"state":"pairing","qr":"private"}));
                if event_first {
                    assert!(!c.event(&event));
                    assert_eq!(c.status(false)["state"], "closed");
                }
                assert!(!c.finished(Some(&completion)));
                let before = c.status(false);
                assert!(!c.event(&event));
                assert_eq!(before, c.status(false));
                c.event(&Event::Disconnected(
                    whatsapp_rust::wacore::types::events::Disconnected::builder()
                        .reason(whatsapp_rust::wacore::net::DisconnectReason::StreamEnded)
                        .build(),
                ));
                c.connected(None);
                assert_eq!(
                    c.status(true),
                    json!({"state":"closed","detail":format!("the connection closed ({})", reason.code())})
                );
            }
        }
    }
}
