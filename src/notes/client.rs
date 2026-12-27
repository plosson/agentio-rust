use super::*;

pub(super) struct Client<'a> {
    pub base: &'a str,
    key: &'a str,
}

impl<'a> Client<'a> {
    pub fn new(c: &'a Value) -> Result<Self> {
        let base = crate::services::profile_base(c, "notes")?;
        let key = text(c, "apiKey");
        if base.is_empty() {
            return Err(config("Missing Notes URL"));
        }
        if key.is_empty() {
            return Err(config("Missing Notes API key"));
        }
        Ok(Self { base, key })
    }

    pub fn probe(c: &'a Value, key: &'a str) -> Result<Self> {
        Ok(Self {
            base: crate::services::profile_base(c, "notes")?,
            key,
        })
    }
    fn clean(&self, message: &str) -> String {
        crate::oauth::redact_with(message.to_owned(), [self.key], "[api key]")
    }
    fn validation_error(&self, data: &Value) -> Error {
        // Match the form-level spread and Object.entries field order. Clean
        // string errors before spreading so a reflected key stays private.
        let mut parts: Vec<String> = match &data["formErrors"] {
            Value::Null => Vec::new(),
            Value::Array(values) => values
                .iter()
                .map(|value| {
                    if value.is_null() {
                        String::new()
                    } else {
                        js_label(value)
                    }
                })
                .collect(),
            Value::String(message) => self.clean(message).chars().map(|c| c.to_string()).collect(),
            _ => {
                return Error(
                    "UNKNOWN_ERROR",
                    "Spread syntax requires ...iterable[Symbol.iterator] to be a function".into(),
                );
            }
        };
        let fields = js_object_fields(&data["fieldErrors"]);
        if let Some(fields) = fields.as_object() {
            let mut entries: Vec<_> = fields.iter().collect();
            entries.sort_by_key(|(name, _)| js_index(name));
            for (field, errors) in entries {
                let list = match errors {
                    Value::Null => String::new(),
                    Value::Array(values) => js_join(values, ", "),
                    _ => return Error("UNKNOWN_ERROR", r#"(errors ?? []).join is not a function. (In '(errors ?? []).join(", ")', '(errors ?? []).join' is undefined)"#.into()),
                };
                parts.push(format!("{field}: {list}"));
            }
        }
        let reason = if parts.is_empty() {
            "invalid request".into()
        } else {
            self.clean(&parts.join("; "))
        };
        invalid(format!("The Notes server refused the request: {reason}"))
    }
    fn error(&self, status: u16, data: &Value) -> Error {
        let base = self.base;
        let msg = self.clean(text(data, "message").trim_matches(js_space));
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
            "ValidationError"=>self.validation_error(&data["issues"]),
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

    pub fn request(
        &self,
        method: &str,
        path: &str,
        payload: Value,
        fields: Fields,
    ) -> Result<Value> {
        let base = self.base;
        let key = (path != "/health").then_some(self.key);
        let mut res=crate::services::request_following_redirects(method,&format!("{base}{path}"),key,&payload,"application/json",std::time::Duration::from_secs(60),crate::services::FETCH_REDIRECT_LIMIT)
            .map_err(|_|Error("NETWORK_ERROR",format!("Cannot reach the Notes server at {base}\nSuggestion: Check the URL, your network or Tailscale, and that the server is running on the Mac")))?;
        let status = res.status();
        // A successful write can include the entire note and its attachments.
        // Validate the response before trusting the summary, without treating
        // unrelated metadata as a failed write or submitting it again.
        let fields = if status.is_success() {
            fields
        } else {
            &[
                ("error", Keep),
                ("message", Keep),
                (
                    "issues",
                    Object(&[("formErrors", Keep), ("fieldErrors", Keep)]),
                ),
            ]
        };
        let data = crate::services::response_json(res.body_mut(), 128 * 1024 * 1024, fields)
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
        let data = self.request(
            "GET",
            "/health",
            Value::Null,
            &[("ok", Keep), ("platform", Keep), ("version", Keep)],
        )?;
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
            other => js_label(other),
        })
    }
}
