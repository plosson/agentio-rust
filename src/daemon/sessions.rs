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
        return Err(Error("API_ERROR", e.into()));
    }
    v.get_mut("result").map(Value::take).ok_or_else(down)
}

struct Operation {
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
            let response = match result {
                Ok(v) if self.command.op == "media" => {
                    let _ = send_media(self.req, v);
                    return;
                }
                Ok(v) if self.command.op == "status" => (200, status(&v, self.command.ro)),
                Ok(v) => (200, v),
                Err(Error(code, msg)) => (
                    if code == "PERMISSION_DENIED" {
                        403
                    } else {
                        502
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
fn send_media(req: Request, body: Value) -> std::io::Result<()> {
    let Some(bytes) = body["bytes"].as_str().and_then(|encoded| {
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
    }) else {
        return req.respond(json_response(
            502,
            json!({"error":"Invalid media","code":"API_ERROR"}),
        ));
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
    req.respond(r)
}
struct Pending {
    owner: String,
    created: Instant,
    worker: Worker,
    creds: Value,
    read_only: Option<bool>,
}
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
}
impl Sessions {
    pub fn new() -> Self {
        Self {
            token: random_key(),
            permits: Arc::new(()),
            next: None,
            active: HashMap::new(),
            pending: HashMap::new(),
        }
    }
    pub fn local(&self, req: &Request) -> bool {
        local_token(req, &self.token)
    }
    pub fn interval(&self) -> Duration {
        if self
            .active
            .values()
            .any(|w| w.running.is_some() || !w.queue.is_empty())
        {
            Duration::from_millis(20)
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
        self.pending.retain(|_, p| {
            let keep = data.is_some() && p.created.elapsed() < Duration::from_secs(130);
            if !keep {
                let _ =
                    fs::remove_dir_all(home.join("sessions").join(SERVICE).join(&p.worker.storage));
            }
            keep
        });
        if let Some(d) = data {
            for entry in items(&d["config"]["profiles"], SERVICE) {
                let Some(id) = vault::name(entry) else {
                    continue;
                };
                let c = &d["credentials"][SERVICE][id];
                if c["sessionKey"].is_string()
                    && !self.active.contains_key(id)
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
        pw: Option<&str>,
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
            serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| invalid("Invalid request body"))?
        } else {
            json!({})
        };
        if op == "pair" {
            if !manages(key) || key["readOnly"] == true {
                return Err(denied());
            }
            let owner = text(key, "id");
            if self.pending.get(&id).is_some_and(|p| p.owner != owner) {
                return Err(denied());
            }
            if method == "POST" {
                if self.pending.contains_key(&id) {
                    return Err(invalid("Already pairing this profile"));
                }
                let phone = b
                    .get("phone")
                    .map(|v| crate::whatsapp::phone(v.as_str().unwrap_or_default()))
                    .transpose()?;
                if b.get("readOnly").is_some_and(|v| !v.is_boolean()) {
                    return Err(invalid("Expected readOnly boolean"));
                }
                let creds = json!({"sessionId":random_key(),"sessionKey":random_key()});
                let worker = Worker::spawn(home, &creds, phone.as_deref())?;
                worker.start("status", &Value::Null, true)?;
                self.pending.insert(
                    id,
                    Pending {
                        owner: owner.into(),
                        worker,
                        creds,
                        created: Instant::now(),
                        read_only: b["readOnly"].as_bool(),
                    },
                );
                return Ok((202, json!({"state":"waiting"})));
            }
            if method == "DELETE" {
                if let Some(p) = self.pending.remove(&id) {
                    let _ = fs::remove_dir_all(
                        home.join("sessions").join(SERVICE).join(&p.worker.storage),
                    );
                }
                return Ok((204, Value::Null));
            }
            if method != "GET" {
                return Err(invalid("Invalid pairing request"));
            }
            let Some(p) = self.pending.get_mut(&id) else {
                return Ok((200, json!({"state":"expired"})));
            };
            let v = match p.worker.answers.try_recv() {
                Ok(reply) => reply?,
                Err(TryRecvError::Empty) => return Ok((200, json!({"state":"waiting"}))),
                Err(TryRecvError::Disconnected) => return Err(down()),
            };
            if v["state"] != "connected" {
                p.worker.start("status", &Value::Null, true)?;
                if v["state"] == "logged_out" {
                    return Ok((200, json!({"state":"error","message":"Phone disconnected"})));
                }
                return Ok((
                    200,
                    json!({"state":"waiting","qr":v["qr"],"code":v["code"],"art":v["art"]}),
                ));
            }
            let mut store = Store::open_with(home.to_owned(), &Args::default(), pw)?;
            let local = self.local(req);
            if !local
                && !authenticate(req, &store.data).is_some_and(|k| {
                    manages(k)
                        && k["readOnly"] != true
                        && text(k, "id") == owner
                        && (allowed(k, SERVICE, &id)
                            || !items(&store.data["config"]["profiles"], SERVICE)
                                .iter()
                                .any(|e| vault::name(e) == Some(&id)))
                })
            {
                return Err(denied());
            }
            let p = self.pending.remove(&id).unwrap();
            let profiles = &mut store.data["config"]["profiles"][SERVICE];
            if profiles.is_null() {
                *profiles = json!([])
            }
            let list = profiles
                .as_array_mut()
                .ok_or_else(|| config("Invalid profiles"))?;
            if let Some(e) = list.iter_mut().find(|v| vault::name(v) == Some(&id)) {
                if e.is_string() {
                    *e = json!({"name":id})
                }
                if let Some(ro) = p.read_only {
                    e["readOnly"] = json!(ro)
                }
            } else {
                list.push(json!({"name":id,"readOnly":p.read_only.unwrap_or(false)}))
            }
            store.data["credentials"][SERVICE][&id] = p.creds;
            if !local
                && let Some(keys) = store.data["config"]["apiKeys"].as_array_mut()
                && let Some(k) = keys.iter_mut().find(|k| k["id"] == owner)
                && let Some(scope) = k["allowedProfiles"].as_array_mut()
            {
                let label = json!(format!("{SERVICE}/{id}"));
                if !scope.contains(&label) {
                    scope.push(label)
                }
            }
            store.save()?;
            self.active.insert(id, p.worker);
            return Ok((200, json!({"state":"paired","account":v["account"]})));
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
            return Err(invalid("Unknown session operation"));
        }
        if ro && op == "send" {
            return Err(denied());
        }
        if ro {
            b["receipts"] = json!(false)
        }
        let worker = self.active.get_mut(&id).ok_or_else(down)?;
        if worker.queue.len() >= 16 || Arc::strong_count(&self.permits) > 32 {
            return Ok((429, json!({"error":"Session busy","code":"RATE_LIMITED"})));
        }
        self.next = Some((
            id,
            Operation {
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
