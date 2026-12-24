//! A paired device lives in an isolated worker with its own encrypted databases.
//! A replacement is provisional until the phone connects and the vault commits.
use super::*;
use crate::{
    crypto::random_key,
    google::{items, text},
    store::Store,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::DirBuilderExt,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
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
    input: ChildStdin,
    answers: Receiver<String>,
    storage: String,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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
        let (tx, answers) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(|r| r.ok()) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut w = Self {
            input: child.stdin.take().unwrap(),
            child,
            answers,
            storage: storage.into(),
        };
        writeln!(
            w.input,
            "{}",
            json!({"key":secret,"phone":phone,"offline":cfg!(test)})
        )
        .map_err(|_| down())?;
        Ok(w)
    }
    fn call(&mut self, op: &str, params: &Value, ro: bool) -> Result<Value> {
        writeln!(
            self.input,
            "{}",
            json!({"op":op,"params":params,"readOnly":ro})
        )
        .map_err(|_| down())?;
        let line = self
            .answers
            .recv_timeout(Duration::from_secs(if op == "media" { 255 } else { 55 }))
            .map_err(|_| {
                let _ = self.child.kill();
                down()
            })?;
        let mut v: Value = serde_json::from_str(&line).map_err(|_| down())?;
        if let Some(e) = v["error"].as_str() {
            return Err(Error("API_ERROR", e.into()));
        }
        Ok(v["result"].take())
    }
}
struct Pending {
    owner: String,
    created: Instant,
    worker: Worker,
    creds: Value,
    read_only: Option<bool>,
}
pub struct Sessions {
    pub token: String,
    active: HashMap<String, Worker>,
    pending: HashMap<String, Pending>,
}
impl Sessions {
    pub fn new() -> Self {
        Self {
            token: random_key(),
            active: HashMap::new(),
            pending: HashMap::new(),
        }
    }
    pub fn local(&self, req: &Request) -> bool {
        req.headers().iter().any(|h| {
            h.field.equiv("Authorization")
                && h.value
                    .as_str()
                    .strip_prefix("Bearer ")
                    .is_some_and(|s| bool::from(s.as_bytes().ct_eq(self.token.as_bytes())))
        })
    }
    pub fn health(&mut self, id: &str) -> Result<String> {
        let worker = self
            .active
            .get_mut(id)
            .ok_or_else(|| config("session needs_pairing"))?;
        let v = worker.call("status", &Value::Null, true)?;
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
            let v = p.worker.call("status", &Value::Null, true)?;
            if v["state"] != "connected" {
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
            let mut v = if let Some(w) = self.active.get_mut(&id) {
                w.call(op, &b, ro)?
            } else {
                json!({"state":"needs_pairing"})
            };
            let state = match text(&v, "state") {
                "connected" => "open",
                "reconnecting" => "connecting",
                "pairing" | "logged_out" => "needs_pairing",
                other => other,
            };
            v = json!({"state":state,"account":v["account"],"readOnly":ro});
            return Ok((200, v));
        }
        if method != "POST"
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
        Ok((200, worker.call(op, &b, ro)?))
    }
}
