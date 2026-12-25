//! Socket I/O runs on one async reactor. Only complete requests enter the
//! daemon loop, which owns authorization, vault state and all mutations.
use http_body_util::{BodyExt, Full};
use hyper::{
    Method,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io::{self, Cursor},
    net::{SocketAddr, TcpListener, ToSocketAddrs},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use tiny_http::{Header, Response};
use tokio::sync::{Semaphore, oneshot};

// Match Bun.serve idleTimeout for long-running session requests.
const IDLE: Duration = Duration::from_secs(255);

type Reply = Response<Cursor<Vec<u8>>>;
type Wire = hyper::Response<Full<Bytes>>;

pub(super) struct Request {
    url: String,
    method: Method,
    headers: Vec<Header>,
    peer: SocketAddr,
    body: Cursor<Vec<u8>>,
    reply: oneshot::Sender<Reply>,
}
impl Request {
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn method(&self) -> &Method {
        &self.method
    }
    pub fn headers(&self) -> &[Header] {
        &self.headers
    }
    pub fn as_reader(&mut self) -> &mut Cursor<Vec<u8>> {
        &mut self.body
    }
    pub fn respond(self, reply: Reply) -> Result<(), Reply> {
        self.reply.send(reply)
    }
    pub fn peer(&self) -> SocketAddr {
        self.peer
    }
}

fn error(status: u16) -> Wire {
    hyper::Response::builder()
        .status(status)
        .body(Full::default())
        .unwrap()
}

async fn handle(
    req: hyper::Request<Incoming>,
    peer: SocketAddr,
    queue: mpsc::SyncSender<Request>,
) -> Result<Wire, Infallible> {
    let (meta, mut body) = req.into_parts();
    let mut headers = Vec::new();
    for (name, value) in &meta.headers {
        let Ok(h) = Header::from_bytes(name.as_str(), value.as_bytes()) else {
            return Ok(error(400));
        };
        headers.push(h);
    }
    let url = meta
        .uri
        .path_and_query()
        .map_or("/", |v| v.as_str())
        .to_owned();
    // Preserve each route's own oversized-body error and authorization
    // order by retaining at most one byte past its largest accepted input.
    let cap = if url.starts_with("/v1/services/") {
        super::definitions::MAX_BODY
    } else if url.starts_with("/v1/") {
        1_048_576
    } else {
        65536
    };
    let mut bytes = Vec::new();
    loop {
        let frame = match tokio::time::timeout(IDLE, body.frame()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(None) => break,
            Ok(Some(Err(_))) => return Ok(error(400)),
            Err(_) => return Ok(error(408)),
        };
        if let Ok(data) = frame.into_data() {
            bytes.extend_from_slice(&data[..data.len().min(cap + 1 - bytes.len())]);
            if bytes.len() > cap {
                break;
            }
        }
    }
    drop(body);
    let (reply, result) = oneshot::channel();
    if queue
        .try_send(Request {
            url,
            method: meta.method,
            headers,
            peer,
            body: Cursor::new(bytes),
            reply,
        })
        .is_err()
    {
        return Ok(error(503));
    }
    let response = match tokio::time::timeout(IDLE, result).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => return Ok(error(500)),
        Err(_) => return Ok(error(504)),
    };
    let mut builder = hyper::Response::builder().status(response.status_code().0);
    for h in response.headers() {
        builder = builder.header(h.field.as_str().as_str(), h.value.as_str());
    }
    Ok(builder
        .body(Full::new(Bytes::from(response.into_reader().into_inner())))
        .unwrap_or_else(|_| error(500)))
}

pub(super) struct Server {
    pub port: u16,
    incoming: mpsc::Receiver<Request>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    pub fn http(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _guard = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let (queue, incoming) = mpsc::sync_channel(128);
        let (stop, shutdown) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("hub-http".into())
            .spawn(move || {
                runtime.spawn(async move {
                    let connections = Arc::new(Semaphore::new(512));
                    loop {
                        let Ok((stream, peer)) = listener.accept().await else {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        };
                        let Ok(slot) = connections.clone().try_acquire_owned() else {
                            continue;
                        };
                        let queue = queue.clone();
                        tokio::spawn(async move {
                            let _slot = slot;
                            let service = service_fn(move |req| handle(req, peer, queue.clone()));
                            let _ = http1::Builder::new()
                                .timer(TokioTimer::new())
                                .header_read_timeout(IDLE)
                                .serve_connection(TokioIo::new(stream), service)
                                .await;
                        });
                    }
                });
                let _ = runtime.block_on(shutdown);
            })?;
        Ok(Self {
            port,
            incoming,
            stop: Some(stop),
            worker: Some(worker),
        })
    }
    pub fn recv_timeout(&self, timeout: Duration) -> io::Result<Option<Request>> {
        match self.incoming.recv_timeout(timeout) {
            Ok(req) => Ok(Some(req)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("HTTP listener stopped"))
            }
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
