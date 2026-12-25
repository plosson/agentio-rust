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
        let requested = if spec["port"].is_null() {
            0
        } else {
            spec["port"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|p| *p > 0)
                .ok_or_else(|| invalid("Invalid OAuth port"))?
        };
        let listener = crate::oauth::listen(&service, host, requested)?;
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
        crate::oauth::wait(
            &self.listener,
            &self.redirect,
            &self.service,
            auth,
            manual,
            |raw, pasted| {
                let response = crate::oauth::answer(
                    &self.service,
                    raw,
                    &self.redirect,
                    self.state.as_deref(),
                    pasted,
                )?;
                let mut answer = json!({"redirectUri":self.redirect,"code":response.code});
                if let Some(state) = response.state {
                    answer["state"] = state.into()
                }
                if let Some(issuer) = response.issuer {
                    answer["iss"] = issuer.into()
                }
                Ok(answer)
            },
        )
    }
}
