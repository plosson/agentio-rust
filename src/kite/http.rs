use super::*;
use ureq::http::HeaderMap;

pub(super) struct Reply {
    pub status: u16,
    pub data: Value,
    pub headers: HeaderMap,
}
impl Reply {
    pub(super) fn missing_route(&self) -> bool {
        matches!(self.status, 404 | 405)
            && (self.data["error"].is_null()
                || text(&self.data["error"], "message")
                    .to_ascii_lowercase()
                    .contains("no such endpoint"))
    }
}
fn clean(s: &str, token: &str) -> String {
    let s = if token.is_empty() {
        s.to_owned()
    } else {
        s.replace(token, "[token]")
    };
    let mut out = String::new();
    for piece in s.split_inclusive(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        let word = piece.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        if matches!(word.to_ascii_lowercase().as_str(), "artifact" | "artifacts") {
            out.push_str(if &word[..8] == "ARTIFACT" {
                "DOCUMENT"
            } else if word.starts_with('A') {
                "Document"
            } else {
                "document"
            });
            out.push_str(&piece[8..])
        } else {
            out.push_str(piece)
        }
    }
    out
}
impl Api<'_> {
    pub(super) fn send(
        &self,
        mut method: &str,
        path: &str,
        body: Value,
        accept: &str,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let offline = || {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot reach Kite at {}\nSuggestion: Check the URL and your network connection",
                    self.base
                ),
            )
        };
        let mut url = url::Url::parse(&format!("{}{path}", self.base)).map_err(|_| offline())?;
        let mut token = (!self.token.is_empty()).then_some(self.token);
        let start = Instant::now();
        for _ in 0..=20 {
            let remaining = Duration::from_secs(30)
                .checked_sub(start.elapsed())
                .ok_or_else(offline)?;
            let response = services::request_with(
                &services::http_agent(remaining),
                method,
                url.as_str(),
                token,
                &body,
                accept,
            )
            .map_err(|_| offline())?;
            let status = response.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let Some(location) = response.headers().get("location") else {
                return Ok(response);
            };
            let next = url
                .join(location.to_str().map_err(|_| offline())?)
                .map_err(|_| offline())?;
            if !matches!(next.scheme(), "http" | "https")
                || !next.username().is_empty()
                || next.password().is_some()
                || (url.scheme() == "https" && next.scheme() == "http")
            {
                return Err(offline());
            }
            if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                method = "GET";
            }
            // Never replay document edits or device codes on another site.
            // A redirected read stays anonymous even if it returns to Kite.
            if next.origin() != url.origin() {
                if method != "GET" {
                    return Err(offline());
                }
                token = None;
            }
            url = next;
        }
        Err(offline())
    }
    pub(super) fn raw(&self, method: &str, path: &str, body: Value) -> Result<Reply> {
        let mut res = self.send(method, path, body, "application/json")?;
        self.response(&mut res)
    }
    pub(super) fn response(&self, res: &mut ureq::http::Response<ureq::Body>) -> Result<Reply> {
        let status = res.status().as_u16();
        let data = res
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error("NETWORK_ERROR", "Incomplete response from Kite".into()))?;
        // A proxy can return HTML. Kite uses the status even without a JSON envelope.
        let text = String::from_utf8_lossy(&data);
        let data = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text))
            .unwrap_or(Value::Null);
        Ok(Reply {
            status,
            data,
            headers: res.headers().clone(),
        })
    }
    pub(super) fn checked(&self, method: &str, path: &str, body: Value) -> Result<Reply> {
        let base = body["baseVersion"].as_u64();
        let res = self.raw(method, path, body)?;
        let route = path.split('?').next().unwrap_or(path);
        let unsupported_canvas = || {
            Error(
                "API_ERROR",
                format!(
                    "Kite at {} does not have canvases yet\nSuggestion: Canvases need Kite 1.4.0 or later. Ask whoever runs it to update.",
                    self.base
                ),
            )
        };
        if (200..300).contains(&res.status) {
            // Older servers can return a document for an unrecognized route.
            // A document version alone must never authorize a canvas edit.
            if method == "GET"
                && ((route.ends_with("/canvas/outline") && !res.data["tree"].is_array())
                    || (route.ends_with("/canvas")
                        && !res.data["nodes"].is_array()
                        && !route.contains("/by-slug/")))
            {
                return Err(unsupported_canvas());
            }
            return Ok(res);
        }
        if method == "POST"
            && route == DOC
            && res.status == 400
            && text(&res.data["error"], "message")
                .to_ascii_lowercase()
                .contains("can be \"markdown\" or \"html\"")
        {
            return Err(unsupported_canvas());
        }
        if res.status == 409 && path.ends_with("/canvas/ops") {
            let id = path
                .trim_end_matches("/canvas/ops")
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let d = &res.data["error"]["details"];
            let had = d["baseVersion"].as_u64().or(base).unwrap_or_default();
            let now = d["currentVersion"].as_u64();
            let latest = now
                .map(|n| format!(": it is at version {n} now"))
                .unwrap_or_default();
            let hint = now
                .map(|n| n.to_string())
                .unwrap_or_else(|| "<the version you read>".into());
            return Err(Error(
                "API_ERROR",
                format!(
                    "The canvas {id} changed since version {had}{latest}\nSuggestion: Nothing was changed. Read it again (agentio kite canvas outline {id}), check your operations still fit, then resend with --base-version {hint}"
                ),
            ));
        }
        if res.missing_route() {
            if path.contains("/canvas") {
                return Err(unsupported_canvas());
            }
            if path.contains("/versions") || path.ends_with("/views") {
                let (feature, since) = if path.contains("/versions") {
                    ("version history", "1.3.0")
                } else {
                    ("view tracking", "1.2.0")
                };
                return Err(Error(
                    "API_ERROR",
                    format!(
                        "Kite at {} does not have {feature} yet\nSuggestion: It needs Kite {since} or later; ask whoever runs the server to update it",
                        self.base
                    ),
                ));
            }
        }
        Err(self.error(&res))
    }
    pub(super) fn error(&self, r: &Reply) -> Error {
        let e = &r.data["error"];
        let code = text(e, "code");
        let d = &e["details"];
        let detail = clean(text(e, "message").trim_matches(js_space), self.token);
        let message = |s: &str| {
            if detail.is_empty() || detail == s {
                s.to_owned()
            } else {
                format!("{s}: {detail}")
            }
        };
        let header = |k: &str| {
            r.headers
                .get(k)
                .and_then(|x| x.to_str().ok())
                .unwrap_or_default()
        };
        let number = |k: &str| {
            if d[k].is_null() {
                "?".to_owned()
            } else {
                clean(&js_label(&d[k]), self.token)
            }
        };
        match (r.status, code) {
            (401, _) | (_, "unauthenticated") => Error(
                "AUTH_EXPIRED",
                format!(
                    "Kite at {} no longer accepts this sign-in\nSuggestion: Run: agentio profile reauth kite",
                    self.base
                ),
            ),
            (403, _) | (_, "forbidden") => Error(
                "PERMISSION_DENIED",
                format!(
                    "{}\nSuggestion: Only the author of a comment thread or the owner of the document can do that",
                    message("Kite refused this action")
                ),
            ),
            (410, _) | (_, "gone") => {
                let when = d["expiredAt"]
                    .as_str()
                    .map(|s| format!(" on {}", clean(s, self.token)))
                    .unwrap_or_default();
                Error(
                    "NOT_FOUND",
                    format!(
                        "The share link expired{when}\nSuggestion: Ask the owner to share the document again"
                    ),
                )
            }
            (404, _) | (_, "not_found") => Error(
                "NOT_FOUND",
                format!(
                    "{}\nSuggestion: Check the id; the document may not be yours",
                    message("Not found on Kite")
                ),
            ),
            (_, "name_taken") => invalid(format!(
                "{}\nSuggestion: Run: agentio kite workspaces list",
                message("That name is taken")
            )),
            (409, _) | (_, "version_conflict") => Error(
                "API_ERROR",
                format!(
                    "Someone changed this document since you read it (now version {}, you had {}). Read it again with `kite get` and re-apply your change.",
                    number("currentVersion"),
                    number("baseVersion")
                ),
            ),
            (413, _) | (_, "payload_too_large") => {
                let limit = d["maxBytes"]
                    .as_u64()
                    .map(|n| format!(" (the limit is {n} bytes)"))
                    .unwrap_or_default();
                invalid(format!(
                    "The document is too large{limit}\nSuggestion: Split it or trim embedded data"
                ))
            }
            (_, "unsupported_type") => invalid(message("Kite publishes Markdown and HTML only")),
            (429, _) | (_, "rate_limited") => {
                let hint = match header("retry-after") {
                    "" => "Retry later".into(),
                    s => format!("Retry after {} seconds", clean(s, self.token)),
                };
                Error(
                    "RATE_LIMITED",
                    format!("Kite is rate limiting this account\nSuggestion: {hint}"),
                )
            }
            (400, _) | (_, "validation_failed") => invalid(if detail.is_empty() {
                "Kite refused the request as invalid".into()
            } else {
                detail
            }),
            (status, _) => {
                let id = d["requestId"]
                    .as_str()
                    .unwrap_or_else(|| header("x-request-id"));
                let mut msg = message(&format!("Kite answered {status}"));
                if !id.is_empty() {
                    msg.push_str(&format!(
                        "\nSuggestion: Request id: {}",
                        clean(id, self.token)
                    ))
                }
                Error("API_ERROR", msg)
            }
        }
    }
}

#[test]
fn errors_redact_tokens() {
    let api = Api {
        base: "https://example.test",
        token: "fixture-secret",
    };
    let res = Reply {
        status: 403,
        headers: HeaderMap::new(),
        data: json!({"error":{"message":"Artifact belongs to fixture-secret, not these ARTIFACTS or artifactId"}}),
    };
    let Error(code, msg) = api.error(&res);
    assert_eq!(code, "PERMISSION_DENIED");
    assert!(msg.contains("Document belongs to [token], not these DOCUMENTS or artifactId"));
}
