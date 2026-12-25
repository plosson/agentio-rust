use super::*;
use url::Url;

const SCOPE: &str = "Check that the token has files:read and that the canvas is shared with you";
fn canvas_permission(msg: &str) -> Error {
    Error("PERMISSION_DENIED", format!("{msg}\nSuggestion: {SCOPE}"))
}
fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}
impl Api<'_> {
    pub(super) fn canvas_html(&self, raw: &str) -> Result<String> {
        let url = Url::parse(raw).map_err(|_| {
            Error(
                "API_ERROR",
                "Slack gave no download link for this canvas".into(),
            )
        })?;
        if !trusted(&url) || url.host_str() != Some("files.slack.com") {
            return Err(Error(
                "API_ERROR",
                format!(
                    "Refusing to send the Slack token to {}\nSuggestion: Canvas downloads come only from https://files.slack.com",
                    url.origin().ascii_serialization()
                ),
            ));
        }
        let offline = || {
            Error("NETWORK_ERROR","Cannot download the canvas from files.slack.com\nSuggestion: Check your network connection".into())
        };
        let mut r = self
            .agent
            .get(endpoint(url.as_str()))
            .header("Authorization", format!("Bearer {}", self.token()?))
            .call()
            .map_err(|_| offline())?;
        match r.status().as_u16() {
            200..=299 => (),
            300..=399 => {
                return Err(canvas_permission(
                    "Slack redirected the canvas download, usually to a sign-in page",
                ));
            }
            401 | 403 => return Err(canvas_permission("Slack refused the canvas download")),
            404 => return Err(Error("NOT_FOUND", "The canvas content is gone".into())),
            status => {
                return Err(Error(
                    "API_ERROR",
                    format!("Slack answered the canvas download with HTTP {status}"),
                ));
            }
        }
        if !r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.contains("text/html"))
        {
            return Err(Error(
                "API_ERROR",
                "Slack sent the canvas in an unexpected format, not HTML".into(),
            ));
        }
        r.body_mut()
            .with_config()
            .limit(512 * 1024 * 1024)
            .read_to_vec()
            .map(|bytes| {
                String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                    .into_owned()
            })
            .map_err(|_| offline())
    }

    pub(super) fn download_response(
        &self,
        raw: &str,
        name: &str,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let offline = || {
            Error(
                "NETWORK_ERROR",
                format!(
                    "Cannot download {name} from Slack\nSuggestion: Check your network connection"
                ),
            )
        };
        let mut url = Url::parse(raw).map_err(|_| Error("UNKNOWN_ERROR", "Invalid URL".into()))?;
        let host = url.host_str().unwrap_or_default();
        if !trusted(&url) || !(host == "slack.com" || host.ends_with(".slack.com")) {
            return Err(Error(
                "API_ERROR",
                format!("Refusing to send the Slack token to {host}"),
            ));
        }
        // Slack can redirect to a signed storage URL. Only the original
        // origin can receive the token. A cross-origin hop drops it for
        // the rest of the chain, including a redirect back to Slack.
        let mut authorized = true;
        let start = std::time::Instant::now();
        for _ in 0..=20 {
            let timeout = Duration::from_secs(600)
                .checked_sub(start.elapsed())
                .ok_or_else(offline)?;
            let agent = crate::services::http_agent(timeout);
            let mut request = agent.get(endpoint(url.as_str()));
            if authorized {
                request = request.header("Authorization", format!("Bearer {}", self.token()?))
            }
            let r = request.call().map_err(|_| offline())?;
            let status = r.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = r.headers().get("location")
            {
                let next = url
                    .join(location.to_str().map_err(|_| offline())?)
                    .map_err(|_| offline())?;
                if !trusted(&next) {
                    return Err(offline());
                }
                authorized &= next.origin() == url.origin();
                url = next;
                continue;
            }
            if !r.status().is_success() {
                return Err(Error(
                    crate::services::http_code(status),
                    format!("Slack answered HTTP {status} for {name}"),
                ));
            }
            return Ok(r);
        }
        Err(offline())
    }
}
