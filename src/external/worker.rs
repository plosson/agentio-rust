//! Noninteractive daemon hooks share imported modules for the unlocked vault.
//! Serialize writes, but let independent validations and exchanges finish in
//! any order. Setup and CLI prompts keep their dedicated duplex connection.
use super::{Host, Result, Value, config};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
};

type Pending = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<Value>>>>>;

#[derive(Clone, Default)]
pub(crate) struct Runtime {
    worker: Arc<Mutex<Option<Worker>>>,
    paths: Arc<Vec<PathBuf>>,
}

struct Worker {
    host: Host,
    next: u64,
    pending: Pending,
}

fn stopped() -> crate::cli::Error {
    config("External plugin stopped without returning a result")
}

impl Worker {
    fn attach(host: Host) -> Result<Self> {
        let mut reader = BufReader::new(host.channel.get_ref().try_clone()?);
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let replies = pending.clone();
        std::thread::Builder::new()
            .name("plugin-replies".into())
            .spawn(move || {
                loop {
                    let mut line = zeroize::Zeroizing::new(String::new());
                    if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
                        break;
                    }
                    let Ok(reply) = serde_json::from_str::<Value>(&line) else {
                        break;
                    };
                    let Some(id) = reply["requestId"].as_u64() else {
                        break;
                    };
                    let sender = replies
                        .lock()
                        .unwrap()
                        .as_mut()
                        .and_then(|map| map.remove(&id));
                    let Some(sender) = sender else { break };
                    let _ = sender.send(reply);
                }
                // Wake every waiter, including requests whose hooks did not
                // finish. Never replay a possibly rotating token exchange.
                replies.lock().unwrap().take();
            })?;
        Ok(Self {
            host,
            next: 0,
            pending,
        })
    }
}

impl Runtime {
    // Transfer the host that performed CLI discovery to the daemon.
    // The last synchronous response was read before the reader takes over.
    pub(crate) fn registered() -> Result<Self> {
        let (paths, host) = super::RUNTIME
            .with_borrow_mut(|runtime| (std::mem::take(&mut runtime.paths), runtime.host.take()));
        let worker = host.map(Worker::attach).transpose()?;
        Ok(Self {
            worker: Arc::new(Mutex::new(worker)),
            paths: Arc::new(paths),
        })
    }

    pub(crate) fn fresh(&self) -> Self {
        Self {
            paths: self.paths.clone(),
            worker: Default::default(),
        }
    }

    fn restart(&self, redirect_logs: bool) -> Result<Worker> {
        let mut host = Host::start()?;
        host.load(&self.paths, redirect_logs)?;
        Worker::attach(host)
    }

    pub(super) fn request(&self, mut input: Value) -> Result<Value> {
        let (send, receive) = mpsc::channel();
        {
            let mut slot = self.worker.lock().map_err(|_| stopped())?;
            if slot
                .as_ref()
                .is_none_or(|worker| worker.pending.lock().unwrap().is_none())
            {
                *slot = Some(self.restart(input["redirectLogs"] == true)?);
            }
            let worker = slot.as_mut().unwrap();
            worker.next += 1;
            let id = worker.next;
            input["requestId"] = id.into();
            worker
                .pending
                .lock()
                .unwrap()
                .as_mut()
                .ok_or_else(stopped)?
                .insert(id, send);
            if let Err(err) = worker.host.send(&input) {
                slot.take();
                return Err(err);
            }
        }
        receive.recv().map_err(|_| stopped())
    }
}
