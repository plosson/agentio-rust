//! A paired device lives in an isolated worker with its own encrypted databases.
//! A replacement is provisional until the phone connects and the vault commits.
use super::*;
use crate::{
    crypto::random_key,
    google::{items, text},
    store::Store,
};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read, Seek, Write},
    os::unix::fs::DirBuilderExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, TryRecvError, channel},
    },
};
const SERVICE: &str = "whatsapp";
fn discard_directory(dir: std::path::PathBuf) {
    if paths::test_writable(&dir, "plugin store").is_ok() {
        let _ = fs::remove_dir_all(dir);
    }
}
fn denied() -> Error {
    Error("PERMISSION_DENIED", "Session access denied".into())
}
fn down() -> Error {
    Error("API_ERROR", "WhatsApp worker unavailable".into())
}
fn fingerprint(c: &Value) -> [u8; 32] {
    Sha256::digest(text(c, "sessionKey").as_bytes()).into()
}

#[derive(Clone, Copy)]
enum StartFailure {
    Missing,
    Mismatch,
    Unavailable,
}

struct FailedStore {
    storage: String,
    key: [u8; 32],
    reason: StartFailure,
    retry: Instant,
}
fn inactive_error(id: &str, state: &str, detail: &str) -> Error {
    if state == "needs_pairing" {
        Error(
            "AUTH_EXPIRED",
            format!(
                "The {SERVICE} profile \"{id}\" needs pairing: {detail}\nSuggestion: Run: agentio {SERVICE} profile add --profile {id}"
            ),
        )
    } else {
        Error(
            "API_ERROR",
            format!(
                "No {SERVICE} session is running for \"{id}\": {detail}\nSuggestion: Check the daemon log"
            ),
        )
    }
}
impl StartFailure {
    fn status(self) -> (&'static str, &'static str) {
        match self {
            Self::Missing => ("needs_pairing", "the store is missing"),
            Self::Mismatch => ("needs_pairing", "the store does not match its key"),
            Self::Unavailable => ("closed", "WhatsApp worker unavailable"),
        }
    }
    fn outcome(self) -> &'static str {
        match self {
            Self::Missing => "needs_pairing reason=missing",
            Self::Mismatch => "needs_pairing reason=key_mismatch",
            Self::Unavailable => "failed reason=WhatsApp worker unavailable",
        }
    }
}
type WorkerReply = (Value, Option<(fs::File, u64)>);
struct Worker {
    key: [u8; 32],
    child: Child,
    input: Option<Sender<Value>>,
    answers: Receiver<Result<WorkerReply>>,
    latest: Arc<std::sync::Mutex<Option<Value>>>,
    running: Option<(Job, Instant)>,
    probe: Option<Instant>,
    waiters: Vec<Sender<Result<Value>>>,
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
enum Startup<'a> {
    Resume { id: &'a str, json: bool },
    Pair(Option<&'a str>),
}
impl Worker {
    fn matches(&self, credentials: &Value) -> bool {
        credentials["sessionId"] == self.storage && fingerprint(credentials) == self.key
    }

    // Send EOF to all workers before waiting for any one of them. On
    // revocation, kill outstanding operations without waiting for a reply.
    // Drop rejects queued requests and terminates any worker that hangs.
    fn begin_stop(mut self, revoke: bool) -> Option<Self> {
        if revoke && (self.running.is_some() || self.probe.is_some()) {
            return None;
        }
        self.input.take();
        Some(self)
    }
    fn stop(workers: impl IntoIterator<Item = Self>, revoke: bool) {
        let mut closing: Vec<_> = workers
            .into_iter()
            .filter_map(|w| w.begin_stop(revoke))
            .collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !closing.is_empty() && Instant::now() < deadline {
            closing.retain_mut(|w| matches!(w.child.try_wait(), Ok(None)));
            if !closing.is_empty() {
                std::thread::sleep(Duration::from_millis(10))
            }
        }
    }

    fn spawn(
        home: &Path,
        c: &Value,
        startup: Startup<'_>,
    ) -> std::result::Result<Self, StartFailure> {
        let storage = text(c, "sessionId");
        let secret = text(c, "sessionKey");
        if [storage, secret]
            .iter()
            .any(|k| k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(StartFailure::Mismatch);
        }
        let dir = home.join("sessions").join(SERVICE).join(storage);
        paths::test_writable(&dir, "plugin store").map_err(|_| StartFailure::Unavailable)?;
        let (phone, field) = match startup {
            Startup::Resume { .. } => {
                // Opening SQLite creates a new database. Never do that for a lost device.
                match fs::metadata(dir.join("device.db")) {
                    Ok(m) if m.is_file() => (None, "key"),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        // Only the worker can verify an interrupted logout
                        // in the encrypted archive. Never guess from its size.
                        if !dir.join("messages.db").is_file() {
                            return Err(StartFailure::Missing);
                        }
                        (None, "recoveryKey")
                    }
                    _ => return Err(StartFailure::Unavailable),
                }
            }
            Startup::Pair(phone) => (phone, "key"),
        };
        let exe = env::current_exe()
            .map_err(|_| StartFailure::Unavailable)?
            .with_file_name("agentio-session");
        let mut child = Command::new(exe)
            .env_clear()
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| StartFailure::Unavailable)?;
        let output = child.stdout.take().unwrap();
        let init = json!({"binaryMedia":true,"statusFrames":true,(field):secret,"phone":phone,
            "resume":matches!(startup,Startup::Resume { .. }),
            "pairing":matches!(startup,Startup::Pair(_)),"offline":cfg!(test)});
        let resumed = match startup {
            Startup::Resume { id, json } => Some((id.to_owned(), json)),
            Startup::Pair(_) => None,
        };
        let mut stdin = child.stdin.take().unwrap();
        let (input, commands) = channel::<Value>();
        let (tx, answers) = channel();
        let latest = Arc::new(std::sync::Mutex::new(None));
        let updates = latest.clone();
        // One request per JSON line, with no request IDs. Only this thread
        // owns the pipes. The daemon retains the child so lock can stop it.
        std::thread::spawn(move || {
            if writeln!(stdin, "{init}").is_err() {
                return;
            }
            let mut replies = BufReader::new(output);
            // The child can exit while SQLCipher opens. Report startup only
            // after the worker has answered a private readiness probe.
            if let Some((id, json)) = resumed {
                let probe = json!({"op":"status","params":null,"readOnly":true});
                if writeln!(stdin, "{probe}").is_err() {
                    return;
                }
                let Ok(reply) = read_reply(&mut replies, false, &updates) else {
                    return;
                };
                if reply.is_ok() {
                    audit::session(json, SERVICE, &id, "started");
                }
            }
            for cmd in commands {
                if writeln!(stdin, "{cmd}").is_err() {
                    break;
                }
                let Ok(reply) = read_reply(&mut replies, cmd["op"] == "media", &updates) else {
                    break;
                };
                if tx.send(reply).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            input: Some(input),
            key: fingerprint(c),
            child,
            answers,
            latest,
            storage: storage.into(),
            running: None,
            probe: None,
            waiters: Vec::new(),
            queue: VecDeque::new(),
        })
    }
    fn start(&self, op: &str, params: &Value, ro: bool) -> Result<()> {
        self.input
            .as_ref()
            .ok_or_else(down)?
            .send(json!({"op":op,"params":params,"readOnly":ro}))
            .map_err(|_| down())
    }
    // Bounded best effort. A command already on the pipe replies before
    // logout. Commands still in the queue are rejected when the worker drops.
    fn logout(&self) {
        if self.start("logout", &Value::Null, false).is_ok() {
            let deadline = Instant::now() + Duration::from_secs(3);
            for _ in 0..=usize::from(self.running.is_some() || self.probe.is_some()) {
                if self
                    .answers
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_err()
                {
                    break;
                }
            }
        }
    }
    // Idle requests always query the worker. Only use the live side frames
    // while another operation actually owns the request/reply channel.
    fn busy_status(&self, ro: bool) -> Option<Value> {
        self.input.as_ref()?;
        self.running.as_ref()?;
        self.latest.lock().unwrap().as_ref().map(|v| status(v, ro))
    }

    fn probe(&mut self) -> Result<Receiver<Result<Value>>> {
        let (tx, rx) = channel();
        if let Some(snapshot) = self.busy_status(false) {
            let _ = tx.send(Ok(snapshot));
            return Ok(rx);
        }
        if self.waiters.len() >= 32 {
            return Err(config("session busy"));
        }
        if self.running.is_none() && self.probe.is_none() {
            self.start("status", &Value::Null, true)?;
            self.probe = Some(Instant::now() + Duration::from_secs(2));
        }
        self.waiters.push(tx);
        Ok(rx)
    }

    fn finish_probes(&mut self, result: Result<Value>) {
        for tx in self.waiters.drain(..) {
            let _ = tx.send(match &result {
                Ok(v) => Ok(v.clone()),
                Err(e) => Err(Error(e.0, e.1.clone())),
            });
        }
    }

    fn poll(&mut self, data: &Value, token: &str, pending: &HashMap<String, Pending>) {
        // Reconciliation owns the final reply once the process has exited.
        if self.input.is_none() {
            return;
        }
        if let Some(deadline) = self.probe.take() {
            let result = match self.answers.try_recv() {
                Ok(reply) => reply.map(|(v, _)| status(&v, false)),
                Err(reason) if Instant::now() < deadline => {
                    let deadline = reply_deadline(reason, deadline);
                    self.probe = Some(deadline);
                    return;
                }
                Err(_) => {
                    let _ = self.child.kill();
                    Err(down())
                }
            };
            self.finish_probes(result);
        }
        // Requests can arrive before the first status frame. Serve them as
        // soon as it arrives, without consuming the running command's reply.
        let snapshot =
            if !self.waiters.is_empty() || self.queue.iter().any(|j| j.command.op == "status") {
                self.busy_status(false)
            } else {
                None
            };
        if let Some(value) = &snapshot {
            self.finish_probes(Ok(value.clone()));
        }
        // Media has a longer deadline, so later jobs may expire first.
        for index in (0..self.queue.len()).rev() {
            if Instant::now() >= self.queue[index].command.deadline {
                self.queue.remove(index).unwrap().finish(Err(down()));
            } else if self.queue[index].command.op == "status"
                && let Some(value) = &snapshot
            {
                let job = self.queue.remove(index).unwrap();
                let result = if job.authorized(self, data, token, pending) {
                    Ok((value.clone(), None))
                } else {
                    Err(denied())
                };
                job.finish(result);
            }
        }
        if let Some((job, deadline)) = self.running.take() {
            let result = match self.answers.try_recv() {
                Ok(result) => result,
                Err(reason) if Instant::now() < deadline => {
                    let deadline = reply_deadline(reason, deadline);
                    self.running = Some((job, deadline));
                    return;
                }
                Err(_) => {
                    let _ = self.child.kill();
                    job.finish(Err(down()));
                    return;
                }
            };
            let result = if job.authorized(self, data, token, pending) {
                result
            } else {
                Err(denied())
            };
            job.finish(result);
            self.latest.lock().unwrap().take();
        }
        // An older worker can finish without ever emitting side frames.
        if !self.waiters.is_empty() {
            if let Err(e) = self.start("status", &Value::Null, true) {
                self.finish_probes(Err(e));
            } else {
                self.probe = Some(Instant::now() + Duration::from_secs(2));
                return;
            }
        }
        while let Some(job) = self.queue.pop_front() {
            if !job.authorized(self, data, token, pending) {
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

// EOF can precede the worker exit status. Give reconciliation a few
// ticks to collect it without waiting for the entire media timeout.
fn reply_deadline(reason: TryRecvError, deadline: Instant) -> Instant {
    match reason {
        TryRecvError::Empty => deadline,
        TryRecvError::Disconnected => deadline.min(Instant::now() + Duration::from_millis(250)),
    }
}

// A successful media frame may append exactly mediaLength raw bytes to
// its JSON line. Keep one buffered reader across both parts and subsequent
// commands. On any framing error close the pipe instead of reusing it.
fn read_reply(
    reader: &mut impl BufRead,
    media: bool,
    latest: &std::sync::Mutex<Option<Value>>,
) -> io::Result<Result<WorkerReply>> {
    let mut v = loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut frame: Value = serde_json::from_str(&line)?;
        let Some(snapshot) = frame.get("sessionStatus") else {
            break frame;
        };
        if !snapshot["state"].is_string() || frame.as_object().unwrap().len() != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        *latest.lock().unwrap() = Some(frame["sessionStatus"].take());
    };
    let file = if let Some(length) = v.get("mediaLength") {
        let length = length
            .as_u64()
            .filter(|_| media && v.get("result").is_some() && v.get("error").is_none())
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut file = tempfile::tempfile()?;
        if io::copy(&mut reader.take(length), &mut file)? != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        file.rewind()?;
        Some((file, length))
    } else {
        None
    };
    if let Some(e) = v["error"].as_str() {
        let code = match text(&v, "code") {
            "NOT_FOUND" => "NOT_FOUND",
            "AUTH_EXPIRED" => "AUTH_EXPIRED",
            "INVALID_PARAMS" => "INVALID_PARAMS",
            _ => "API_ERROR",
        };
        return Ok(Err(Error(code, e.into())));
    }
    Ok(v.get_mut("result")
        .map(|v| (v.take(), file))
        .ok_or_else(down))
}

#[test]
fn binary_worker_replies() {
    let latest = std::sync::Mutex::new(None);
    let header = b"{\"result\":{},\"mediaLength\":4}\n";
    let next = b"{\"result\":true}\n";
    let bytes = b"\0\n\xff}";
    let data = [header.as_slice(), bytes, next].concat();
    for capacity in [1, 3, 1024] {
        let mut reader = BufReader::with_capacity(capacity, data.as_slice());
        let (_, file) = read_reply(&mut reader, true, &latest).unwrap().unwrap();
        let (mut file, len) = file.unwrap();
        assert_eq!(len, 4);
        let mut body = Vec::new();
        file.read_to_end(&mut body).unwrap();
        assert_eq!(body, bytes);
        let (result, file) = read_reply(&mut reader, false, &latest).unwrap().unwrap();
        assert!(file.is_none());
        assert_eq!(result, true);
    }
    assert!(read_reply(&mut data.as_slice(), false, &latest).is_err());
    for end in 0..header.len() + bytes.len() {
        assert!(read_reply(&mut &data[..end], true, &latest).is_err());
    }
}

struct Operation {
    profile: String,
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
    fn authorized(
        &self,
        worker: &Worker,
        data: &Value,
        token: &str,
        pending: &HashMap<String, Pending>,
    ) -> bool {
        let id = self.command.profile.as_str();
        if pending.contains_key(id) || !worker.matches(&data["credentials"][SERVICE][id]) {
            return false;
        }
        let Ok(Some(entry)) = crate::profiles::named(data, SERVICE, id) else {
            return false;
        };
        request_key(&self.req, data, token).is_some_and(|k| {
            allowed(k, SERVICE, id) && (self.command.ro || !effective_read_only(k, entry))
        })
    }
    fn finish(self, result: Result<WorkerReply>) {
        std::thread::spawn(move || {
            let _permit = self.permit;
            if self.command.op == "media"
                && let Ok((v, file)) = result
            {
                let response = media_response(v, file.is_some());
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
                if let Some((file, length)) = file {
                    self.req.respond_file(response, file, length, _permit);
                } else {
                    let _ = self.req.respond(response);
                }
                return;
            }
            if let Some(audit) = self.command.audit {
                audit.finish(&result);
            }
            let response = match result {
                Ok((v, _)) if self.command.op == "status" => (200, status(&v, self.command.ro)),
                Ok((v, _)) => (200, v),
                Err(e) => error_response(e),
            };
            respond(self.req, response);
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
    let mut result = json!({"state":state,"readOnly":ro});
    for field in ["account", "detail"] {
        if let Some(value) = v[field].as_str().filter(|s| !s.is_empty()) {
            result[field] = value.into();
        }
    }
    result
}
fn media_response(body: Value, binary: bool) -> Reply {
    let response = if binary {
        empty_response(200)
    } else if let Some(bytes) = body["bytes"].as_str().and_then(|encoded| {
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
    }) {
        // Older workers send base64 in their JSON reply.
        Response::from_data(bytes)
    } else {
        return json_response(
            502,
            json!({"error":"Invalid media","code":"API_ERROR"}).to_string(),
        );
    };
    let name = crate::whatsapp::filename(&body);
    let mime = body["media"]["mimetype"]
        .as_str()
        .unwrap_or("application/octet-stream");
    let mut r = response.with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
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
use pairing::{Outcome, PairRequest, Pending};
// Retain the writer until the old worker has flushed or logged out. This
// prevents concurrent edits from reusing a store that is being deleted.
struct Closing {
    _writer: fs::File,
    storage: Option<String>,
    task: std::thread::JoinHandle<()>,
    reply: Option<(Request, (u16, Value))>,
}

enum Submission {
    Command(String, Operation),
    CancelPairing(String),
}

pub struct Sessions {
    listing_failed: bool,
    closing: Option<Closing>,
    json: bool,
    permits: Arc<()>,
    next: Option<Submission>,
    pub token: String,
    active: HashMap<String, Worker>,
    failed: HashMap<String, FailedStore>,
    pending: HashMap<String, Pending>,
    outcomes: HashMap<String, Outcome>,
}
impl Sessions {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            listing_failed: false,
            token: crate::keys::random::<32>(),
            permits: Arc::new(()),
            next: None,
            closing: None,
            active: HashMap::new(),
            failed: HashMap::new(),
            pending: HashMap::new(),
            outcomes: HashMap::new(),
        }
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
        crate::profiles::commit_edit(store, SERVICE, id, to)?;
        if to == Some(id) {
            return Ok(());
        }
        self.failed.remove(id);
        self.outcomes.remove(id);
        let pairing = self.pending.remove(id);
        let worker = self.detach(id, to, &store.data);
        // Never log out or unlink a store still referenced by another
        // profile, including old imports with duplicated credentials.
        let remove = old.filter(|old| {
            to.is_none()
                && old.len() == 64
                && old.bytes().all(|b| b.is_ascii_hexdigit())
                && store.data["credentials"][SERVICE]
                    .as_object()
                    .is_some_and(|entries| !entries.values().any(|v| v["sessionId"] == *old))
        });
        if worker.is_none() && pairing.is_none() && remove.is_none() {
            return Ok(());
        }
        let storage = worker.as_ref().map(|w| w.storage.clone()).or_else(|| {
            pairing
                .as_ref()
                .and_then(Pending::closing_storage)
                .map(str::to_owned)
        });
        let home = store.home.clone();
        let id = id.to_owned();
        let json = self.json;
        let writer = store.take_writer()?;
        self.closing = Some(Closing {
            _writer: writer,
            storage,
            reply: None,
            task: std::thread::spawn(move || {
                if let Some(pairing) = pairing {
                    pairing.discard(&home);
                }
                if let Some(worker) = worker {
                    let logout = remove.as_ref() == Some(&worker.storage);
                    if logout {
                        worker.logout();
                    }
                    Worker::stop([worker], true);
                    audit::session(
                        json,
                        SERVICE,
                        &id,
                        if logout {
                            "stopped logout=true"
                        } else {
                            "stopped"
                        },
                    );
                }
                if let Some(storage) = remove {
                    discard_directory(home.join("sessions").join(SERVICE).join(storage));
                }
            }),
        });
        Ok(())
    }

    pub fn awaiting_edit_reply(&self) -> bool {
        self.closing.as_ref().is_some_and(|c| c.reply.is_none())
    }

    pub fn reply_to_edit(&mut self, req: Request, result: (u16, Value)) {
        if let Some(closing) = self.closing.as_mut().filter(|c| c.reply.is_none()) {
            closing.reply = Some((req, result));
        } else {
            respond(req, result);
        }
    }

    fn finish_edit(&mut self) {
        if let Some(closing) = self.closing.take() {
            let finished = closing.task.join();
            drop(closing._writer);
            if let Some((req, result)) = closing.reply {
                respond(
                    req,
                    if finished.is_ok() {
                        result
                    } else {
                        error_response(down())
                    },
                );
            }
        }
    }
    pub fn shutdown(&mut self, home: &Path) {
        self.finish_edit();
        self.stop_all(home, false);
    }
    pub fn interval(&self) -> Duration {
        if self.closing.is_some()
            || self
                .active
                .values()
                .any(|w| w.running.is_some() || w.probe.is_some() || !w.queue.is_empty())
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
            for w in self.active.values_mut() {
                w.poll(data, &self.token, &self.pending)
            }
        }
    }
    pub fn deferred(&self) -> bool {
        self.next.is_some()
    }
    pub fn submit(&mut self, req: Request) {
        match self.next.take().unwrap() {
            Submission::Command(id, command) => {
                self.active.get_mut(&id).unwrap().queue.push_back(Job {
                    req,
                    command,
                    permit: self.permits.clone(),
                })
            }
            Submission::CancelPairing(id) => {
                self.pending.get_mut(&id).unwrap().cancellations.push(req)
            }
        }
    }
    // Imported profiles can point at the same linked device. Keep one
    // socket and queue, but never borrow access from the worker's owner.
    fn owner(&self, id: &str, data: &Value) -> Option<String> {
        if self.pending.contains_key(id) {
            return None;
        }
        let c = &data["credentials"][SERVICE][id];
        self.active
            .iter()
            .find_map(|(name, w)| w.matches(c).then(|| name.clone()))
    }

    // Leave a shared connection running for another profile when the
    // current owner is removed or starts pairing a replacement.
    fn detach(&mut self, id: &str, renamed: Option<&str>, data: &Value) -> Option<Worker> {
        let worker = self.active.remove(id)?;
        let next = items(&data["config"]["profiles"], SERVICE)
            .iter()
            .filter_map(vault::name)
            .find(|&name| {
                name != id
                    && Some(name) != renamed
                    && !self.pending.contains_key(name)
                    && !self.active.contains_key(name)
                    && worker.matches(&data["credentials"][SERVICE][name])
            });
        if let Some(name) = next {
            self.active.insert(name.into(), worker);
            return None;
        }
        Some(worker)
    }

    fn inactive(&self, id: &str, data: &Value) -> (&'static str, &'static str) {
        let credentials = &data["credentials"][SERVICE][id];
        if self.pending.contains_key(id) {
            ("closed", "no session for this profile")
        } else if let Some(failure) = self.failed.get(id) {
            failure.reason.status()
        } else if self
            .active
            .values()
            .any(|w| credentials["sessionId"] == w.storage)
        {
            StartFailure::Mismatch.status()
        } else if credentials["storeKey"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
            || credentials["sessionKey"].is_string()
        {
            ("needs_pairing", "the store is missing")
        } else {
            ("needs_pairing", "the store does not match its key")
        }
    }
    pub fn health(&mut self, id: &str, data: &Value) -> Result<Receiver<Result<Value>>> {
        if let Some(owner) = self.owner(id, data)
            && let Some(worker) = self.active.get_mut(&owner)
        {
            return worker.probe();
        }
        let (state, detail) = self.inactive(id, data);
        Err(config(format!("session {state}: {detail}")))
    }
    pub fn reconcile(&mut self, home: &Path, data: Option<&Value>) {
        if self
            .closing
            .as_ref()
            .is_some_and(|c| data.is_none() || c.task.is_finished())
        {
            self.finish_edit();
        }
        let Some(d) = data else {
            self.listing_failed = false;
            self.failed.clear();
            self.stop_all(home, true);
            return;
        };
        // An unreadable inventory is not a request to stop or replace a
        // device. Retry on the next poll and log only once per failure.
        if (d["config"]["profiles"].get(SERVICE).is_some() || !self.active.is_empty())
            && let Err(error) = vault::check_profile_refs(d)
        {
            if !self.listing_failed {
                audit::reconcile_failed(self.json, error.message());
                self.listing_failed = true;
            }
            return;
        }
        self.listing_failed = false;
        let profiles = items(&d["config"]["profiles"], SERVICE);
        let matches = |id: &str, storage: &str, key: &[u8; 32]| {
            let c = &d["credentials"][SERVICE][id];
            text(c, "sessionId") == storage
                && &fingerprint(c) == key
                && profiles.iter().any(|e| vault::name(e) == Some(id))
        };
        self.failed.retain(|id, f| {
            matches(id, &f.storage, &f.key)
                && match f.reason {
                    StartFailure::Mismatch => true,
                    StartFailure::Missing => home
                        .join("sessions")
                        .join(SERVICE)
                        .join(&f.storage)
                        .join("device.db")
                        .try_exists()
                        .is_ok_and(|exists| !exists),
                    StartFailure::Unavailable => f.retry > Instant::now(),
                }
        });
        let mut stale = Vec::new();
        self.active.retain(|id, w| {
            if !matches(id, &w.storage, &w.key) {
                stale.push(id.clone());
            } else if let Ok(Some(exit)) = w.child.try_wait() {
                // The worker can exit after acknowledging a send but before
                // the pipe reader delivers its frame. Allow that reader to
                // finish without blocking other devices or replaying a send.
                let mut last_reply = None;
                if let Some((job, deadline)) = &mut w.running
                    && job.command.op != "status"
                {
                    if w.input.take().is_some() {
                        *deadline = (*deadline).min(Instant::now() + Duration::from_millis(250));
                    }
                    match w.answers.try_recv() {
                        Ok(reply) => last_reply = Some(reply),
                        Err(TryRecvError::Empty) if Instant::now() < *deadline => return true,
                        Err(_) => {}
                    }
                }
                // A wrong key is permanent for this vault entry. Avoid
                // repeatedly spawning workers against the same broken store.
                let failure = FailedStore {
                    storage: w.storage.clone(),
                    key: w.key,
                    reason: match exit.code() {
                        Some(78) => StartFailure::Mismatch,
                        Some(79) => StartFailure::Missing,
                        _ => StartFailure::Unavailable,
                    },
                    retry: Instant::now() + Duration::from_secs(30),
                };
                // Requests arriving while SQLCipher opens must see the
                // same result as a later request, subject to current grants.
                audit::session(self.json, SERVICE, id, failure.reason.outcome());
                let (state, detail) = failure.reason.status();
                w.finish_probes(Err(config(format!("session {state}: {detail}"))));
                // Only the running job owns a frame. Discard its reply if
                // access changed, including when another profile shares it.
                for (job, reply) in w
                    .running
                    .take()
                    .map(|(job, _)| (job, last_reply))
                    .into_iter()
                    .chain(std::mem::take(&mut w.queue).into_iter().map(|job| (job, None)))
                {
                    let result = if !job.authorized(w, d, &self.token, &self.pending) {
                        Err(denied())
                    } else if let Some(reply) = reply {
                        reply
                    } else if job.command.op == "status" {
                        Ok((json!({"state":state,"detail":detail}), None))
                    } else {
                        Err(inactive_error(&job.command.profile, state, detail))
                    };
                    job.finish(result);
                }
                self.failed.insert(id.clone(), failure);
                return false;
            }
            true
        });
        Worker::stop(
            stale.into_iter().filter_map(|id| {
                audit::session(self.json, SERVICE, &id, "stopped");
                self.active.remove(&id)
            }),
            true,
        );
        for entry in profiles {
            let Some(id) = vault::name(entry) else {
                continue;
            };
            let c = &d["credentials"][SERVICE][id];
            // Renames retain the encrypted databases. Only one worker may
            // open them, including while its predecessor is flushing.
            if self.closing.as_ref().and_then(|c| c.storage.as_deref())
                == Some(text(c, "sessionId"))
            {
                continue;
            }
            if c["sessionKey"].is_string()
                && !self.active.contains_key(id)
                && !self.failed.contains_key(id)
                && !self.pending.contains_key(id)
                && !self.active.values().any(|w| c["sessionId"] == w.storage)
                && !self
                    .pending
                    .values()
                    .filter_map(Pending::closing_storage)
                    .any(|s| c["sessionId"] == s)
            {
                match Worker::spawn(
                    home,
                    c,
                    Startup::Resume {
                        id,
                        json: self.json,
                    },
                ) {
                    Ok(w) => {
                        self.active.insert(id.into(), w);
                    }
                    Err(reason) => {
                        audit::session(self.json, SERVICE, id, reason.outcome());
                        // A missing executable can be restored while the daemon
                        // runs. Bound launch attempts even under heavy polling.
                        self.failed.insert(
                            id.into(),
                            FailedStore {
                                storage: text(c, "sessionId").into(),
                                key: fingerprint(c),
                                reason,
                                retry: Instant::now() + Duration::from_secs(2),
                            },
                        );
                    }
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
        let ProfilePath {
            service,
            name,
            action,
        } = profile_path(path)?;
        let method = req.method().as_str().to_owned();
        let pairing = action == Some("pair");
        match (method.as_str(), action) {
            ("GET", None | Some("pair")) | ("DELETE", Some("pair")) | ("POST", Some(_)) => (),
            _ => return Err(Error("NOT_FOUND", "Not found".into())),
        }
        if service != SERVICE {
            return Err(Error("NOT_FOUND", format!("{service} has no session")));
        }
        if pairing && !manages(key) {
            return Err(cannot_manage());
        }
        let id = name.into_owned();
        let entry = crate::profiles::named(data, SERVICE, &id)?;
        if entry.is_some() && !allowed(key, SERVICE, &id) {
            return Err(Error(
                "PERMISSION_DENIED",
                format!("This token is not allowed to use {SERVICE}/{id}"),
            ));
        }
        if pairing {
            let request = PairRequest::parse(req)?;
            let action = match request {
                PairRequest::Start { .. } => Some("pair"),
                PairRequest::Cancel => Some("pair.cancel"),
                PairRequest::Poll => None,
            };
            let result = self.pairing(home, request, &id, data, key);
            if let Some(action) = action {
                Audit::new(json, key, action, SERVICE, &id).finish(&result);
            }
            return result;
        }
        let entry = entry.ok_or_else(|| crate::profiles::missing(SERVICE, &id))?;
        let ro = effective_read_only(key, entry);
        let op = action.unwrap_or("status");
        if ro && op == "send" {
            Audit::new(json, key, "session.send", SERVICE, &id).log("read_only", None);
            return Err(Error(
                "PERMISSION_DENIED",
                format!("Cannot send: profile \"{id}\" is read-only"),
            ));
        }
        let mut b = if action.is_some() {
            parse_object(req.body(), true)?
        } else {
            json!({})
        };
        let known = matches!(op, "contacts" | "conversations" | "send" | "media" | "read");
        // Only POST operations are audited. Keep arbitrary URL fragments
        // out of the action field, including encoded text and long values.
        let audit = action.map(|operation| {
            let label = if operation.len() <= 64 && crate::plugins::identifier(operation) {
                operation
            } else {
                "invalid"
            };
            Audit::new(json, key, &format!("session.{label}"), SERVICE, &id)
        });
        let Some(owner) = self.owner(&id, data) else {
            let (state, detail) = self.inactive(id.as_str(), data);
            if action.is_none() {
                return Ok((200, json!({"state":state,"detail":detail,"readOnly":ro})));
            }
            let err = inactive_error(&id, state, detail);
            if let Some(event) = audit {
                event.log(err.0, None)
            }
            return Err(err);
        };
        let worker = &self.active[&owner];
        let validation = if action.is_some() && !known {
            Err(Error(
                "NOT_FOUND",
                format!("Unknown WhatsApp operation: {op}"),
            ))
        } else {
            validate_operation(op, &mut b, ro)
        };
        if let Err(e) = validation {
            if let Some(event) = audit {
                event.log(e.0, None)
            }
            return Err(e);
        }
        if action.is_none()
            && let Some(snapshot) = worker.busy_status(ro)
        {
            return Ok((200, snapshot));
        }
        if worker.queue.len() >= 16 || Arc::strong_count(&self.permits) > 32 {
            if let Some(event) = audit {
                event.log("rate_limited", None);
            }
            return Err(Error("RATE_LIMITED", "Session busy".into()));
        }
        self.next = Some(Submission::Command(
            owner,
            Operation {
                profile: id,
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
            .filter(|s| !s.trim_matches(js_space).is_empty())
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
