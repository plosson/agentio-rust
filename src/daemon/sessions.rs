//! A paired device lives in an isolated worker with its own encrypted databases.
//! A replacement is provisional until the phone connects and the vault commits.
use super::*;
use crate::{
    crypto::random_key,
    google::{items, text},
    store::Store,
};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::DirBuilderExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
};
const SERVICE: &str = "whatsapp";
fn denied() -> Error {
    Error("PERMISSION_DENIED", "Session access denied".into())
}
fn down() -> Error {
    Error("API_ERROR", "WhatsApp worker unavailable".into())
}
struct Worker {
    child: Child,
    input: Sender<Value>,
    answers: Receiver<Result<Value>>,
    running: Option<(Job, Instant)>,
    queue: VecDeque<Job>,
    storage: String,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some((job, _)) = self.running.take() {
            job.finish(Err(denied()))
        }
        for job in self.queue.drain(..) {
            job.finish(Err(denied()))
        }
    }
}
impl Worker {
    fn spawn(home: &Path, c: &Value, phone: Option<&str>) -> Result<Self> {
        let storage = text(c, "sessionId");
        let secret = text(c, "sessionKey");
        if [storage, secret]
            .iter()
            .any(|k| k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(config("Pair the WhatsApp profile with this daemon"));
        }
        let dir = home.join("sessions").join(SERVICE).join(storage);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let exe = env::current_exe()?.with_file_name("agentio-session");
        let mut child = Command::new(exe)
            .env_clear()
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| down())?;
        let output = child.stdout.take().unwrap();
        let init = json!({"key":secret,"phone":phone,"offline":cfg!(test)});
        let mut stdin = child.stdin.take().unwrap();
        let (input, commands) = channel::<Value>();
        let (tx, answers) = channel();
        // One request per JSON line, with no request IDs. Only this thread
        // owns the pipes. The daemon retains the child so lock can stop it.
        std::thread::spawn(move || {
            if writeln!(stdin, "{init}").is_err() {
                return;
            }
            let mut replies = BufReader::new(output).lines();
            for cmd in commands {
                if writeln!(stdin, "{cmd}").is_err() {
                    break;
                }
                let Some(Ok(line)) = replies.next() else {
                    break;
                };
                if tx.send(parse_reply(&line)).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            input,
            child,
            answers,
            storage: storage.into(),
            running: None,
            queue: VecDeque::new(),
        })
    }
    fn start(&self, op: &str, params: &Value, ro: bool) -> Result<()> {
        self.input
            .send(json!({"op":op,"params":params,"readOnly":ro}))
            .map_err(|_| down())
    }
    fn probe(&mut self) -> Result<Value> {
        if self.running.is_some() || !self.queue.is_empty() {
            return Err(config("session busy"));
        }
        self.start("status", &Value::Null, true)?;
        self.answers
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| {
                let _ = self.child.kill();
                down()
            })?
    }

    fn poll(&mut self, id: &str, data: &Value, token: &str) {
        while self
            .queue
            .front()
            .is_some_and(|job| Instant::now() >= job.command.deadline)
        {
            self.queue.pop_front().unwrap().finish(Err(down()));
        }
        if let Some((job, deadline)) = self.running.take() {
            let result = match self.answers.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) if Instant::now() < deadline => {
                    self.running = Some((job, deadline));
                    return;
                }
                Err(_) => {
                    let _ = self.child.kill();
                    job.finish(Err(down()));
                    return;
                }
            };
            let result = if job.authorized(id, data, token) {
                result
            } else {
                Err(denied())
            };
            job.finish(result);
        }
        while let Some(job) = self.queue.pop_front() {
            if !job.authorized(id, data, token) {
                job.finish(Err(denied()));
                continue;
            }
            let cmd = &job.command;
            if Instant::now() >= cmd.deadline || self.start(&cmd.op, &cmd.params, cmd.ro).is_err() {
                job.finish(Err(down()));
                continue;
            }
            let deadline = cmd.deadline;
            self.running = Some((job, deadline));
            break;
        }
    }
}

fn parse_reply(line: &str) -> Result<Value> {
    let mut v: Value = serde_json::from_str(line).map_err(|_| down())?;
    if let Some(e) = v["error"].as_str() {
        let code = match text(&v, "code") {
            "NOT_FOUND" => "NOT_FOUND",
            "INVALID_PARAMS" => "INVALID_PARAMS",
            _ => "API_ERROR",
        };
        return Err(Error(code, e.into()));
    }
    v.get_mut("result").map(Value::take).ok_or_else(down)
}

struct Operation {
    audit: Option<Audit>,
    op: String,
    params: Value,
    ro: bool,
    deadline: Instant,
}
struct Job {
    req: Request,
    command: Operation,
    // Limit outstanding requests including network writes to slow clients.
    permit: Arc<()>,
}
impl Job {
    fn authorized(&self, id: &str, data: &Value, token: &str) -> bool {
        let Some(entry) = items(&data["config"]["profiles"], SERVICE)
            .iter()
            .find(|p| vault::name(p) == Some(id))
        else {
            return false;
        };
        let writable = entry["readOnly"] != true;
        if local_token(&self.req, token) {
            return self.command.ro || writable;
        }
        authenticate(&self.req, data).is_some_and(|k| {
            allowed(k, SERVICE, id) && (self.command.ro || writable && k["readOnly"] != true)
        })
    }
    fn finish(self, result: Result<Value>) {
        std::thread::spawn(move || {
            let _permit = self.permit;
            if self.command.op == "media"
                && let Ok(v) = result
            {
                let response = media_response(v);
                if let Some(audit) = self.command.audit {
                    audit.log(
                        if response.status_code().0 == 200 {
                            "ok"
                        } else {
                            "api_error"
                        },
                        None,
                    );
                }
                let _ = self.req.respond(response);
                return;
            }
            if let Some(audit) = self.command.audit {
                audit.finish(&result);
            }
            let response = match result {
                Ok(v) if self.command.op == "status" => (200, status(&v, self.command.ro)),
                Ok(v) => (200, v),
                Err(Error(code, msg)) => (
                    match code {
                        "PERMISSION_DENIED" => 403,
                        "NOT_FOUND" => 404,
                        "INVALID_PARAMS" => 400,
                        _ => 502,
                    },
                    json!({"error":msg,"code":code}),
                ),
            };
            let _ = self.req.respond(json_response(response.0, response.1));
        });
    }
}
fn status(v: &Value, ro: bool) -> Value {
    let state = match text(v, "state") {
        "connected" => "open",
        "reconnecting" => "connecting",
        "pairing" | "logged_out" => "needs_pairing",
        other => other,
    };
    json!({"state":state,"account":v["account"],"readOnly":ro})
}
fn json_response(code: u16, v: Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(v.to_string())
        .with_status_code(code)
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap())
}
fn media_response(body: Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let Some(bytes) = body["bytes"].as_str().and_then(|encoded| {
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
    }) else {
        return json_response(502, json!({"error":"Invalid media","code":"API_ERROR"}));
    };
    let name = crate::whatsapp::filename(&body);
    let mime = body["media"]["mimetype"]
        .as_str()
        .unwrap_or("application/octet-stream");
    let mut r = Response::from_data(bytes)
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    if !mime.contains(['\r', '\n'])
        && let Ok(h) = Header::from_bytes("Content-Type", mime)
    {
        r.add_header(h)
    }
    if let Ok(h) = Header::from_bytes(
        "Content-Disposition",
        format!("attachment; filename*=UTF-8''{}", crate::google::enc(&name)),
    ) {
        r.add_header(h)
    }
    r
}
mod pairing;
use pairing::{Outcome, Pending};
fn local_token(req: &Request, token: &str) -> bool {
    req.headers().iter().any(|h| {
        h.field.equiv("Authorization")
            && h.value
                .as_str()
                .strip_prefix("Bearer ")
                .is_some_and(|s| bool::from(s.as_bytes().ct_eq(token.as_bytes())))
    })
}
pub struct Sessions {
    permits: Arc<()>,
    next: Option<(String, Operation)>,
    pub token: String,
    active: HashMap<String, Worker>,
    pending: HashMap<String, Pending>,
    outcomes: HashMap<String, Outcome>,
}
impl Sessions {
    pub fn new() -> Self {
        Self {
            token: random_key(),
            permits: Arc::new(()),
            next: None,
            active: HashMap::new(),
            pending: HashMap::new(),
            outcomes: HashMap::new(),
        }
    }
    pub fn local(&self, req: &Request) -> bool {
        local_token(req, &self.token)
    }
    /// The vault edit commits first. A rename keeps the same random storage
    /// ID so reconciliation can reopen it without moving any database files.
    pub(super) fn edit_profile(
        &mut self,
        store: &mut Store,
        id: &str,
        to: Option<&str>,
    ) -> Result<()> {
        let old = store.data["credentials"][SERVICE][id]["sessionId"]
            .as_str()
            .map(str::to_owned);
        crate::profiles::mutate_name(&mut store.data, SERVICE, id, to)?;
        store.save()?;
        if to == Some(id) {
            return Ok(());
        }
        self.outcomes.remove(id);
        if let Some(pairing) = self.pending.remove(id) {
            pairing.discard(&store.home);
        }
        let worker = self.active.remove(id);
        if let Some(new_name) = to {
            drop(worker);
            crate::usage::rename(&store.path, SERVICE, id, new_name);
            self.reconcile(&store.home, Some(&store.data));
            return Ok(());
        }
        // Never log out or unlink a store still referenced by another
        // profile, including old imports with duplicated credentials.
        let Some(old) = old.filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return Ok(());
        };
        if store.data["credentials"][SERVICE]
            .as_object()
            .is_none_or(|entries| entries.values().any(|v| v["sessionId"] == old))
        {
            return Ok(());
        }
        if let Some(worker) = worker
            && worker.storage == old
        {
            // Bounded best effort. Never submit queued user operations after deletion.
            if worker.start("logout", &Value::Null, false).is_ok() {
                let deadline = Instant::now() + Duration::from_secs(3);
                for _ in 0..=usize::from(worker.running.is_some()) {
                    if worker
                        .answers
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(store.home.join("sessions").join(SERVICE).join(old));
        Ok(())
    }
    pub fn shutdown(&mut self, home: &Path) {
        self.clear_pairings(home);
        // Closing the command channels delivers EOF to the worker, which
        // flushes its session store before exiting. Bound the total wait.
        for worker in self.active.values_mut() {
            let (closed, _) = channel();
            worker.input = closed;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.active.is_empty() && Instant::now() < deadline {
            self.active
                .retain(|_, w| matches!(w.child.try_wait(), Ok(None)));
            if !self.active.is_empty() {
                std::thread::sleep(Duration::from_millis(20))
            }
        }
        self.active.clear();
    }
    pub fn interval(&self) -> Duration {
        if self
            .active
            .values()
            .any(|w| w.running.is_some() || !w.queue.is_empty())
        {
            Duration::from_millis(20)
        } else if !self.pending.is_empty() {
            Duration::from_millis(125)
        } else {
            Duration::from_secs(2)
        }
    }
    pub fn poll(&mut self, data: Option<&Value>) {
        if let Some(data) = data {
            for (id, w) in &mut self.active {
                w.poll(id, data, &self.token)
            }
        }
    }
    pub fn deferred(&self) -> bool {
        self.next.is_some()
    }
    pub fn submit(&mut self, req: Request) {
        let (id, command) = self.next.take().unwrap();
        self.active.get_mut(&id).unwrap().queue.push_back(Job {
            req,
            command,
            permit: self.permits.clone(),
        });
    }
    pub fn health(&mut self, id: &str) -> Result<String> {
        let worker = self
            .active
            .get_mut(id)
            .ok_or_else(|| config("session needs_pairing"))?;
        let v = worker.probe()?;
        if matches!(text(&v, "state"), "open" | "connected") {
            Ok(text(&v, "account").into())
        } else {
            Err(config(format!("session {}", text(&v, "state"))))
        }
    }
    pub fn reconcile(&mut self, home: &Path, data: Option<&Value>) {
        self.active.retain(|id, w| {
            data.is_some_and(|d| d["credentials"][SERVICE][id]["sessionId"] == w.storage)
                && w.child.try_wait().ok() == Some(None)
        });
        if data.is_none() {
            self.clear_pairings(home)
        }
        if let Some(d) = data {
            for entry in items(&d["config"]["profiles"], SERVICE) {
                let Some(id) = vault::name(entry) else {
                    continue;
                };
                let c = &d["credentials"][SERVICE][id];
                if c["sessionKey"].is_string()
                    && !self.active.contains_key(id)
                    && !self.pending.contains_key(id)
                    && let Ok(w) = Worker::spawn(home, c, None)
                {
                    self.active.insert(id.into(), w);
                }
            }
        }
    }
    pub fn route(
        &mut self,
        home: &Path,
        req: &mut Request,
        path: &str,
        data: &Value,
        key: &Value,
        json: bool,
    ) -> Result<(u16, Value)> {
        let parts = path.split('/').collect::<Vec<_>>();
        let ["", "v1", "sessions", "whatsapp", raw, tail @ ..] = parts.as_slice() else {
            return Err(invalid("Unsupported session route"));
        };
        let id = decode_name(raw)?;
        let op = match tail {
            [] => "status",
            [action] => *action,
            _ => return Err(invalid("Invalid session operation")),
        };
        let method = req.method().as_str().to_string();
        let entry = items(&data["config"]["profiles"], SERVICE)
            .iter()
            .find(|p| vault::name(p) == Some(&id));
        if entry.is_some() && !allowed(key, SERVICE, &id) {
            return Err(denied());
        }
        let mut b = if method == "POST" {
            let mut bytes = vec![];
            req.as_reader().take(1048577).read_to_end(&mut bytes)?;
            if bytes.len() > 1048576 {
                return Err(invalid("Request too large"));
            }
            if bytes.iter().all(u8::is_ascii_whitespace) && op != "pair" {
                json!({})
            } else {
                let body: Value =
                    serde_json::from_slice(&bytes).map_err(|_| invalid("Body must be JSON"))?;
                if !body.is_object() {
                    return Err(invalid("Body must be a JSON object"));
                }
                body
            }
        } else {
            json!({})
        };
        if op == "pair" {
            let result = self.pairing(home, &method, &id, &b, data, key);
            if matches!(method.as_str(), "POST" | "DELETE")
                && manages(key)
                && key["readOnly"] != true
            {
                let action = if method == "POST" {
                    "pair"
                } else {
                    "pair.cancel"
                };
                Audit::new(json, key, action, SERVICE, &id).finish(&result);
            }
            return result;
        }
        let entry =
            entry.ok_or_else(|| Error("PROFILE_NOT_FOUND", "No such session profile".into()))?;
        let ro = entry["readOnly"] == true || key["readOnly"] == true;
        if op == "status" && method == "GET" {
            if !self.active.contains_key(&id) {
                return Ok((200, status(&json!({"state":"needs_pairing"}), ro)));
            }
        } else if method != "POST"
            || !matches!(op, "contacts" | "conversations" | "send" | "media" | "read")
        {
            return Err(Error(
                "NOT_FOUND",
                format!("Unknown WhatsApp operation: {op}"),
            ));
        }
        let audit =
            (op != "status").then(|| Audit::new(json, key, &format!("session.{op}"), SERVICE, &id));
        if ro && op == "send" {
            if let Some(event) = audit {
                event.log("read_only", None);
            }
            return Err(Error(
                "PERMISSION_DENIED",
                format!("Cannot send: profile \"{id}\" is read-only"),
            ));
        }
        let worker = match validate_operation(op, &mut b, ro)
            .and_then(|_| self.active.get_mut(&id).ok_or_else(down))
        {
            Ok(worker) => worker,
            Err(e) => {
                if let Some(event) = audit {
                    event.log(e.0, None);
                }
                return Err(e);
            }
        };
        if worker.queue.len() >= 16 || Arc::strong_count(&self.permits) > 32 {
            return Ok((429, json!({"error":"Session busy","code":"RATE_LIMITED"})));
        }
        self.next = Some((
            id,
            Operation {
                audit,
                op: op.into(),
                params: b,
                ro,
                deadline: Instant::now()
                    + Duration::from_secs(if op == "media" { 255 } else { 55 }),
            },
        ));
        Ok((202, Value::Null))
    }
}

// Validate the daemon API independently of CLI parsing. The worker only
// receives normalized limits and the effective receipt policy.
fn validate_operation(op: &str, body: &mut Value, ro: bool) -> Result<()> {
    let string = |key: &str| {
        body[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid(format!("{key} must be a non-empty string")))
    };
    match op {
        "send" => {
            string("to")?;
            if string("text")?.encode_utf16().count() > 65536 {
                return Err(invalid("A message is at most 65536 characters"));
            }
        }
        "contacts" if body.get("query").is_some() => {
            string("query")?;
        }
        "media" => {
            string("chat")?;
            string("id")?;
        }
        "read" | "conversations" => {
            let field = if op == "read" {
                string("chat")?;
                "last"
            } else {
                "limit"
            };
            if let Some(v) = body.get(field) {
                let n = v
                    .as_f64()
                    .filter(|n| n.fract() == 0. && (1.0..=500.0).contains(n))
                    .ok_or_else(|| {
                        invalid(format!("{field} must be a whole number from 1 to 500"))
                    })?;
                body[field] = json!(n as u64);
            }
            if op == "read" {
                body["receipts"] = json!(!ro && body["receipts"] != false)
            }
        }
        _ => (),
    }
    Ok(())
}
