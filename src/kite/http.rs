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
            && (!js_truthy(&self.data["error"])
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
pub(super) enum Feature {
    Versions,
    Version,
    Views,
    ViewsSummary,
}

impl Api<'_> {
    pub(super) fn send(
        &self,
        method: &str,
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
        services::request_following_redirects(
            method,
            &format!("{}{path}", self.base),
            self.token.as_deref(),
            &body,
            accept,
            Duration::from_secs(30),
            services::FETCH_REDIRECT_LIMIT,
        )
        .map_err(|_| offline())
    }
    pub(super) fn raw(&self, method: &str, path: &str, body: Value) -> Result<Reply> {
        let mut res = self.send(method, path, body, "application/json")?;
        self.response(path, &mut res)
    }
    pub(super) fn response(
        &self,
        path: &str,
        res: &mut ureq::http::Response<ureq::Body>,
    ) -> Result<Reply> {
        let status = res.status().as_u16();
        // Kite's answer() falls back to the HTTP status when reading or
        // parsing the envelope fails. Never parse an incomplete prefix.
        let bytes = services::response_bytes_or_empty(res.body_mut(), 32 * 1024 * 1024, "Kite")?;
        let raw = services::fetch_text(&bytes);
        // Device login and status need only a few fields. Validate skipped
        // metadata without materializing it or interpreting its UTF-16.
        use services::fields::Shape::{Object, Output};
        let shape = match path {
            "/api/auth/device" => Some(Object(&[
                ("deviceCode", Output),
                ("userCode", Output),
                ("verificationUrl", Output),
                ("expiresInSeconds", Output),
                ("intervalSeconds", Output),
                ("error", Output),
            ])),
            "/api/auth/device/token" => Some(Object(&[
                ("state", Output),
                ("token", Output),
                ("expiresAt", Output),
                ("error", Output),
            ])),
            "/api/auth/me" => Some(Object(&[("email", Output), ("error", Output)])),
            _ => None,
        };
        let data = match shape {
            Some(shape) => shape.read(raw.trim_start_matches([' ', '\t', '\r', '\n'])),
            None => json_for_output(&raw),
        }
        .unwrap_or(Value::Null);
        Ok(Reply {
            status,
            data,
            headers: res.headers().clone(),
        })
    }
    // Older Kite servers can send a successful fallback page or a
    // document on these routes. Never treat it as a version to restore.
    pub(super) fn newer(&self, path: &str, feature: Feature) -> Result<Value> {
        let res = self.raw("GET", path, Value::Null)?;
        if (200..300).contains(&res.status) {
            let available = match feature {
                Feature::Version => res.data["content"].is_string(),
                Feature::Versions => res.data["versions"].is_array(),
                Feature::Views => res.data["viewers"].is_array(),
                Feature::ViewsSummary => res.data["artifacts"].is_array(),
            };
            if available {
                return Ok(res.data);
            }
        } else if !res.missing_route() {
            return Err(self.error(&res));
        }
        let (feature, since) = match feature {
            Feature::Versions | Feature::Version => ("version history", "1.3.0"),
            Feature::Views | Feature::ViewsSummary => ("view tracking", "1.2.0"),
        };
        Err(Error(
            "API_ERROR",
            format!(
                "Kite at {} does not have {feature} yet\nSuggestion: It needs Kite {since} or later; ask whoever runs the server to update it",
                self.base
            ),
        ))
    }
    pub(super) fn version(&self, id: &str, n: u64) -> Result<Value> {
        self.newer(
            &format!("{DOC}/{id}/versions/{n}?record=false"),
            Feature::Version,
        )
    }
    pub(super) fn checked(&self, method: &str, path: &str, body: Value) -> Result<Reply> {
        let creating_canvas = method == "POST" && path == DOC && body["type"] == "canvas";
        let editing_canvas = method == "POST" && path.ends_with("/canvas/ops");
        let base = body.get("baseVersion").cloned();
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
            // Only these two statuses confirm that Kite applied the operation.
            if (creating_canvas || editing_canvas) && !matches!(res.status, 200 | 201) {
                return Err(self.error(&res));
            }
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
        if creating_canvas
            && res.status == 400
            && text(&res.data["error"], "message")
                .to_ascii_lowercase()
                .contains("can be \"markdown\" or \"html\"")
        {
            return Err(unsupported_canvas());
        }
        if res.status == 409 && editing_canvas {
            let id = path
                .trim_end_matches("/canvas/ops")
                .rsplit('/')
                .next()
                .unwrap_or_default();
            let d = &res.data["error"]["details"];
            let had = d
                .get("baseVersion")
                .filter(|v| v.is_number())
                .or(base.as_ref())
                .map(|v| clean(&js_label(v), self.token()))
                .unwrap_or_else(|| "undefined".into());
            let now = d
                .get("currentVersion")
                .filter(|v| v.is_number())
                .map(js_label);
            let latest = now
                .as_ref()
                .map(|n| format!(": it is at version {n} now"))
                .unwrap_or_default();
            let hint = now.unwrap_or_else(|| "<the version you read>".into());
            return Err(Error(
                "API_ERROR",
                format!(
                    "The canvas {id} changed since version {had}{latest}\nSuggestion: Nothing was changed. Read it again (agentio kite canvas outline {id}), check your operations still fit, then resend with --base-version {hint}"
                ),
            ));
        }
        if res.missing_route()
            && !route.contains("/by-slug/")
            && (route.ends_with("/canvas") || route.contains("/canvas/"))
        {
            return Err(unsupported_canvas());
        }
        Err(self.error(&res))
    }
    pub(super) fn error(&self, r: &Reply) -> Error {
        let e = &r.data["error"];
        let code = text(e, "code");
        let d = &e["details"];
        let detail = clean(text(e, "message").trim_matches(js_space), self.token());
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
                clean(&js_label(&d[k]), self.token())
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
                    .map(|s| format!(" on {}", clean(s, self.token())))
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
                let after = crate::services::retry_after(&r.headers);
                let hint = match after.as_deref().unwrap_or_default() {
                    "" => "Retry later".into(),
                    s => format!("Retry after {} seconds", clean(s, self.token())),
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
                        clean(id, self.token())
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
        token: Some("fixture-secret".into()),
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
