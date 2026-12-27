use super::*;
use crate::services::fields::{
    Fields,
    Shape::{Keep, Object, Rows},
};

use crate::services::{
    FETCH_REDIRECT_LIMIT, RedirectFailure, fetch_text, redirect_chain, response_bytes,
};
use base64::{Engine, engine::general_purpose::STANDARD};

// MeTube can include the complete extractor metadata with each download.
// Keep only fields consumed by queue tracking, file transfers and views.
const DOWNLOAD: Fields = &[
    ("id", Keep),
    ("url", Keep),
    ("timestamp", Keep),
    ("title", Keep),
    ("status", Keep),
    ("download_type", Keep),
    ("format", Keep),
    ("quality", Keep),
    ("folder", Keep),
    ("filename", Keep),
    ("size", Keep),
    ("percent", Keep),
    ("speed", Keep),
    ("eta", Keep),
    ("error", Keep),
    ("msg", Keep),
];
const STAMP: Fields = &[("url", Keep), ("timestamp", Keep)];
const RECEIPT: Fields = &[("status", Keep), ("msg", Keep)];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum History {
    Lookup,
    Stamps,
    List,
    Done,
}

impl History {
    // Preserve the public CLI error (including its JSON message) for a
    // malformed server collection. Clear only consumes the done array.
    fn invalid_group(self, group: &str) -> Error {
        let (method, body) = if self == Self::Done {
            (
                "(await client.history()).done.map".to_string(),
                "view(d, !0)".to_string(),
            )
        } else {
            let flag = if group == "done" { "!0" } else { "!1" };
            (
                format!("history.{group}.map"),
                format!("({{ d, inDone: {flag} }})"),
            )
        };
        Error(
            "UNKNOWN_ERROR",
            format!(
                "{method} is not a function. (In '{method}((d) => {body})', '{method}' is undefined)"
            ),
        )
    }
}

pub(super) struct Api {
    url: String,
    pub host: String,
    auth: Option<String>,
    agent: ureq::Agent,
}
impl Api {
    pub fn new(c: &Value) -> Result<Self> {
        // Setup normalizes new URLs. Imported profiles use the saved prefix
        // verbatim when appending each endpoint, including trailing slashes.
        let base = js_field(c, "url");
        let url = url::Url::parse(&base)
            .map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?;
        let host = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
        // Only absent fields disable Basic auth. Bun interpolates both
        // values when present, including null and numeric imports.
        let auth = c.get("username").zip(c.get("password")).map(|(user, pass)| {
            let pair = format!("{}:{}", js_label(user), js_label(pass));
            format!("Basic {}", STANDARD.encode(pair))
        });
        let agent = crate::services::http_agent(None);
        Ok(Self {
            url: base,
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
        let s = raw.trim_matches(js_space);
        let reason = if s.is_empty() || s.starts_with('<') || s.encode_utf16().count() >= 500 {
            String::new()
        } else {
            let s = if s.as_bytes().get(3) == Some(&b':')
                && s.as_bytes()[..3].iter().all(u8::is_ascii_digit)
            {
                s[4..].trim_start_matches(js_space)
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
        let target = format!("{}/{path}", self.url);
        let method = if data.is_null() { "GET" } else { "POST" };
        let timeout = match (title, path) {
            (Some(_), _) => None,
            (_, "add") => Some(600),
            _ => Some(30),
        }
        .map(Duration::from_secs);
        let what = match title {
            Some(name) => format!("download \"{name}\""),
            None => format!("{method} /{path}"),
        };
        let timed_out = || {
            Error(
                "NETWORK_ERROR",
                format!("MeTube at {host} did not answer /{path} in time"),
            )
        };
        let res = redirect_chain(
            method,
            &target,
            timeout,
            FETCH_REDIRECT_LIMIT,
            |cause| match cause {
                RedirectFailure::Timeout => timed_out(),
                _ => network(),
            },
            |verb, url, authorized, remaining| {
                macro_rules! request {
                    ($req:expr) => {{
                        let req = $req.config().timeout_global(remaining).build();
                        if authorized && let Some(h) = &self.auth {
                            req.header("Authorization", h.as_str())
                        } else {
                            req
                        }
                    }};
                }
                if verb == "POST" {
                    request!(self.agent.post(url))
                        .header("Content-Type", "application/json")
                        .send_json(data)
                } else {
                    request!(self.agent.get(url)).call()
                }
                .map_err(|e| {
                    if matches!(e, ureq::Error::Timeout(_)) {
                        timed_out()
                    } else {
                        network()
                    }
                })
            },
        )?;
        if !res.status().is_success() {
            return Err(self.error(res, &what));
        }
        if matches!(res.status().as_u16(), 204 | 205)
            && let Some(name) = title
        {
            return Err(Error(
                "API_ERROR",
                format!("MeTube sent an empty answer for \"{name}\""),
            ));
        }
        Ok(res.into_body())
    }
    // A public version endpoint does not prove that the profile can use
    // MeTube. Setup must also read history before storing credentials.
    pub fn version(&self, check_history: bool) -> Result<Value> {
        let version = self.json(
            "version",
            Value::Null,
            &[("version", Keep), ("yt-dlp", Keep)],
        )?;
        if check_history {
            self.read_history(&[])?;
        }
        if version.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "null is not an object (evaluating 'v.version')".into(),
            ));
        }
        Ok(version)
    }

    fn read_history(&self, fields: Fields) -> Result<Value> {
        let history = self.json("history", Value::Null, fields)?;
        if history.is_null() {
            return Err(Error(
                "UNKNOWN_ERROR",
                "null is not an object (evaluating 'h.queue')".into(),
            ));
        }
        Ok(history)
    }

    fn json(&self, path: &str, data: Value, fields: Fields) -> Result<Value> {
        let mut body = self.send(path, &data, None)?;
        let bytes = response_bytes(&mut body, 128 * 1024 * 1024, "MeTube")?;
        let raw = fetch_text(&bytes);
        let v = Object(fields).read(raw.trim_start_matches([' ', '\r', '\n', '\t'])).map_err(|_| {
            Error("API_ERROR", format!("MeTube at {} answered /{path} with something that is not JSON\nSuggestion: Check the profile URL points at MeTube", self.host))
        })?;
        if !data.is_null() && v.is_null() {
            return Err(js_missing_object(Some(&v), "result.status"));
        }
        if !data.is_null() && v["status"] != "ok" {
            let action = if path == "add" {
                format!("add {}", text(&data, "url"))
            } else {
                path.to_owned()
            };
            let reason = failure_reason(&v, "msg");
            return Err(Error(
                "API_ERROR",
                format!("MeTube could not {action}: {reason}"),
            ));
        }
        Ok(v)
    }
    pub fn history(&self, selection: History) -> Result<Vec<Value>> {
        let fields: Fields = match selection {
            History::Done => &[("done", Rows(DOWNLOAD))],
            History::Stamps => &[
                ("queue", Rows(STAMP)),
                ("pending", Rows(STAMP)),
                ("done", Rows(STAMP)),
            ],
            _ => &[
                ("queue", Rows(DOWNLOAD)),
                ("pending", Rows(DOWNLOAD)),
                ("done", Rows(DOWNLOAD)),
            ],
        };
        let mut v = self.read_history(fields)?;
        let mut rows = vec![];
        // entries() maps all selected collections before inspecting any row.
        for &(group, _) in fields {
            if !v[group].is_null() && !v[group].is_array() {
                return Err(selection.invalid_group(group));
            }
        }
        for &(group, _) in fields {
            let Some(entries) = v.get_mut(group).and_then(Value::as_array_mut) else {
                continue;
            };
            for item in std::mem::take(entries) {
                if item.is_null() {
                    if selection == History::Lookup {
                        rows.push(Value::Null);
                        continue;
                    }
                    let field = if selection == History::Stamps {
                        "url"
                    } else {
                        "id"
                    };
                    return Err(Error(
                        "UNKNOWN_ERROR",
                        format!("null is not an object (evaluating 'd.{field}')"),
                    ));
                }
                // Only named properties are used. Primitives and arrays
                // have none of the fields read by the MeTube client.
                let mut x = if item.is_object() { item } else { json!({}) };
                // JSON.parse has one numeric type, so the same key can
                // arrive as 123, 123.0 or 1.23e2 in successive snapshots.
                for field in ["url", "id"] {
                    if let Some(n) = x[field].as_f64() {
                        x[field] = n.into();
                    }
                }
                x["state"] = if group != "done" {
                    "queued"
                } else if x["status"] == "finished" {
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
                .map(|x| &x["url"])
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                self.json(
                    "delete",
                    json!({"ids":ids,"where":group,"delete_files":true}),
                    RECEIPT,
                )?;
            }
        }
        Ok(())
    }
    pub fn fetch(&self, x: &Value, dir: &Path) -> Result<PathBuf> {
        let title = field(x, "title");
        if !js_truthy(&x["filename"]) {
            return Err(Error(
                "NOT_FOUND",
                format!("MeTube has no file for \"{title}\""),
            ));
        }
        let file = x["filename"].as_str().ok_or_else(|| Error(
            "UNKNOWN_ERROR",
            r#"download.filename.split is not a function. (In 'download.filename.split("/")', 'download.filename.split' is undefined)"#.into(),
        ))?;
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
        let mut body = self.send(&format!("{kind}/{path}"), &Value::Null, Some(&title))?;
        std::fs::create_dir_all(dir)?;
        let (_staging, mut tmp) = crate::attachment::stage_media(dir)?;
        std::io::copy(&mut body.as_reader(), &mut tmp)
            .map_err(|e| crate::services::body_disconnect(&e).unwrap_or_else(|| e.into()))?;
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
    pub fn queue(&self, a: &Args) -> Result<Vec<ServerKey>> {
        let mut keys = vec![];
        let mut previous = HashSet::new();
        let audio = a.has("audio");
        let mut request = json!({"download_type":if audio{"audio"}else{"video"},"format":a.get("format").unwrap_or(if audio{"mp3"}else{"any"}),"quality":a.get("quality").unwrap_or("best"),"auto_start":true});
        if let Some(folder) = a.get("folder") {
            let folder = folder.trim_matches(js_space);
            if folder.is_empty() {
                return Err(invalid("--folder cannot be empty"));
            }
            request["folder"] = folder.into()
        }
        // Bun interpolates timestamps into a string. Keep nanosecond strings
        // exact and treat numeric 123 and the string "123" as the same stamp.
        let stamp = |x: &Value| (field(x, "url"), field(x, "timestamp"));
        for url in &a.pos {
            let before = self
                .history(History::Stamps)?
                .iter()
                .map(stamp)
                .collect::<HashSet<_>>();
            request["url"] = url.as_str().into();
            self.json("add", request.clone(), RECEIPT)?;
            // A playlist may contain multiple entries for the same key.
            // Suppress only keys returned by previous links in this command.
            let prior = keys.len();
            let mut found = false;
            for x in self.history(History::Stamps)? {
                if before.contains(&stamp(&x)) {
                    continue;
                }
                found = true;
                let key = x.get("url").cloned();
                if !super::lookup::comparable(key.as_ref()) || !previous.contains(&key) {
                    keys.push(key)
                }
            }
            previous.extend(keys[prior..].iter().cloned());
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
