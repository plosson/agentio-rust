use super::*;

fn reason(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let s = s.trim_matches(js_space);
        return (!s.is_empty())
            .then(|| String::from_utf16_lossy(&s.encode_utf16().take(300).collect::<Vec<_>>()));
    }
    let mut messages = vec![];
    for (field, values) in v["errors"].as_object().into_iter().flatten() {
        for msg in values
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            messages.push(if field == "root" {
                msg.to_owned()
            } else {
                format!("{field}: {msg}")
            });
        }
    }
    (!messages.is_empty()).then(|| messages.join("; "))
}
pub(super) fn response(
    status: u16,
    raw: &[u8],
    after: Option<&str>,
    sending: bool,
    key: Option<&str>,
) -> Error {
    let decoded = services::fetch_text(raw);
    let v: Value = parse_bounded(decoded.as_bytes()).unwrap_or_else(|_| decoded.into_owned().into());
    let code = text(&v, "code");
    let reason = reason(&v);
    let with_reason = |s: String| match &reason {
        Some(r) if !r.is_empty() => format!("{s}: {r}"),
        _ => s,
    };
    let (mut kind, mut message, mut hint) = match status {
        300..=399 => (
            "API_ERROR",
            format!("Recommand answered with a redirect ({status})"),
            Some("Check the profile URL: it should be https://app.recommand.eu".into()),
        ),
        401 => (
            "AUTH_FAILED",
            with_reason("Recommand refused the API key".into()),
            Some("Create a new API key in Recommand (API Keys), then add the profile again: agentio recommand profile add".into()),
        ),
        403 if code == "insufficient_permission" => (
            "PERMISSION_DENIED",
            reason.unwrap_or_else(||"The API key lacks the permission this needs".into()),
            Some("Give the key that permission in Recommand (API Keys, Permissions)".into()),
        ),
        429 | 409 if status == 429 || code == "idempotency_in_progress" => {
            let wait = match after.filter(|s|!s.is_empty()) {
                Some(t) => format!("Wait {t} seconds, then try again"),
                None => "Wait a moment, then try again".into(),
            };
            ("RATE_LIMITED", reason.unwrap_or_else(|| format!("Recommand answered {status}")), Some(wait))
        }
        _ => {
            let kind = match status {
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                _ => "API_ERROR"
            };
            (kind, with_reason(format!("Recommand answered {status}")), None)
        }
    };
    if sending {
        let failure = &v["deliveryFailure"];
        let category = text(failure, "category");
        let unknown = v["outcomeUnknown"] == true;
        match code {
            "idempotency_conflict" => {
                kind = "INVALID_PARAMS";
                hint = Some("This key was already used for a different document: a new document needs a new number".into());
            }
            "idempotency_outcome_unknown" => {
                kind = "API_ERROR";
                hint = Some("Recommand does not know whether the first attempt was delivered; check documents list before sending again".into());
            }
            _ if !category.is_empty() || unknown => {
                if !category.is_empty() {
                    let channel = failure["channel"].as_str().unwrap_or("delivery");
                    message.push_str(&format!(" ({channel}: {category})"));
                }
                let retry = key.map(|k| {
                    format!("Retry with --idempotency-key \"{k}\" so it is never sent twice")
                });
                hint = if unknown {
                    Some(format!(
                        "The document may have been delivered anyway. {}",
                        retry
                            .as_deref()
                            .unwrap_or("Check documents list before sending again")
                    ))
                } else {
                    retry
                };
            }
            _ => (),
        }
    }
    if let Some(hint) = hint {
        message.push_str(&format!("\nSuggestion: {hint}"))
    }
    Error(kind, message)
}
