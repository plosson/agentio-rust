use super::*;
use whatsapp_rust::wacore::types::events::ConnectFailureReason as Reason;

#[derive(Default)]
pub struct Connection {
    phase: Phase,
    account: Option<String>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Connecting,
    Pairing(Value),
    Open,
    Unlinked(&'static str),
    Replaced,
    Closed(&'static str),
    Expired,
}

impl Connection {
    pub fn missing(&mut self) {
        self.phase = Phase::Unlinked("no linked account in the store");
    }

    fn terminal(&self) -> bool {
        matches!(
            self.phase,
            Phase::Unlinked(_) | Phase::Replaced | Phase::Closed(_) | Phase::Expired
        )
    }

    pub fn challenge(&mut self, challenge: Value) {
        if matches!(self.phase, Phase::Connecting | Phase::Pairing(_)) {
            self.phase = Phase::Pairing(challenge);
        }
    }

    pub fn connected(&mut self, account: Option<String>) {
        if !self.terminal() {
            self.phase = Phase::Open;
            self.account = account;
        }
    }

    fn disconnected(&mut self) {
        if matches!(self.phase, Phase::Open) {
            self.phase = Phase::Connecting;
        }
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
            _ => None,
        };
        match reason {
            Some(Reason::AccountLocked) => {
                self.phase =
                    Phase::Closed("WhatsApp refused the connection (403); the number may be banned")
            }
            Some(Reason::LoggedOut | Reason::UnknownLogout) => {
                self.phase = Phase::Unlinked("the phone logged this device out");
                return true;
            }
            Some(r) if r.should_reconnect() => self.disconnected(),
            Some(_) => self.phase = Phase::Closed("WhatsApp refused the connection"),
            None => match event {
                Event::StreamReplaced(_) => self.phase = Phase::Replaced,
                Event::PairingQrCodesExhausted(_) => self.phase = Phase::Expired,
                Event::PairError(_) => self.phase = Phase::Closed("WhatsApp pairing failed"),
                Event::Disconnected(_) => self.disconnected(),
                _ => {}
            },
        }
        false
    }

    fn snapshot(&self, live: bool) -> (&'static str, Option<&'static str>) {
        match self.phase {
            Phase::Open if live => ("connected", None),
            Phase::Connecting | Phase::Open => ("connecting", None),
            Phase::Pairing(_) => ("pairing", None),
            Phase::Unlinked(detail) => ("needs_pairing", Some(detail)),
            Phase::Closed(detail) => ("closed", Some(detail)),
            Phase::Replaced => (
                "replaced",
                Some("the account was opened by another client with the same link"),
            ),
            Phase::Expired => ("expired", None),
        }
    }
    pub fn status(&self, live: bool) -> Value {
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
    c.challenge(json!({"state":"pairing","qr":"private"}));
    c.disconnected();
    assert_eq!(c.status(false)["state"], "pairing");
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
