use super::*;

/// Preserve the HTTP retry decision separately from the CLI error code.
/// Malformed successful responses must never trigger another submission.
pub(super) struct Failure {
    pub error: Error,
    pub retry: bool,
    pub after: Option<Duration>,
}
impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        f.error
    }
}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self {
            error,
            retry: false,
            after: None,
        }
    }
}
impl Failure {
    pub fn network(err: ureq::Error, what: &str) -> Self {
        Self::transport(what, matches!(err, ureq::Error::Timeout(_)))
    }
    pub fn redirect(cause: crate::services::RedirectFailure, what: &str) -> Self {
        Self::transport(
            what,
            matches!(cause, crate::services::RedirectFailure::Timeout),
        )
    }
    fn transport(what: &str, timeout: bool) -> Self {
        let msg = if timeout {
            format!("Higgsfield did not answer {what} in time")
        } else {
            format!("Cannot reach Higgsfield for {what}\nSuggestion: Check your network")
        };
        Self {
            error: Error("NETWORK_ERROR", msg),
            retry: true,
            after: None,
        }
    }
    pub fn http(status: u16, what: &str, raw: &str, header: Option<&str>, key: &str) -> Self {
        let data = serde_json::from_str::<Value>(raw).unwrap_or_default();
        let d = &data["detail"];
        let detail = detail_of(d, raw).replace(key, "[redacted]");
        let (code, msg) = match status {
            401 => (
                "AUTH_FAILED",
                format!(
                    "Higgsfield refused the API key ({detail})\nSuggestion: Add the profile again: agentio higgsfield profile add"
                ),
            ),
            403 => (
                "AUTH_FAILED",
                format!(
                    "Higgsfield refused to {what}: {detail}\nSuggestion: Not enough balance, or the key is disabled or expired: check https://console.higgsfield.ai"
                ),
            ),
            404 => (
                "NOT_FOUND",
                format!("Higgsfield found nothing for {what}: {detail}"),
            ),
            409 => (
                "INVALID_PARAMS",
                format!(
                    "Higgsfield cannot {what} yet: {detail}\nSuggestion: The request is still queued or in progress"
                ),
            ),
            429 => (
                "RATE_LIMITED",
                format!("Higgsfield is at its limit for this account: {detail}"),
            ),
            423 | 503 => (
                "API_ERROR",
                format!(
                    "Higgsfield cannot {what} right now: {detail}\nSuggestion: The model is blocked or not ready; try again later"
                ),
            ),
            _ => (
                if matches!(status, 400 | 422) {
                    "INVALID_PARAMS"
                } else {
                    "API_ERROR"
                },
                format!("Higgsfield answered {status} to {what}: {detail}"),
            ),
        };
        // The reference applies Number(null) when the header is absent.
        let after = header
            .unwrap_or("0")
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(|n| Duration::try_from_secs_f64(n).ok())
            .or_else(|| Duration::try_from_secs_f64(d["retry_after_seconds"].as_f64()?).ok());
        Self {
            error: Error(code, msg),
            retry: status == 429 || status >= 500,
            after,
        }
    }
    pub fn message(&self) -> &str {
        self.error
            .1
            .split("\nSuggestion: ")
            .next()
            .unwrap_or_default()
    }
}
fn detail_of(d: &Value, raw: &str) -> String {
    if let Some(s) = d.as_str().or_else(|| d["message"].as_str()) {
        return s.into();
    }
    if let Some(errors) = d.as_array() {
        return errors
            .iter()
            .map(|e| {
                let location = items(e, "loc")
                    .iter()
                    .filter(|v| *v != "body")
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(".");
                let msg = e["msg"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| e.to_string());
                if location.is_empty() {
                    msg
                } else {
                    format!("{location}: {msg}")
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
    }
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('<') || raw.encode_utf16().count() >= 300 {
        "no details".into()
    } else {
        raw.into()
    }
}
