//! Fetch allows Latin-1 bytes in Authorization. ureq requires ASCII for
//! that specific field. Use the existing Hyper transport for a single hop
//! when needed, leaving redirects and response limits with the caller.
use http_body_util::{BodyExt, Full};
use hyper::{
    Response,
    body::{Bytes, Incoming},
};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use std::io::{self, Read};
use tokio::{
    runtime::Runtime,
    time::{Duration, Instant, timeout_at},
};

pub(crate) fn send(
    request: hyper::http::request::Builder,
    body: Option<&str>,
    budget: Option<Duration>,
) -> Result<Response<ureq::Body>, ureq::Error> {
    let deadline = Instant::now() + budget.unwrap_or(Duration::from_secs(60));
    let request = request
        .header("Accept-Encoding", super::encoding::ACCEPT)
        .body(Full::new(Bytes::copy_from_slice(
            body.unwrap_or_default().as_bytes(),
        )))?;
    if let Some(authority) = request.uri().authority() {
        if authority.as_str().contains('@') {
            return Err(io::Error::from(io::ErrorKind::InvalidInput).into());
        }
    }
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .map_err(io::Error::other)?
        .https_or_http()
        .enable_http1()
        .build();
    let client = Client::builder(TokioExecutor::new())
        .retry_canceled_requests(false)
        .build(connector);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let reply = runtime
        .block_on(async { timeout_at(deadline, client.request(request)).await })
        .map_err(|_| ureq::Error::Timeout(ureq::Timeout::Global))?
        .map_err(io::Error::other)?;
    let (parts, body) = reply.into_parts();
    let stream = Stream {
        runtime,
        body,
        deadline,
        chunk: Bytes::new(),
    };
    let response = Response::from_parts(parts, ureq::Body::builder().reader(stream));
    super::encoding::decode_body(response, true)
}

// Pull frames on demand. A redirect can be discarded without buffering its
// body and a slow response cannot restart the deadline on every read.
struct Stream {
    runtime: Runtime,
    body: Incoming,
    deadline: Instant,
    chunk: Bytes,
}

impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.chunk.is_empty() {
            let frame = self
                .runtime
                .block_on(async { timeout_at(self.deadline, self.body.frame()).await })
                .map_err(|_| io::ErrorKind::TimedOut)?;
            let Some(frame) = frame else { return Ok(0) };
            if let Ok(bytes) = frame.map_err(io::Error::other)?.into_data() {
                self.chunk = bytes;
            }
        }
        let n = out.len().min(self.chunk.len());
        out[..n].copy_from_slice(&self.chunk.split_to(n));
        Ok(n)
    }
}
