use super::*;

pub(super) struct Client<'a> {
    pub base: &'a str,
    key: &'a str,
}

fn issues(data: &Value) -> String {
    let mut parts: Vec<String> = items(data, "formErrors")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    if let Some(fields) = data["fieldErrors"].as_object() {
        for (field, errors) in fields {
            let list = errors
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("{field}: {list}"))
        }
    }
    if parts.is_empty() {
        "invalid request".into()
    } else {
        parts.join("; ")
    }
}
impl<'a> Client<'a> {
    pub fn new(c: &'a Value) -> Result<Self> {
        let base = text(c, "baseUrl").trim_end_matches('/');
        let key = text(c, "apiKey");
        if base.is_empty() {
            return Err(config("Missing Notes URL"));
        }
        if key.is_empty() {
            return Err(config("Missing Notes API key"));
        }
        Ok(Self { base, key })
    }

    fn error(&self, status: u16, data: &Value) -> Error {
        let base = self.base;
        let msg = text(data, "message").trim().replace(self.key, "[api key]");
        let auth = || {
            Error(
                "AUTH_FAILED",
                format!(
                    "The Notes server at {base} refused the API key\nSuggestion: Check NOTES_API_KEY on the Mac, then run: agentio notes profile add"
                ),
            )
        };
        match text(data,"error"){
            "Unauthorized"=>auth(),
            "PermissionDenied"=>Error("PERMISSION_DENIED",
                "macOS does not let the Notes server control Notes.app\nSuggestion: On the Mac: System Settings > Privacy & Security > Automation, allow the server to control Notes".into()),
            "LockedNote"=>Error("PERMISSION_DENIED","This note is locked with a password and cannot be read or changed".into()),
            "NotFound"=>{
                let why=if msg.is_empty(){"Not found"}else{&msg};
                Error("NOT_FOUND",format!("{why}\nSuggestion: List note ids with: agentio notes list, and folder names with: agentio notes folders"))
            }
            "ValidationError"=>invalid(format!("The Notes server refused the request: {}",issues(&data["issues"]).replace(self.key,"[api key]"))),
            "PlatformUnsupported"=>config("The Notes server is not running on macOS, so it cannot reach Notes.app\nSuggestion: Run apple-notes-api on the Mac that has Notes"),
            _ if status==401=>auth(),
            _ if status==404=>{
                let why=if msg.is_empty(){format!("No Notes API at {base}")}else{msg};
                Error("NOT_FOUND",format!("{why}\nSuggestion: Check the profile URL"))
            }
            kind=>{
                let mut why=if msg.is_empty(){format!("The Notes server answered {status}")}else{format!("Notes server error: {msg}")};
                if kind=="NotesError"{why.push_str("\nSuggestion: Notes.app may be busy or waiting on a permission prompt on the Mac; retry")}
                Error("API_ERROR",why)
            }
        }
    }

    pub fn request(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        let base = self.base;
        let key = (path != "/health").then_some(self.key);
        let mut res=crate::services::request_raw(method,&format!("{base}{path}"),key,payload)
            .map_err(|_|Error("NETWORK_ERROR",format!("Cannot reach the Notes server at {base}\nSuggestion: Check the URL, your network or Tailscale, and that the server is running on the Mac")))?;
        let status = res.status();
        let data: Value = res
            .body_mut()
            .with_config()
            .limit(128 * 1024 * 1024)
            .read_json()
            .unwrap_or_default();
        if !status.is_success() {
            return Err(self.error(status.as_u16(), &data));
        }
        if data.is_null() {
            return Err(Error(
                "API_ERROR",
                format!("The Notes server at {base} did not answer with JSON"),
            ));
        }
        Ok(data)
    }

    pub fn health(&self) -> Result<String> {
        let data = self.request("GET", "/health", Value::Null)?;
        let base = self.base;
        if data["ok"] != true || !data["platform"].is_string() {
            return Err(config(format!(
                "{base} does not look like an apple-notes-api server\nSuggestion: Check the URL"
            )));
        }
        let platform = text(&data, "platform");
        if platform != "darwin" {
            return Err(config(format!(
                "The Notes server at {base} runs on {platform}, not macOS, so it cannot reach Notes.app"
            )));
        }
        Ok(match &data["version"] {
            Value::Null => "unknown".into(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
    }
}
