use super::{Feed, parse, parse_error};
use crate::{
    cli::{Error, Result},
    services::{FETCH_REDIRECT_LIMIT, RedirectFailure, redirect_chain},
};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, Response, StatusCode, body::Bytes};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client as HttpClient, connect::HttpConnector},
    rt::TokioExecutor,
};
use std::{borrow::Cow, time::Duration};
use tokio::runtime::Runtime;

const BODY_LIMIT: usize = 64 * 1024 * 1024;

// rss-parser uses node:http and reads the bytes as delivered, even when a
// server sends unsolicited gzip. Only HTML discovery uses fetch semantics.
pub(super) struct Client {
    xml: HttpClient<HttpsConnector<HttpConnector>, Empty<Bytes>>,
    runtime: Runtime,
    html: ureq::Agent,
}

impl Client {
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
            .map_err(|e| parse_error(&e.to_string()))?
            .https_or_http()
            .enable_http1()
            .build();
        let xml = HttpClient::builder(TokioExecutor::new())
            .retry_canceled_requests(false)
            .build(connector);
        let html = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self { xml, runtime, html })
    }

    pub fn html(&self, url: &str) -> Result<String> {
        // Discovery ignores fetch errors and tries common feed paths.
        let unavailable = || parse_error("Error: Unable to fetch page");
        let mut res = redirect_chain(
            "GET",
            url,
            None,
            FETCH_REDIRECT_LIMIT,
            |_| unavailable(),
            |_, target, _, _| {
                self.html
                    .get(target)
                    .header("User-Agent", "agentio-rss/1.0")
                    .header("Accept", "*/*")
                    .call()
                    .map_err(|_| unavailable())
            },
        )?;
        if !res.status().is_success() {
            return Err(unavailable());
        }
        let bytes = res
            .body_mut()
            .with_config()
            .limit(BODY_LIMIT as u64)
            .read_to_vec()
            .map_err(|_| unavailable())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    pub fn read(&self, url: &str) -> Result<Feed> {
        let timed_out = || parse_error("Error: Request timed out after 60000ms");
        let network = || {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot reach feed: {url}\nSuggestion: Check the URL and your internet connection"
                ),
            )
        };
        let res = redirect_chain(
            "GET",
            url,
            Some(Duration::from_secs(60)),
            5,
            |cause| match cause {
                RedirectFailure::Limit => parse_error("Error: Too many redirects"),
                RedirectFailure::Timeout => timed_out(),
                RedirectFailure::Invalid => network(),
            },
            |_, target, _, remaining| {
                let budget = remaining.ok_or_else(timed_out)?;
                let req = Request::get(target)
                    .header("User-Agent", "rss-parser")
                    .header("Accept", "application/rss+xml")
                    .body(Empty::new())
                    .map_err(|_| network())?;
                self.runtime.block_on(async {
                    tokio::time::timeout(budget, async {
                        let reply = self.xml.request(req).await.map_err(|_| network())?;
                        xml_response(reply).await
                    })
                    .await
                    .map_err(|_| timed_out())?
                })
            },
        )?;
        let (parts, bytes) = res.into_parts();
        let content_type = parts
            .headers
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        parse::feed(&decode(content_type, &bytes)?)
    }
}

async fn xml_response(reply: Response<hyper::body::Incoming>) -> Result<Response<Bytes>> {
    let (mut parts, body) = reply.into_parts();
    // rss-parser follows every 3xx with a nonempty Location.
    if parts.status.is_redirection() && parts.headers.get("location").is_some_and(|h| !h.is_empty())
    {
        parts.status = StatusCode::FOUND;
        return Ok(Response::from_parts(parts, Bytes::new()));
    }
    if !parts.status.is_success() {
        return Err(parse_error(&format!(
            "Error: Status code {}",
            parts.status.as_u16()
        )));
    }
    let bytes = Limited::new(body, BODY_LIMIT)
        .collect()
        .await
        .map_err(|_| parse_error("Error: Unable to read response"))?
        .to_bytes();
    Ok(Response::from_parts(parts, bytes))
}

fn decode<'a>(content_type: &str, bytes: &'a [u8]) -> Result<Cow<'a, str>> {
    // rss-parser captures up to the next whitespace, including any
    // punctuation attached to the encoding name.
    let encoding = content_type
        .match_indices(['c', 'e'])
        .find_map(|(i, _)| {
            let suffix = &content_type[i..];
            let after = suffix
                .strip_prefix("charset")
                .or_else(|| suffix.strip_prefix("encoding"))?;
            after
                .trim_start()
                .strip_prefix('=')?
                .split_ascii_whitespace()
                .next()
        })
        .unwrap_or_default()
        .to_ascii_lowercase();
    Ok(match encoding.as_str() {
        // Node's setEncoding converts bytes *to* these alphabets.
        // Neither can produce an XML opening tag.
        "base64" | "hex" if !bytes.is_empty() => return Err(parse::bad_xml()),
        "ascii" => Cow::Owned(bytes.iter().map(|b| char::from(b & 0x7f)).collect()),
        "iso-8859-1" | "latin1" | "binary" => {
            Cow::Owned(bytes.iter().copied().map(char::from).collect())
        }
        "utf16le" | "ucs2" => String::from_utf16_lossy(
            &bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect::<Vec<_>>(),
        )
        .into(),
        _ => String::from_utf8_lossy(bytes),
    })
}
