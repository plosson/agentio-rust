use super::*;
pub(super) struct Api<'a> {
    pub base: String,
    pub key: &'a str,
}
fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(timeout)))
        .http_status_as_error(false)
        .build()
        .into()
}
use super::errors::Failure;
use aes_gcm::aead::{OsRng, rand_core::RngCore};

fn pause(duration: Duration) {
    #[cfg(test)]
    if std::env::var_os("HF_TEST_ORIGIN").is_some() {
        return;
    }
    std::thread::sleep(duration)
}
fn transfer_url(raw: &str) -> Result<&str> {
    let u = url::Url::parse(raw).map_err(|_| invalid("Invalid transfer URL"))?;
    #[cfg(test)]
    if u.scheme() == "http"
        && u.host_str() == Some("127.0.0.1")
        && std::env::var("HF_TEST_ORIGIN").as_deref() == Ok(&u.origin().ascii_serialization())
    {
        return Ok(raw);
    }
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return Err(invalid("Expected an HTTPS transfer URL"));
    }
    Ok(raw)
}
fn base() -> String {
    #[cfg(test)]
    if let Ok(origin) = std::env::var("HF_TEST_ORIGIN") {
        assert!(origin.starts_with("http://127.0.0.1:"));
        return origin;
    }
    "https://api.higgsfield.ai".into()
}
impl Api<'_> {
    pub fn new(c: &Value) -> Api<'_> {
        Api {
            base: base(),
            key: text(c, "key"),
        }
    }
    pub fn estimate(&self, model: &str, body: &Value) -> Result<Value> {
        Ok(self.call(
            "POST",
            &format!("/estimate/{model}"),
            &format!("estimate {model}"),
            body,
            None,
        )?)
    }
    pub fn cancel(&self, id: &str) -> Result<()> {
        self.call(
            "POST",
            &format!("/requests/{}/cancel", enc(id)),
            &format!("cancel {id}"),
            &Value::Null,
            None,
        )?;
        Ok(())
    }
    pub fn delete(&self, id: &str) -> Result<()> {
        self.call(
            "DELETE",
            &format!("/requests/{}", enc(id)),
            &format!("delete {id}"),
            &Value::Null,
            None,
        )?;
        Ok(())
    }
    fn call(
        &self,
        method: &str,
        path: &str,
        what: &str,
        data: &Value,
        idempotency: Option<&str>,
    ) -> std::result::Result<Value, Failure> {
        let url = format!("{}{path}", self.base);
        let auth = format!("Key {}", self.key);
        let agent = agent(30);
        let mut res = match method {
            "GET" => agent.get(&url).header("Authorization", &auth).call(),
            "DELETE" => agent.delete(&url).header("Authorization", &auth).call(),
            _ => {
                let mut post = agent.post(&url).header("Authorization", &auth);
                if let Some(key) = idempotency {
                    post = post.header("Idempotency-Key", key)
                }
                if data.is_null() {
                    post.send_empty()
                } else {
                    post.header("Content-Type", "application/json")
                        .send_json(data)
                }
            }
        }
        .map_err(|e| Failure::network(e, what))?;
        let raw = res
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| Failure::network(e, what))?;
        if !res.status().is_success() {
            let header = res
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok());
            return Err(Failure::http(
                res.status().as_u16(),
                what,
                &raw,
                header,
                self.key,
            ));
        }
        if method == "POST" && data.is_null() {
            return Ok(Value::Null);
        }
        serde_json::from_str::<Value>(&raw)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
            .ok_or_else(|| {
                Error(
                    "API_ERROR",
                    format!("Higgsfield answered {what} with something that is not JSON"),
                )
                .into()
            })
    }
    pub fn submit(&self, model: &str, body: &Value) -> Result<Value> {
        let key = crate::memory::uuid();
        let mut delays = [2, 5, 10, 20, 30].into_iter();
        loop {
            match self.call(
                "POST",
                &format!("/{model}"),
                &format!("submit to {model}"),
                body,
                Some(&key),
            ) {
                Ok(response) => {
                    if text(&response, "request_id").is_empty() {
                        return Err(Error(
                            "API_ERROR",
                            format!(
                                "Higgsfield accepted the request to {model} but sent no request_id"
                            ),
                        ));
                    }
                    return Ok(response);
                }
                Err(f)
                    if f.retry
                        && let Some(delay) = delays.next() =>
                {
                    let after = f.after.unwrap_or(Duration::from_secs(delay));
                    eprintln!(
                        "{}; retrying in {}s",
                        f.message(),
                        after.as_secs_f64().ceil()
                    );
                    pause(after)
                }
                Err(f) => return Err(f.error),
            }
        }
    }
    pub fn status(&self, id: &str, wait: bool) -> Result<Value> {
        let mut failures = 0;
        let mut delay = 2.0_f64;
        let mut last = String::new();
        loop {
            match self.call(
                "GET",
                &format!("/requests/{}/status", enc(id)),
                &format!("request {id}"),
                &Value::Null,
                None,
            ) {
                Ok(v) => {
                    failures = 0;
                    let state = text(&v, "status");
                    if !matches!(
                        state,
                        "queued" | "in_progress" | "completed" | "canceled" | "failed" | "nsfw"
                    ) {
                        let raw = v
                            .get("status")
                            .map(Value::to_string)
                            .unwrap_or_else(|| "undefined".into());
                        return Err(Error(
                            "API_ERROR",
                            format!("Higgsfield sent an unknown status for {id}: {raw}"),
                        ));
                    }
                    if wait && state != last {
                        eprintln!("{id}: {state}");
                        last = state.into()
                    }
                    if !wait || !matches!(state, "queued" | "in_progress") {
                        return Ok(v);
                    }
                }
                Err(f) if wait && failures < 4 && f.retry => {
                    failures += 1;
                    eprintln!("{}; checking again", f.message())
                }
                Err(f) => return Err(f.error),
            }
            pause(Duration::from_secs_f64(
                delay + f64::from(OsRng.next_u32()) / (u32::MAX as f64 + 1.) * 0.5,
            ));
            delay = (delay * 1.5).min(10.);
        }
    }
    pub fn upload(&self, path: &Path, mime: &str) -> Result<String> {
        let file = std::fs::File::open(path)?;
        let ticket = self.call(
            "POST",
            "/files/generate-upload-url",
            "create an upload URL",
            &json!({"content_type":mime}),
            None,
        )?;
        if !ticket["upload_url"].is_string() || !ticket["public_url"].is_string() {
            return Err(Error("API_ERROR", "Higgsfield sent no upload URL".into()));
        }
        let output = text(&ticket, "public_url");
        let mut put = agent(600).put(transfer_url(text(&ticket, "upload_url"))?);
        if let Some(fields) = ticket["upload_headers"].as_object() {
            for (k, v) in fields {
                put = put.header(
                    k.as_str(),
                    v.as_str().ok_or_else(|| config("Invalid upload header"))?,
                )
            }
        } else {
            put = put.header("Content-Type", mime)
        }
        let res = put
            .send(&file)
            .map_err(|e| Failure::network(e, "the upload"))?;
        if !res.status().is_success() {
            return Err(Error(
                "API_ERROR",
                format!(
                    "Higgsfield's storage refused the upload ({})",
                    res.status().as_u16()
                ),
            ));
        }
        Ok(output.into())
    }
}
// Follow signed storage redirects without ever sending the API credential.
// Validate each hop and share the transfer deadline across the chain.
fn download(raw: &str) -> Result<ureq::http::Response<ureq::Body>> {
    let start = std::time::Instant::now();
    let mut url =
        url::Url::parse(transfer_url(raw)?).map_err(|_| invalid("Invalid transfer URL"))?;
    let failed = || {
        Error(
            "NETWORK_ERROR",
            "Cannot reach Higgsfield for the download\nSuggestion: Check your network".into(),
        )
    };
    for _ in 0..=20 {
        let remaining = 600u64
            .checked_sub(start.elapsed().as_secs())
            .filter(|s| *s > 0)
            .ok_or_else(failed)?;
        let res = agent(remaining)
            .get(transfer_url(url.as_str())?)
            .call()
            .map_err(|e| Failure::network(e, "the download"))?;
        if !matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(res);
        }
        let Some(location) = res.headers().get("location") else {
            return Ok(res);
        };
        url = url
            .join(location.to_str().map_err(|_| failed())?)
            .map_err(|_| failed())?;
    }
    Err(failed())
}
pub(super) fn save(urls: &[String], id: &str, output: Option<&str>) -> Result<Vec<PathBuf>> {
    if urls.is_empty() {
        return Err(Error(
            "API_ERROR",
            format!("Request {id} is completed but has no output"),
        ));
    }
    if id.is_empty() || id.contains(['/', '\\']) || id == "." || id == ".." {
        return Err(invalid("Invalid request id"));
    }
    let target = std::path::absolute(output.unwrap_or("."))?;
    let folder = target.is_dir() || output.is_none_or(|s| s.ends_with(['/', '\\']));
    let mut paths = Vec::new();
    for (i, u) in urls.iter().enumerate() {
        let parsed =
            url::Url::parse(transfer_url(u)?).map_err(|_| invalid("Invalid transfer URL"))?;
        let suffix = if urls.len() > 1 {
            format!("-{}", i + 1)
        } else {
            String::new()
        };
        let ext = if folder {
            Path::new(parsed.path())
        } else {
            &target
        }
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
        let path = if folder {
            target.join(format!("{id}{suffix}{ext}"))
        } else if suffix.is_empty() {
            target.clone()
        } else {
            target.with_file_name(format!(
                "{}{suffix}{ext}",
                target
                    .file_stem()
                    .ok_or_else(|| invalid("Invalid output path"))?
                    .to_string_lossy()
            ))
        };
        if path.exists() {
            return Err(invalid(format!(
                "{} already exists\nSuggestion: Choose another -o",
                path.display()
            )));
        }
        paths.push(path)
    }
    for (u, p) in urls.iter().zip(&paths) {
        let mut res = download(u)?;
        if !res.status().is_success() {
            return Err(Error(
                "API_ERROR",
                format!("Download of {u} failed ({})", res.status().as_u16()),
            ));
        }
        let size = res
            .headers()
            .get("content-length")
            .filter(|_| !res.headers().contains_key("content-encoding"))
            .and_then(|h| h.to_str().ok()?.parse::<u64>().ok());
        save_file(u, p, size, res.body_mut().as_reader())?;
    }
    Ok(paths)
}

fn save_file(u: &str, p: &Path, size: Option<u64>, mut reader: impl std::io::Read) -> Result<()> {
    let dir = p.parent().ok_or_else(|| invalid("Invalid destination"))?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let interrupted = || Error("NETWORK_ERROR", format!("Download of {u} was interrupted"));
    let copied = std::io::copy(&mut reader, &mut tmp).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset => interrupted(),
        _ => Error::from(e),
    })?;
    if size.is_some_and(|expected| expected != copied) {
        return Err(interrupted());
    }
    tmp.persist_noclobber(p).map_err(|e| e.error)?;
    Ok(())
}

#[test]
fn transfer_guards() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("download");
    let url = "https://cdn.invalid/example";
    let short = save_file(url, &path, Some(7), &b"short"[..]).unwrap_err();
    assert_eq!(short.0, "NETWORK_ERROR");
    assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    save_file(url, &path, Some(4), &b"done"[..]).unwrap();
    assert!(save_file(url, &path, None, &b"replacement"[..]).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"done");
    assert!(transfer_url("http://storage.invalid/file").is_err());
    assert!(transfer_url("https://user:pass@storage.invalid/file").is_err());
}
