use super::*;
use crate::services::{FETCH_REDIRECT_LIMIT, fetch_text, redirect_chain};
pub(super) struct Api<'a> {
    pub base: String,
    pub key: &'a str,
}
fn agent(timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(timeout)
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
        let mut res = redirect_chain(
            method,
            &url,
            Some(Duration::from_secs(30)),
            FETCH_REDIRECT_LIMIT,
            |cause| Failure::redirect(cause, what),
            |verb, target, authorized, remaining| {
                let agent = agent(remaining);
                match verb {
                    "GET" => {
                        let get = agent.get(target);
                        if authorized {
                            get.header("Authorization", &auth)
                        } else {
                            get
                        }
                        .call()
                    }
                    "DELETE" => agent.delete(target).header("Authorization", &auth).call(),
                    _ => {
                        let mut post = agent.post(target).header("Authorization", &auth);
                        if let Some(key) = idempotency {
                            post = post.header("Idempotency-Key", key)
                        }
                        if data.is_null() {
                            post.send_empty()
                        } else {
                            post.header("Content-Type", "application/json")
                                .send(js_json(data, false).as_bytes())
                        }
                    }
                }
                .map_err(|e| Failure::network(e, what))
            },
        )?;
        let bytes = res
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| Failure::network(e, what))?;
        let raw = fetch_text(&bytes);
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
                            .map(|s| js_json(s, false))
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
        let res = transfer(
            text(&ticket, "upload_url"),
            Some(Upload {
                file,
                mime,
                headers: ticket["upload_headers"].as_object(),
            }),
        )?;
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
struct Upload<'a> {
    file: std::fs::File,
    mime: &'a str,
    headers: Option<&'a serde_json::Map<String, Value>>,
}

// Signed storage never receives the API key. A 303 after a PUT becomes
// a GET without the file or its content headers. Keep other ticket headers
// only while the whole redirect chain stays on the storage origin.
fn transfer(raw: &str, upload: Option<Upload<'_>>) -> Result<ureq::http::Response<ureq::Body>> {
    use std::io::Seek;
    let (method, what) = if upload.is_some() {
        ("PUT", "the upload")
    } else {
        ("GET", "the download")
    };
    redirect_chain(
        method,
        transfer_url(raw)?,
        Some(Duration::from_secs(600)),
        FETCH_REDIRECT_LIMIT,
        |cause| Failure::redirect(cause, what).error,
        |verb, target, authorized, remaining| {
            let url = transfer_url(target)?;
            let agent = agent(remaining);
            let mut get = agent.get(url);
            if let Some(upload) = &upload {
                let mut put = agent.put(url);
                if let Some(fields) = upload.headers {
                    for (k, v) in fields {
                        let value = v.as_str().ok_or_else(|| config("Invalid upload header"))?;
                        if verb == "PUT" {
                            put = put.header(k.as_str(), value);
                        } else if authorized
                            && !matches!(
                                k.to_ascii_lowercase().as_str(),
                                "content-encoding"
                                    | "content-language"
                                    | "content-location"
                                    | "content-type"
                                    | "content-length"
                            )
                        {
                            get = get.header(k.as_str(), value);
                        }
                    }
                } else {
                    put = put.header("Content-Type", upload.mime);
                }
                if verb == "PUT" {
                    // Replay the original open file on same-origin PUT redirects.
                    (&upload.file).rewind()?;
                    return put
                        .send(&upload.file)
                        .map_err(|e| Failure::network(e, what).error);
                }
            }
            get.call().map_err(|e| Failure::network(e, what).error)
        },
    )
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
    let target = paths::resolve(output.unwrap_or("."))?;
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
        let mut res = transfer(u, None)?;
        if !res.status().is_success() || matches!(res.status().as_u16(), 204 | 205) {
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
