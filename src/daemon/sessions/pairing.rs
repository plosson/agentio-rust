//! Pairing belongs to the daemon. A phone may finish linking after the CLI
//! disconnects, so HTTP polls only read the latest snapshot.
use super::*;

pub(super) enum PairRequest {
    Start {
        phone: Option<String>,
        read_only: Option<bool>,
    },
    Poll,
    Cancel,
}

impl PairRequest {
    pub(super) fn parse(req: &Request) -> Result<Self> {
        match req.method().as_str() {
            "POST" => {
                let body = parse_object(req.body(), false)?;
                let phone = body.get("phone").map(pairing_phone).transpose()?;
                let read_only = body
                    .get("readOnly")
                    .map(|flag| crate::keys::flag("readOnly", flag))
                    .transpose()?;
                Ok(Self::Start { phone, read_only })
            }
            "GET" => Ok(Self::Poll),
            "DELETE" => Ok(Self::Cancel),
            _ => Err(Error("NOT_FOUND", "Not found".into())),
        }
    }
}

pub(super) struct Outcome {
    owner: String,
    status: Value,
    ended: Instant,
}

pub(super) struct Pending {
    owner: String,
    // Snapshot the key fingerprint, never the bearer token. Recheck under
    // the vault's writer lock before accepting a new device.
    fingerprint: Option<String>,
    previous: Value,
    previous_key: [u8; 32],
    replacing: bool,
    retiring: Option<(Worker, Instant)>,
    worker: Worker,
    creds: Value,
    read_only: Option<bool>,
    phase: Phase,
    pub(super) cancellations: Vec<Request>,
}

enum Phase {
    Linking {
        started: Instant,
        waiting: Value,
        next_probe: Option<Instant>,
    },
    // The phone has finished. Discard its code and scan deadline while
    // the daemon waits for the writer, keeping the account private.
    Saving(Option<Instant>),
    RollingBack {
        status: Value,
        deadline: Instant,
    },
}

impl Pending {
    pub(super) fn closing_storage(&self) -> Option<&str> {
        self.retiring
            .as_ref()
            .map(|(worker, _)| worker.storage.as_str())
    }
    // A replacement uses a new store. Wait for the previous worker to
    // finish before publishing any pairing material or reusing its files.
    fn flushing(&mut self) -> bool {
        if let Some((worker, deadline)) = &mut self.retiring {
            if Instant::now() < *deadline && matches!(worker.child.try_wait(), Ok(None)) {
                return true;
            }
            self.retiring.take();
        }
        false
    }
    fn permitted(&self, id: &str, data: &Value) -> bool {
        let Ok(entry) = crate::profiles::named(data, SERVICE, id) else {
            return false;
        };
        let exists = entry.is_some();
        if exists != self.replacing
            || data["credentials"][SERVICE][id]["sessionId"] != self.previous
            || fingerprint(&data["credentials"][SERVICE][id]) != self.previous_key
        {
            return false;
        }
        let Some(hash) = &self.fingerprint else {
            return true;
        };
        items(&data["config"], "apiKeys").iter().any(|k| {
            k["id"] == self.owner
                && k["secretHash"] == *hash
                && manages(k)
                && (!exists || allowed(k, SERVICE, id))
        })
    }
    fn progress(&self) -> Value {
        match &self.phase {
            Phase::Linking { waiting, .. } => waiting.clone(),
            Phase::Saving(_) | Phase::RollingBack { .. } => json!({"state":"waiting"}),
        }
    }

    // Queue logout once, then close the command pipe. The worker drains
    // earlier probes before logout. Poll its exit without blocking the hub.
    fn rollback(&mut self, status: Value) {
        if matches!(self.phase, Phase::RollingBack { .. }) {
            return;
        }
        let _ = self
            .worker
            .start("logout", &json!({"provisional":true}), false);
        self.worker.input.take();
        self.phase = Phase::RollingBack {
            status,
            deadline: Instant::now() + Duration::from_secs(5),
        };
    }

    fn advance(&mut self, home: &Path) -> Result<Option<Value>> {
        match &mut self.phase {
            Phase::RollingBack { .. } => return Ok(None),
            Phase::Saving(None) => {
                self.check_worker()?;
                // The phone may have logged out without killing the worker.
                // Never hold the writer while waiting for a fresh reply.
                if crate::store::try_writer_lock(home)?.is_none() {
                    return Ok(None);
                }
                self.worker.start("status", &Value::Null, true)?;
                self.phase = Phase::Saving(Some(Instant::now() + Duration::from_secs(2)));
                return Ok(None);
            }
            Phase::Saving(Some(deadline)) => {
                if Instant::now() >= *deadline {
                    return Err(down());
                }
            }
            Phase::Linking {
                started, next_probe, ..
            } => {
                if started.elapsed() >= Duration::from_secs(180) {
                    return Ok(Some(json!({"state":"expired"})));
                }
                if let Some(next) = *next_probe {
                    if Instant::now() >= next {
                        self.worker.start("status", &Value::Null, true)?;
                        *next_probe = None;
                    }
                    return Ok(None);
                }
            }
        }
        let v = match self.worker.answers.try_recv() {
            Ok(reply) => reply?.0,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(down()),
        };
        match text(&v, "state") {
            "connected" => {
                let mut status = json!({"state":"paired"});
                if let Some(account) = v.get("account") {
                    status["account"] = account.clone();
                }
                Ok(Some(status))
            }
            "needs_pairing" | "closed" | "replaced" => {
                Ok(Some(json!({"state":"error","message":v["detail"]})))
            }
            "logged_out" => Ok(Some(
                json!({"state":"error","message":"Phone disconnected"}),
            )),
            "expired" => Ok(Some(json!({"state":"expired"}))),
            "error" => Ok(Some(json!({"state":"error","message":v["message"]}))),
            _ => {
                let Phase::Linking {
                    waiting, next_probe, ..
                } = &mut self.phase
                else {
                    return Err(down());
                };
                *waiting = json!({"state":"waiting"});
                for field in ["qr", "code"] {
                    if let Some(value) = v[field].as_str() {
                        waiting[field] = value.into()
                    }
                }
                *next_probe = Some(Instant::now() + Duration::from_millis(1250));
                Ok(None)
            }
        }
    }

    fn check_worker(&mut self) -> Result<()> {
        match self.worker.child.try_wait() {
            Ok(None) => Ok(()),
            _ => Err(down()),
        }
    }

    fn commit(&mut self, id: &str, vault: VaultRef<'_>, pw: Option<&str>) -> Result<Option<Value>> {
        let pw = pw.ok_or_else(|| Error("VAULT_LOCKED", "Vault locked".into()))?;
        // A connected reply may be stale while another writer holds the
        // vault. Abandon a dead worker even if the lock is still busy.
        self.check_worker()?;
        let Some(mut store) = vault.try_open(pw)? else {
            self.phase = Phase::Saving(None);
            return Ok(None);
        };
        if !self.permitted(id, &store.data) {
            return Err(denied());
        }
        crate::profiles::put(
            &mut store.data,
            SERVICE,
            id,
            self.creds.clone(),
            self.read_only,
            None,
        )?;
        if self.fingerprint.is_some()
            && let Some(keys) = store.data["config"]["apiKeys"].as_array_mut()
            && let Some(key) = keys.iter_mut().find(|k| k["id"] == self.owner)
            && let Some(scope) = key["allowedProfiles"].as_array_mut()
        {
            let label = json!(format!("{SERVICE}/{id}"));
            if !scope.contains(&label) {
                scope.push(label)
            }
        }
        // Opening and decrypting the vault can take time. Recheck before
        // publishing the new link and retiring the previous archive.
        self.check_worker()?;
        store.save()?;
        // A replacement may discard its old store only after the new
        // credentials are durable and no other profile references it.
        if let Some(old) = self.previous.as_str()
            && old.len() == 64
            && old.bytes().all(|c| c.is_ascii_hexdigit())
            && store.data["credentials"][SERVICE]
                .as_object()
                .is_some_and(|entries| entries.values().all(|v| v["sessionId"] != old))
        {
            discard_directory(vault.home.join("sessions").join(SERVICE).join(old));
        }
        Ok(Some(store.data))
    }
    pub(super) fn discard(self, home: &Path) {
        stop_workers(home, [self], [], true);
    }
}

// A phone may have linked since the last status response. Ask each
// provisional worker to log out before EOF, sharing one shutdown deadline.
fn stop_workers(
    home: &Path,
    pending: impl IntoIterator<Item = Pending>,
    active: impl IntoIterator<Item = Worker>,
    revoke: bool,
) {
    let mut dirs = Vec::new();
    let provisional = pending.into_iter().flat_map(|p| {
        dirs.push((
            home.join("sessions").join(SERVICE).join(&p.worker.storage),
            p.cancellations,
        ));
        let _ = p
            .worker
            .start("logout", &json!({"provisional":true}), false);
        p.retiring
            .map(|(worker, _)| worker)
            .into_iter()
            .chain([p.worker])
    });
    Worker::stop(active.into_iter().chain(provisional), revoke);
    for (dir, requests) in dirs {
        finish_rollback(dir, requests);
    }
}

fn finish_rollback(dir: std::path::PathBuf, requests: Vec<Request>) {
    discard_directory(dir);
    for req in requests {
        respond(req, (204, Value::Null));
    }
}

fn launch(home: &Path, creds: &Value, phone: Option<&str>) -> Result<Worker> {
    let root = home.join("sessions").join(SERVICE);
    crate::cli::paths::test_writable(&root, "plugin store")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    let dir = root.join(text(creds, "sessionId"));
    // Only roll back a directory that this attempt created exclusively.
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let result = Worker::spawn(home, creds, Startup::Pair(phone))
        .map_err(|_| down())
        .and_then(|worker| {
            worker.start("status", &Value::Null, true)?;
            Ok(worker)
        });
    if result.is_err() {
        discard_directory(dir);
    }
    result
}

impl Sessions {
    // A client may still be polling when another client removes the profile.
    // Retain the failure for the original caller, without retaining a device
    // account, pairing code, or provisional store in the outcome.
    pub(super) fn detach_pairing(&mut self, id: &str, removed: bool) -> Option<Pending> {
        let pending = self.pending.remove(id);
        if !removed {
            self.outcomes.remove(id);
        } else if let Some(p) = &pending {
            let status = match &p.phase {
                Phase::Linking { .. } => json!({"state":"error","message":"pairing was cancelled"}),
                Phase::Saving(_) => json!({"state":"error","message":"the profile was removed"}),
                Phase::RollingBack { status, .. } => status.clone(),
            };
            self.outcomes.insert(
                id.into(),
                Outcome {
                    owner: p.owner.clone(),
                    status,
                    ended: Instant::now(),
                },
            );
        } else if self
            .outcomes
            .get(id)
            .is_some_and(|o| o.status["state"] == "paired")
        {
            self.outcomes.remove(id);
        }
        pending
    }

    pub(super) fn stop_all(&mut self, home: &Path, revoke: bool) {
        self.outcomes.clear();
        stop_workers(
            home,
            self.pending.drain().map(|(_, p)| p),
            self.active.drain().map(|(id, w)| {
                audit::session(self.json, SERVICE, &id, "stopped");
                w
            }),
            revoke,
        );
    }
    pub(in crate::daemon) fn advance_pairings(
        &mut self,
        vault: VaultRef<'_>,
        data: &mut Value,
        pw: Option<&str>,
    ) -> bool {
        let home = vault.home;
        self.outcomes
            .retain(|_, o| o.ended.elapsed() < Duration::from_secs(600));
        let mut changed = false;
        let mut ended = vec![];
        for (id, p) in &mut self.pending {
            if p.flushing() {
                continue;
            }
            if let Phase::RollingBack { status, deadline } = &p.phase {
                if Instant::now() >= *deadline || !matches!(p.worker.child.try_wait(), Ok(None)) {
                    ended.push((id.clone(), status.clone()));
                }
                continue;
            }
            let result = if p.permitted(id, data) {
                p.advance(home)
            } else {
                Err(denied())
            };
            let mut status = match result {
                Ok(None) => continue,
                Ok(Some(v)) => v,
                Err(Error(_, msg)) => json!({"state":"error","message":msg}),
            };
            if status["state"] == "paired" {
                match p.commit(id, vault, pw) {
                    Ok(None) => continue,
                    Ok(Some(updated)) => {
                        *data = updated;
                        changed = true
                    }
                    Err(Error(_, msg)) => status = json!({"state":"error","message":msg}),
                }
            }
            if status["state"] == "paired" {
                ended.push((id.clone(), status));
            } else {
                p.rollback(status);
            }
        }
        for (id, status) in ended {
            let p = self.pending.remove(&id).unwrap();
            let paired = status["state"] == "paired";
            audit::session(
                self.json,
                SERVICE,
                &id,
                match text(&status, "state") {
                    "paired" => "paired",
                    "expired" => "pairing_expired",
                    _ => "pairing_error",
                },
            );
            self.outcomes.insert(
                id.clone(),
                Outcome {
                    owner: p.owner.clone(),
                    status,
                    ended: Instant::now(),
                },
            );
            if paired {
                self.active.insert(id, p.worker);
            } else {
                let dir = home.join("sessions").join(SERVICE).join(&p.worker.storage);
                // Drop also terminates a worker that exceeded its deadline.
                drop(p.worker);
                finish_rollback(dir, p.cancellations);
            }
        }
        changed
    }

    pub(super) fn pairing(
        &mut self,
        home: &Path,
        request: PairRequest,
        id: &str,
        data: &Value,
        key: &Value,
    ) -> Result<(u16, Value)> {
        let owner = text(key, "id");
        if let PairRequest::Start { phone, read_only } = request {
            crate::profiles::validate(id)?;
            // The upstream store encodes each non-slug byte as %XX.
            let length: usize = id
                .bytes()
                .map(|b| {
                    if b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-') {
                        1
                    } else {
                        3
                    }
                })
                .sum();
            if length > 200 {
                return Err(invalid(format!(
                    "Profile name \"{id}\" is too long for a session store\nSuggestion: Choose a shorter name"
                )));
            }
            if self.pending.contains_key(id) {
                return Err(invalid(format!(
                    "A pairing is already in progress for {SERVICE}/{id}\nSuggestion: Finish it, or wait for it to expire"
                )));
            }
            let creds = json!({"sessionId":random_key(),"sessionKey":random_key()});
            let worker = launch(home, &creds, phone.as_deref())?;
            let replacing = items(&data["config"]["profiles"], SERVICE)
                .iter()
                .any(|e| vault::name(e) == Some(id));
            let retiring = self.detach(id, None, data).and_then(|worker| {
                audit::session(self.json, SERVICE, id, "stopped");
                worker
                    .begin_stop(true)
                    .map(|w| (w, Instant::now() + Duration::from_secs(5)))
            });
            audit::session(
                self.json,
                SERVICE,
                id,
                if phone.is_some() {
                    "pairing method=code"
                } else {
                    "pairing method=qr"
                },
            );
            self.failed.remove(id);
            self.outcomes.remove(id);
            self.pending.insert(
                id.into(),
                Pending {
                    owner: owner.into(),
                    fingerprint: key["secretHash"].as_str().map(String::from),
                    previous: data["credentials"][SERVICE][id]["sessionId"].clone(),
                    previous_key: fingerprint(&data["credentials"][SERVICE][id]),
                    replacing,
                    retiring,
                    worker,
                    creds,
                    read_only,
                    cancellations: Vec::new(),
                    phase: Phase::Linking {
                        started: Instant::now(),
                        waiting: json!({"state":"waiting"}),
                        next_probe: None,
                    },
                },
            );
            return Ok((202, json!({"state":"waiting"})));
        }
        let status = self
            .pending
            .get(id)
            .filter(|p| p.owner == owner)
            .map(Pending::progress)
            .or_else(|| {
                self.outcomes
                    .get(id)
                    .filter(|o| o.owner == owner)
                    .map(|o| o.status.clone())
            })
            .ok_or_else(|| {
                Error(
                    "NOT_FOUND",
                    format!("No pairing in progress for {SERVICE}/{id}"),
                )
            })?;
        if matches!(request, PairRequest::Poll) {
            return Ok((200, status));
        }
        if let Some(p) = self.pending.get_mut(id) {
            p.cancellations.retain(|req| !req.cancelled());
            if p.cancellations.len() >= 16 {
                return Err(Error("RATE_LIMITED", "Session busy".into()));
            }
            p.rollback(json!({"state":"error","message":"pairing was cancelled"}));
            self.next = Some(Submission::CancelPairing(id.into()));
        }
        Ok((204, Value::Null))
    }
}

// Pairing accepts E.164 numbers only. Message recipients can also be JIDs.
fn pairing_phone(value: &Value) -> Result<String> {
    let number: String = value
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !js_space(*c) && !"()-".contains(*c))
        .collect();
    let digits = number.strip_prefix('+').unwrap_or(&number);
    if !(7..=15).contains(&digits.len())
        || digits.starts_with('0')
        || !digits.bytes().all(|c| c.is_ascii_digit())
    {
        return Err(invalid(
            "phone must be a number in international format\nSuggestion: For example: +33612345678",
        ));
    }
    Ok(format!("+{digits}"))
}
