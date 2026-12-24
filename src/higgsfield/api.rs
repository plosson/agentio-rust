use super::*;
pub(super) struct Api<'a> {
    pub base: &'a str,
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
fn network(_: ureq::Error) -> Error {
    Error("NETWORK_ERROR", "Cannot connect to Higgsfield".into())
}
fn transfer_url(raw: &str) -> Result<&str> {
    let u = url::Url::parse(raw).map_err(|_| invalid("Invalid transfer URL"))?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return Err(invalid("Expected an HTTPS transfer URL"));
    }
    Ok(raw)
}
impl Api<'_> {
    pub fn new(c: &Value) -> Api<'_> {
        Api {
            base: "https://api.higgsfield.ai",
            key: text(c, "key"),
        }
    }
    pub fn call(&self, method: &str, path: &str, data: Value) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let auth = format!("Key {}", self.key);
        let key = crate::memory::uuid();
        let client = agent(30);
        let submit = method == "SUBMIT";
        let mut backoff = [2, 5, 10, 20, 30].into_iter();
        loop {
            let req = match method {
                "GET" => client.get(&url).header("Authorization", &auth).call(),
                "DELETE" => client.delete(&url).header("Authorization", &auth).call(),
                _ => {
                    let post = client.post(&url).header("Authorization", &auth);
                    let post = if submit {
                        post.header("Idempotency-Key", &key)
                    } else {
                        post
                    };
                    if data.is_null() {
                        post.send_empty()
                    } else {
                        post.send_json(&data)
                    }
                }
            };
            if submit
                && req.as_ref().map_or(true, |r| {
                    r.status().as_u16() == 429 || r.status().is_server_error()
                })
                && let Some(delay) = backoff.next()
            {
                let seconds = req
                    .as_ref()
                    .ok()
                    .and_then(|r| r.headers().get("retry-after"))
                    .and_then(|h| h.to_str().ok()?.parse().ok())
                    .unwrap_or(delay);
                eprintln!("Retrying Higgsfield submission in {seconds}s");
                std::thread::sleep(Duration::from_secs(seconds));
                continue;
            }
            let mut res = req.map_err(network)?;
            let status = res.status().as_u16();
            let raw = res
                .body_mut()
                .with_config()
                .limit(32 * 1024 * 1024)
                .read_to_string()
                .map_err(network)?;
            if !(200..300).contains(&status) {
                let code = match status {
                    401 | 403 => "AUTH_FAILED",
                    404 => "NOT_FOUND",
                    429 => "RATE_LIMITED",
                    400 | 409 | 422 => "INVALID_PARAMS",
                    _ => "API_ERROR",
                };
                let v = serde_json::from_str::<Value>(&raw).unwrap_or_default();
                let msg = v["detail"]
                    .as_str()
                    .or(v["detail"]["message"].as_str())
                    .unwrap_or("no details");
                return Err(Error(
                    code,
                    format!(
                        "Higgsfield answered {status}: {}",
                        msg.replace(self.key, "[redacted]")
                    ),
                ));
            }
            if path.ends_with("/cancel") || raw.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_str(&raw)
                .map_err(|_| Error("API_ERROR", "Invalid Higgsfield JSON".into()));
        }
    }
    pub fn status(&self, id: &str, wait: bool) -> Result<Value> {
        let mut failures = 0;
        let mut delay = 2000;
        let mut last = String::new();
        loop {
            match self.call("GET", &format!("/requests/{}/status", enc(id)), Value::Null) {
                Ok(v) => {
                    failures = 0;
                    let state = text(&v, "status");
                    if !matches!(
                        state,
                        "queued" | "in_progress" | "completed" | "canceled" | "failed" | "nsfw"
                    ) {
                        return Err(Error("API_ERROR", "Unknown request status".into()));
                    }
                    if wait && state != last {
                        eprintln!("{id}: {state}");
                        last = state.into()
                    }
                    if !wait || !matches!(state, "queued" | "in_progress") {
                        return Ok(v);
                    }
                }
                Err(e)
                    if wait
                        && failures < 4
                        && (matches!(e.0, "RATE_LIMITED" | "NETWORK_ERROR")
                            || e.1.starts_with("Higgsfield answered 5")) =>
                {
                    failures += 1;
                    eprintln!("{}; checking again", e.1)
                }
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(delay));
            delay = (delay * 3 / 2).min(10000);
        }
    }
    pub fn upload(&self, path: &Path, mime: &str) -> Result<String> {
        let file = std::fs::File::open(path)?;
        let ticket = self.call(
            "POST",
            "/files/generate-upload-url",
            json!({"content_type":mime}),
        )?;
        let output = transfer_url(text(&ticket, "public_url"))?;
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
        let res = put.send(&file).map_err(network)?;
        if !res.status().is_success() {
            return Err(Error("API_ERROR", "Storage refused the upload".into()));
        }
        Ok(output.into())
    }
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
        let parsed = url::Url::parse(transfer_url(u)?).unwrap();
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
            return Err(invalid(format!("{} already exists", path.display())));
        }
        paths.push(path)
    }
    for (u, p) in urls.iter().zip(&paths) {
        let mut res = agent(600).get(u).call().map_err(network)?;
        if !res.status().is_success() {
            return Err(Error("API_ERROR", "Download failed".into()));
        }
        let dir = p.parent().ok_or_else(|| invalid("Invalid destination"))?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut res.body_mut().as_reader(), &mut tmp)?;
        tmp.persist_noclobber(p).map_err(|e| e.error)?;
    }
    Ok(paths)
}
