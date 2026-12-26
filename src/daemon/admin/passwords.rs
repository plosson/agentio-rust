//! Browser passphrases share one verification worker. Only the daemon loop
//! can issue a cookie, start registration or install a verified snapshot.
use super::*;
use std::{collections::VecDeque, thread::JoinHandle};

pub(super) enum Purpose {
    Unlock {
        secure: bool,
    },
    Register {
        sid: String,
        origin: String,
        name: String,
    },
}

struct Attempt {
    password: Zeroizing<String>,
    purpose: Purpose,
    window: Instant,
}
struct Running {
    worker: JoinHandle<(Zeroizing<String>, Result<Value>)>,
    window: Instant,
    reply: Option<(Purpose, Request)>,
    revision: Option<(u64, u64, std::time::SystemTime)>,
}

#[derive(Default)]
pub(super) struct Passwords {
    failures: limits::Limits,
    next: Option<Attempt>,
    waiting: VecDeque<(Attempt, Request)>,
    running: Option<Running>,
}

fn changed() -> Error {
    Error("VAULT_LOCKED", "Vault changed during request".into())
}

impl Passwords {
    pub(super) fn schedule(&mut self, input: &mut Value, purpose: Purpose) -> Result<(u16, Value)> {
        let Value::String(pw) = input["passphrase"].take() else {
            return Err(invalid("passphrase is required"));
        };
        let password = Zeroizing::new(pw);
        if password.is_empty() {
            return Err(invalid("passphrase is required"));
        }
        // A slow filesystem can hold work across limiter windows.
        if self.waiting.len() + usize::from(self.running.is_some()) >= 10 {
            return Err(Error(
                "RATE_LIMITED",
                "Too many pending passphrase checks".into(),
            ));
        }
        let window = self.failures.reserve_guess()?;
        self.next = Some(Attempt {
            password,
            purpose,
            window,
        });
        Ok((202, Value::Null))
    }
    pub(super) fn cancel(&mut self) {
        for (attempt, req) in self.waiting.drain(..) {
            self.failures.refund_guess(attempt.window);
            respond(req, error_response(changed()));
        }
        // Keep the worker until it finishes. Its result can still count as
        // a failed attempt but cannot unlock a locked or newly selected vault.
        if let Some(job) = &mut self.running
            && let Some((_, req)) = job.reply.take()
        {
            respond(req, error_response(changed()));
        }
    }
}

impl Admin {
    pub fn verifying(&self) -> bool {
        self.passwords.running.is_some() || !self.passwords.waiting.is_empty()
    }
    pub fn submit_password(&mut self, req: Request) -> Option<Request> {
        if let Some(next) = self.passwords.next.take() {
            self.passwords.waiting.push_back((next, req));
            None
        } else {
            Some(req)
        }
    }
    fn authorized(&self, purpose: &Purpose) -> bool {
        match purpose {
            Purpose::Unlock { .. } => true,
            Purpose::Register { sid, .. } => self.active(sid),
        }
    }
    fn finish_password(&mut self, job: Running, vault: VaultRef<'_>, data: &mut Option<Value>) {
        let result = job
            .worker
            .join()
            .map_err(|_| config("Password worker stopped"))
            .and_then(|(pw, result)| result.map(|snapshot| (pw, snapshot)));
        if !matches!(result, Err(Error("AUTH_FAILED", _))) {
            self.passwords.failures.refund_guess(job.window);
        }
        let Some((purpose, req)) = job.reply else {
            return;
        };
        if !self.authorized(&purpose) {
            respond(
                req,
                error_response(Error("AUTH_FAILED", "Unauthorized".into())),
            );
            return;
        }
        let response = result.and_then(|(pw, snapshot)| {
            if job.revision.is_none() || stamp(vault.path) != job.revision {
                return Err(changed());
            }
            match purpose {
                Purpose::Unlock { secure } => {
                    self.resident = Some(pw);
                    *data = Some(snapshot);
                    self.signed_in(secure);
                    Ok(json!({"ok":true}))
                }
                Purpose::Register { sid, origin, name } => {
                    let registration = self
                        .passkeys
                        .register(vault, &origin, &sid, "options", &json!({"name":name}))
                        .map_err(|e| passkeys::settings_error(vault, e))?;
                    match registration {
                        passkeys::Registration::Options(options) => Ok(options),
                        passkeys::Registration::Save(_) => {
                            Err(config("Unexpected passkey registration step"))
                        }
                    }
                }
            }
        });
        match response {
            Ok(body) => respond_with_cookie(req, 200, body.to_string(), self.cookie.take()),
            Err(e) => respond(req, error_response(e)),
        }
    }

    pub fn poll_passwords(&mut self, vault: VaultRef<'_>, data: &mut Option<Value>) {
        if let Some(job) = self
            .passwords
            .running
            .take_if(|job| job.worker.is_finished())
        {
            self.finish_password(job, vault, data);
        }
        if self.passwords.running.is_some() {
            return;
        }
        while let Some((attempt, req)) = self.passwords.waiting.pop_front() {
            let Attempt {
                password,
                purpose,
                window,
            } = attempt;
            if !self.authorized(&purpose) {
                self.passwords.failures.refund_guess(window);
                respond(
                    req,
                    error_response(Error("AUTH_FAILED", "Unauthorized".into())),
                );
                continue;
            }
            let revision = stamp(vault.path);
            let (home, path) = (vault.home.to_owned(), vault.path.to_owned());
            match std::thread::Builder::new()
                .name("vault-check".into())
                .spawn(move || {
                    let result = Store::read_snapshot(&home, &path, &password);
                    (password, result)
                }) {
                Ok(worker) => {
                    self.passwords.running = Some(Running {
                        worker,
                        window,
                        revision,
                        reply: Some((purpose, req)),
                    });
                    break;
                }
                Err(_) => {
                    self.passwords.failures.refund_guess(window);
                    respond(req, error_response(config("Cannot start password worker")));
                }
            }
        }
    }
}
