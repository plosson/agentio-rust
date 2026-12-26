use super::*;
use crate::oauth::{Callback, RedirectInput};
use std::collections::HashMap;
use std::net::TcpListener;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Flows {
    reserved: HashMap<String, Pending>,
    active: Vec<Active>,
    input: Option<RedirectInput>,
}
struct Active {
    id: u64,
    provider: Provider,
    callback: Callback,
}
impl Flows {
    pub fn reserve(&mut self, spec: &Value) -> Result<Value> {
        let pending = Pending::reserve(spec)?;
        let redirect = pending.provider.redirect.clone();
        self.reserved.insert(redirect.clone(), pending);
        Ok(json!({"redirectUri":redirect}))
    }

    pub fn cancel(&mut self, redirect: &str) {
        self.reserved.remove(redirect);
    }

    pub fn authorize(&mut self, id: u64, redirect: &str, auth: &str, manual: bool) -> Result<()> {
        let Pending { listener, provider } = self
            .reserved
            .remove(redirect)
            .ok_or_else(|| invalid("OAuth callback was not reserved"))?;
        crate::keys::origin(auth)?;
        let callback = Callback::start(listener, redirect, &provider.service, auth, manual)?;
        if self.input.is_none() {
            self.input = Some(RedirectInput::start()?);
        }
        self.active.push(Active {
            id,
            provider,
            callback,
        });
        Ok(())
    }

    // One stdin reader per hook. Match a pasted redirect to its own
    // reservation. Never broadcast a bare code to multiple providers.
    pub fn poll(&mut self, host: &mut Host) -> Result<bool> {
        if let Some(input) = &mut self.input {
            let completion = match input.poll() {
                Ok(None) => None,
                Err(err) => Some((0, Err(err))),
                Ok(Some(raw)) => {
                    let base = raw.split_once('?').map(|(base, _)| base);
                    let index = self
                        .active
                        .iter()
                        .position(|flow| Some(flow.provider.redirect.as_str()) == base)
                        .unwrap_or(0);
                    Some((index, self.active[index].provider.parse(raw, true)))
                }
            };
            if let Some((index, result)) = completion {
                self.input.take();
                let flow = self.active.remove(index);
                host.respond(flow.id, setup::reply(result))?;
            }
        }
        for i in (0..self.active.len()).rev() {
            let flow = &self.active[i];
            let result = match flow.callback.poll(Duration::ZERO) {
                Ok(None) => continue,
                Err(err) => Err(err),
                Ok(Some(incoming)) => {
                    incoming.finish(|raw, pasted| flow.provider.parse(raw, pasted))
                }
            };
            let flow = self.active.remove(i);
            host.respond(flow.id, setup::reply(result))?;
        }
        if self.active.is_empty() {
            if let Some(input) = self.input.take() {
                input.cancel();
            }
        } else if self.input.is_none() {
            self.input = Some(RedirectInput::start()?);
        }
        Ok(!self.active.is_empty())
    }
}

/// Hold the socket while the plugin builds its provider-specific authorization
/// URL. The plugin never needs access to the listener or the user's stdin.
struct Pending {
    listener: TcpListener,
    provider: Provider,
}
struct Provider {
    redirect: String,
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
        let port = listener.local_addr()?.port();
        let redirect = format!("http://{host}:{port}{path}");
        let state = spec["expectedState"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok(Self {
            listener,
            provider: Provider {
                redirect,
                state,
                service,
            },
        })
    }
}
impl Provider {
    fn parse(&self, raw: &str, pasted: bool) -> Result<Value> {
        let response = crate::oauth::answer(
            &self.service,
            raw,
            &self.redirect,
            self.state.as_deref(),
            pasted,
        )?;
        Ok(json!({
            "code":response.code, "bare":response.bare,
            "state":response.state, "iss":response.issuer
        }))
    }
}
