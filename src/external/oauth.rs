use super::*;
use tiny_http::Server;

/// Hold the socket while the plugin builds its provider-specific authorization
/// URL. The plugin never needs access to the listener or the user's stdin.
pub(super) struct Pending {
    listener: Server,
    pub redirect: String,
    state: Option<String>,
    service: String,
}
impl Pending {
    pub fn reserve(spec: &Value) -> Result<Self> {
        let host = spec["host"].as_str().unwrap_or("localhost");
        let path = spec["path"].as_str().unwrap_or("/callback");
        if !matches!(host, "localhost" | "127.0.0.1")
            || !path.starts_with('/')
            || path.starts_with("//")
            || path.contains(['?', '#', '\\'])
            || path.contains(char::is_control)
        {
            return Err(invalid(
                "Expected a loopback OAuth callback host and absolute path",
            ));
        }
        let service = text(spec, "serviceName").to_owned();
        let ports = if spec["port"].is_null() {
            3000..=3010
        } else {
            let port = spec["port"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|p| *p > 0)
                .ok_or_else(|| invalid("Invalid OAuth port"))?;
            port..=port
        };
        let listener=ports.clone().find_map(|port|Server::http(("127.0.0.1",port)).ok()).ok_or_else(||{
            if ports.start()==ports.end(){
                config(format!("{service} sign-in needs port {} on {host}, and another program is using it",ports.start()))
            }else{
                config("No available port found in range 3000-3010")
            }
        })?;
        let port = listener.server_addr().to_ip().unwrap().port();
        let redirect = format!("http://{host}:{port}{path}");
        let state = spec["expectedState"].as_str().map(str::to_string);
        Ok(Self {
            listener,
            redirect,
            state,
            service,
        })
    }
    pub fn finish(self, auth: &str, manual: bool) -> Result<Value> {
        crate::keys::origin(auth)?;
        eprintln!("Open this URL to authorize {}:\n{auth}", self.service);
        crate::oauth::wait(&self.listener, &self.redirect, auth, manual, |raw| {
            let mut answer = json!({"redirectUri":self.redirect});
            if !raw.starts_with("https://") && !raw.starts_with("http://") {
                answer["code"] = raw.into();
                return Ok(answer);
            }
            if raw.split_once('?').map(|s| s.0) != Some(self.redirect.as_str()) {
                return Err(Error(
                    "AUTH_FAILED",
                    "Invalid authorization redirect".into(),
                ));
            }
            let url = url::Url::parse(raw)
                .map_err(|_| invalid("Could not parse the pasted redirect URL"))?;
            for (key, value) in url.query_pairs() {
                match key.as_ref() {
                    "error" => {
                        return Err(Error(
                            "AUTH_FAILED",
                            format!("{} denied the authorization: {value}", self.service),
                        ));
                    }
                    "state" | "code" | "iss" => {
                        if !answer[key.as_ref()].is_null() {
                            return Err(Error(
                                "AUTH_FAILED",
                                "Duplicate OAuth callback parameter".into(),
                            ));
                        }
                        answer[key.as_ref()] = value.into_owned().into()
                    }
                    _ => (),
                }
            }
            if self.state.as_deref().is_some_and(|s| answer["state"] != s) {
                return Err(Error(
                    "AUTH_FAILED",
                    "OAuth state mismatch - possible CSRF attack".into(),
                ));
            }
            if text(&answer, "code").is_empty() {
                return Err(Error(
                    "AUTH_FAILED",
                    "Missing authorization code in OAuth callback".into(),
                ));
            }
            Ok(answer)
        })
    }
}
