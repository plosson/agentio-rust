use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

pub(super) struct Api {
    url: String,
    pub host: String,
    auth: Option<String>,
    agent: ureq::Agent,
}
impl Api {
    pub fn new(c: &Value) -> Result<Self> {
        let url = url::Url::parse(text(c, "url"))
            .map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?;
        let host = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
        let auth = c["username"]
            .as_str()
            .zip(c["password"].as_str())
            .map(|(user, password)| {
                format!("Basic {}", STANDARD.encode(format!("{user}:{password}")))
            });
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            url: url.as_str().trim_end_matches('/').to_owned(),
            host,
            auth,
            agent,
        })
    }
    fn error(&self, mut res: ureq::http::Response<ureq::Body>, what: &str) -> Error {
        let host = &self.host;
        let status = res.status().as_u16();
        match status {
            401 | 403 => {
                return Error(
                    "AUTH_FAILED",
                    format!(
                        "MeTube at {host} refused the credentials\nSuggestion: Add the profile again: agentio metube profile add --url <url> --username <user>"
                    ),
                );
            }
            404 => {
                return Error(
                    "NOT_FOUND",
                    format!("MeTube at {host} has nothing at {what}"),
                );
            }
            _ => (),
        }
        let raw = res
            .body_mut()
            .with_config()
            .limit(65536)
            .read_to_string()
            .unwrap_or_default();
        let s = raw.trim();
        let reason = if s.is_empty() || s.starts_with('<') || s.encode_utf16().count() >= 500 {
            String::new()
        } else {
            let s = if s.as_bytes().get(3) == Some(&b':')
                && s.as_bytes()[..3].iter().all(u8::is_ascii_digit)
            {
                s[4..].trim_start()
            } else {
                s
            };
            format!(": {s}")
        };
        if status == 400 {
            invalid(format!("MeTube refused to {what}{reason}"))
        } else {
            Error(
                "API_ERROR",
                format!("MeTube answered {status} to {what}{reason}"),
            )
        }
    }

    fn send(&self, path: &str, data: &Value, title: Option<&str>) -> Result<ureq::Body> {
        let host = &self.host;
        let network = || {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot reach MeTube at {host}\nSuggestion: Check the URL and your network"
                ),
            )
        };
        let mut target = url::Url::parse(&format!("{}/{path}", self.url)).map_err(|_| network())?;
        let mut auth = self.auth.as_deref();
        let mut post = !data.is_null();
        let timeout = match (title, path) {
            (Some(_), _) => None,
            (_, "add") => Some(600),
            _ => Some(30),
        }
        .map(Duration::from_secs);
        let what = match title {
            Some(name) => format!("download \"{name}\""),
            None => format!("{} /{path}", if post { "POST" } else { "GET" }),
        };
        for _ in 0..=20 {
            macro_rules! request {
                ($req:expr) => {{
                    let req = $req.config().timeout_global(timeout).build();
                    if let Some(h) = auth {
                        req.header("Authorization", h)
                    } else {
                        req
                    }
                }};
            }
            let res = if post {
                request!(self.agent.post(target.as_str()))
                    .header("Content-Type", "application/json")
                    .send_json(data)
            } else {
                request!(self.agent.get(target.as_str())).call()
            }
            .map_err(|e| {
                if matches!(e, ureq::Error::Timeout(_)) {
                    Error(
                        "NETWORK_ERROR",
                        format!("MeTube at {host} did not answer /{path} in time"),
                    )
                } else {
                    network()
                }
            })?;
            let status = res.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = res.headers().get("location").and_then(|v| v.to_str().ok())
            {
                let next = target.join(location).map_err(|_| network())?;
                if !matches!(next.scheme(), "http" | "https")
                    || !next.username().is_empty()
                    || next.password().is_some()
                {
                    return Err(network());
                }
                if next.origin() != target.origin() {
                    auth = None
                }
                if matches!(status, 301..=303) {
                    post = false
                }
                target = next;
                continue;
            }
            if !res.status().is_success() {
                return Err(self.error(res, &what));
            }
            if matches!(status, 204 | 205)
                && let Some(name) = title
            {
                return Err(Error(
                    "API_ERROR",
                    format!("MeTube sent an empty answer for \"{name}\""),
                ));
            }
            return Ok(res.into_body());
        }
        Err(network())
    }
    pub fn json(&self, path: &str, data: Value) -> Result<Value> {
        let v=crate::services::response_json(&mut self.send(path,&data,None)?,128*1024*1024)
            .ok_or_else(||Error("API_ERROR",format!("MeTube at {} answered /{path} with something that is not JSON\nSuggestion: Check the profile URL points at MeTube",self.host)))?;
        if !data.is_null() && v["status"] != "ok" {
            let action = if path == "add" {
                format!("add {}", text(&data, "url"))
            } else {
                path.to_owned()
            };
            let reason = v["msg"].as_str().unwrap_or("unknown error");
            return Err(Error(
                "API_ERROR",
                format!("MeTube could not {action}: {reason}"),
            ));
        }
        Ok(v)
    }
    pub fn history(&self) -> Result<Vec<Value>> {
        let v = self.json("history", Value::Null)?;
        let mut rows = vec![];
        for group in ["queue", "pending", "done"] {
            for item in items(&v, group) {
                let mut x = item.clone();
                if !x.is_object() {
                    return Err(config("Invalid MeTube history"));
                }
                x["state"] = if group != "done" {
                    "queued"
                } else if item["status"] == "finished" {
                    "finished"
                } else {
                    "failed"
                }
                .into();
                rows.push(x)
            }
        }
        Ok(rows)
    }
    pub fn delete(&self, rows: &[Value]) -> Result<()> {
        for group in ["done", "queue"] {
            let ids = rows
                .iter()
                .filter(|x| (x["state"] == "queued") == (group == "queue"))
                .map(|x| text(x, "url"))
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                self.json(
                    "delete",
                    json!({"ids":ids,"where":group,"delete_files":true}),
                )?;
            }
        }
        Ok(())
    }
    pub fn fetch(&self, x: &Value, dir: &Path) -> Result<PathBuf> {
        let file = text(x, "filename");
        let title = text(x, "title");
        if file.is_empty() {
            return Err(Error(
                "NOT_FOUND",
                format!("MeTube has no file for \"{title}\""),
            ));
        }
        if file.split('/').any(|p| matches!(p, "" | "." | "..")) {
            return Err(Error(
                "NOT_FOUND",
                "Invalid or missing MeTube filename".into(),
            ));
        }
        let kind = if x["download_type"] == "audio" {
            "audio_download"
        } else {
            "download"
        };
        let path = file
            .split('/')
            .map(crate::services::encode_component)
            .collect::<Vec<_>>()
            .join("/");
        let mut body = self.send(&format!("{kind}/{path}"), &Value::Null, Some(title))?;
        std::fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut body.as_reader(), &mut tmp)?;
        tmp.as_file().sync_all()?;
        let name = Path::new(file);
        let stem = name.file_stem().unwrap().to_string_lossy();
        let ext = name
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for n in 0.. {
            let dest = dir.join(if n == 0 {
                format!("{stem}{ext}")
            } else {
                format!("{stem} ({n}){ext}")
            });
            match tmp.persist_noclobber(&dest) {
                Ok(_) => return Ok(dest),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
                Err(e) => return Err(e.error.into()),
            }
        }
        unreachable!()
    }
    pub fn queue(&self, a: &Args) -> Result<Vec<String>> {
        let mut keys = vec![];
        let audio = a.has("audio");
        let mut request = json!({"download_type":if audio{"audio"}else{"video"},"format":a.get("format").unwrap_or(if audio{"mp3"}else{"any"}),"quality":a.get("quality").unwrap_or("best"),"auto_start":true});
        if let Some(folder) = a.get("folder") {
            if folder.trim().is_empty() {
                return Err(invalid("--folder cannot be empty"));
            }
            request["folder"] = folder.trim().into()
        }
        let stamp = |x: &Value| {
            (
                text(x, "url").to_owned(),
                x["timestamp"].as_f64().map(f64::to_bits),
            )
        };
        for url in &a.pos {
            let before = self.history()?.iter().map(stamp).collect::<HashSet<_>>();
            request["url"] = url.as_str().into();
            self.json("add", request.clone())?;
            let mut found = false;
            for x in self.history()? {
                if before.contains(&stamp(&x)) {
                    continue;
                }
                found = true;
                let key = text(&x, "url").to_owned();
                if !keys.contains(&key) {
                    keys.push(key)
                }
            }
            if !found {
                return Err(Error(
                    "API_ERROR",
                    format!(
                        "MeTube accepted {url} but queued nothing\nSuggestion: It may already be downloading: agentio metube list --queue"
                    ),
                ));
            }
        }
        Ok(keys)
    }
}
