use super::oauth::{CLIENT, exchange};
use super::*;
pub fn refresh(c: &Value, policy: crate::lifecycle::Refresh) -> Result<Option<Value>> {
    if c["kind"] != "account"
        || !c["refreshToken"].is_string()
        || !policy.due(c.get("expiresAt"), true)
    {
        return Ok(None);
    }
    exchange(
        c.clone(),
        json!({"grant_type":"refresh_token","client_id":CLIENT,"refresh_token":c["refreshToken"]}),
    )
    .map(Some)
}
pub fn renew(a: &Args, id: &str, c: &Value) -> Result<Value> {
    if !c.is_null() && c["kind"] != "account" {
        let kind = if c["kind"] == "apiKey" {
            "API key"
        } else {
            "setup token"
        };
        return Err(invalid(format!(
            "claude / {id} uses a {kind}; there is no sign-in to renew\nSuggestion: Run: agentio claude profile add --method account --profile {id}"
        )));
    }
    eprintln!("\nSigning in to Claude again for claude / {id}...");
    let mut next = json!({});
    if !text(c, "model").is_empty() {
        next["model"] = c["model"].clone();
    }
    sign_in(next, a.has("no-browser"))
}
