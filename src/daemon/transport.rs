//! Socket I/O runs on one async reactor. Only complete requests enter the
//! daemon loop, which owns authorization, vault state and all mutations.
use super::Reply;
use http_body_util::{BodyExt, Full};
use hyper::{
    Method,
    body::{Body, Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    io,
    net::{SocketAddr, TcpListener, ToSocketAddrs},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use tiny_http::Header;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use zeroize::Zeroizing;

// Match Bun.serve idleTimeout for long-running session requests.
const IDLE: Duration = Duration::from_secs(255);

type Wire = hyper::Response<Full<Bytes>>;

// Bun.serve accepts up to 128 MiB. Charge growing buffers to the whole
// listener, including requests queued for the vault owner. The first 64 KiB
// per connection stays available for ordinary traffic under upload pressure.
const SMALL: usize = 64 * 1024;
#[derive(Default)]
struct Upload {
    bytes: Zeroizing<Vec<u8>>,
    permit: Option<OwnedSemaphorePermit>,
}
impl Upload {
    fn append(&mut self, data: &[u8], budget: &Arc<Semaphore>) -> Result<(), u16> {
        let size = self.bytes.len() + data.len();
        if size > super::MAX_REQUEST_BYTES {
            return Err(413);
        }
        let held = self
            .permit
            .as_ref()
            .map_or(0, OwnedSemaphorePermit::num_permits);
        if size > SMALL + held {
            let capacity = size.next_power_of_two();
            let extra = capacity - SMALL - held;
            let charge = budget
                .clone()
                .try_acquire_many_owned(extra as u32)
                .map_err(|_| 503u16)?;
            if let Some(permit) = &mut self.permit {
                permit.merge(charge);
            } else {
                self.permit = Some(charge);
            }
        }
        if size > self.bytes.capacity() {
            // Reserve in powers of two so Vec's growth never outruns the permit.
            let additional = size.next_power_of_two() - self.bytes.len();
            self.bytes.reserve_exact(additional);
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }
}

pub(super) struct Request {
    url: String,
    method: Method,
    headers: Vec<Header>,
    peer: SocketAddr,
    body: Upload,
    mcp_too_large: bool,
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
    pub fn mcp_too_large(&self) -> bool {
        self.mcp_too_large
    }
    pub fn cancelled(&self) -> bool {
        self.reply.is_closed()
    }
    pub fn body(&self) -> &[u8] {
        &self.body.bytes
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
    budget: Arc<Semaphore>,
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
    if body.size_hint().lower() > super::MAX_REQUEST_BYTES as u64 {
        return Ok(error(413));
    }
    let public_mcp = meta.uri.path() == "/mcp";
    // Keep method and origin checks in the router. For MCP a declared
    // oversize or a chunk crossing the limit needs no more body reads.
    let mut mcp_too_large = public_mcp && body.size_hint().lower() > super::web::MCP_LIMIT as u64;
    let mut upload = Upload::default();
    while !mcp_too_large {
        let frame = match tokio::time::timeout(IDLE, body.frame()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(None) => break,
            Ok(Some(Err(_))) => return Ok(error(400)),
            Err(_) => return Ok(error(408)),
        };
        if let Ok(data) = frame.into_data() {
            if public_mcp && data.len() > super::web::MCP_LIMIT - upload.bytes.len() {
                mcp_too_large = true;
                break;
            }
            if let Err(status) = upload.append(&data, &budget) {
                return Ok(error(status));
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
            body: upload,
            mcp_too_large,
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
                    let budget = Arc::new(Semaphore::new(2 * super::MAX_REQUEST_BYTES));
                    loop {
                        let Ok((stream, peer)) = listener.accept().await else {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            continue;
                        };
                        let Ok(slot) = connections.clone().try_acquire_owned() else {
                            continue;
                        };
                        let queue = queue.clone();
                        let budget = budget.clone();
                        tokio::spawn(async move {
                            let _slot = slot;
                            let service = service_fn(move |req| {
                                handle(req, peer, queue.clone(), budget.clone())
                            });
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

#[test]
fn upload_budget_tracks_fragments_and_releases_on_drop() {
    let budget = Arc::new(Semaphore::new(3 * SMALL));
    let chunk = vec![1; SMALL];
    let mut first = Upload::default();
    first.append(&chunk[..40000], &budget).unwrap();
    first.append(&chunk[40000..], &budget).unwrap();
    assert_eq!(budget.available_permits(), 3 * SMALL);
    first.append(&[2], &budget).unwrap();
    assert_eq!(budget.available_permits(), 2 * SMALL);
    first.append(&chunk, &budget).unwrap();
    assert_eq!(budget.available_permits(), 0);
    let mut second = Upload::default();
    second.append(&chunk, &budget).unwrap();
    assert_eq!(second.append(&[3], &budget), Err(503));
    assert_eq!(second.bytes.len(), SMALL);
    drop(first);
    second.append(&[3], &budget).unwrap();
    assert_eq!(second.bytes[SMALL], 3);
    drop(second);
    assert_eq!(budget.available_permits(), 3 * SMALL);
}
