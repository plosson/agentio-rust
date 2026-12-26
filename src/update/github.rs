use super::*;
use std::time::Instant;

const WEB: &str = "https://github.com/plosson/agentio-rust/releases";
const API: &str = "https://api.github.com/repos/plosson/agentio-rust/releases";
const USER_AGENT: &str = "agentio-updater";

fn endpoint(url: &str) -> String {
    #[cfg(test)]
    if let Ok(root) = env::var("UPDATE_FIXTURE") {
        assert!(root.starts_with("http://127.0.0.1:"));
        return format!("{root}/{}", url.strip_prefix("https://").unwrap());
    }
    url.to_owned()
}

fn client(timeout: Duration, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(redirects)
        .http_status_as_error(false)
        .build()
        .into()
}
fn network(error: ureq::Error) -> Error {
    Error(
        "NETWORK_ERROR",
        format!(
            "Could not reach GitHub: {error}\nSuggestion: Check your network connection and try again"
        ),
    )
}

// Version comparison is permissive, but a tag used in the metadata and
// asset URLs must remain a single path segment after redirect decoding.
fn validate_tag(tag: &str) -> Result<()> {
    if matches!(tag, "" | "." | "..")
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b))
    {
        return Err(api("Invalid release version"));
    }
    Ok(())
}

fn redirect(timeout: Duration) -> Option<String> {
    let res = client(timeout, 0)
        .head(endpoint(&format!("{WEB}/latest")))
        .header("User-Agent", USER_AGENT)
        .call()
        .ok()?;
    if !res.status().is_redirection() {
        return None;
    }
    let location = res.headers().get("location")?.to_str().ok()?;
    // GitHub may canonicalize owner and repository capitalization. Preserve
    // the tag verbatim and keep the repository and origin checks in place.
    let (repo, tag) = location.rsplit_once("/releases/tag/")?;
    if !repo.eq_ignore_ascii_case("https://github.com/plosson/agentio-rust")
        && !repo.eq_ignore_ascii_case("/plosson/agentio-rust")
    {
        return None;
    }
    let tag = percent_encoding::percent_decode_str(tag)
        .decode_utf8()
        .ok()?;
    validate_tag(&tag).ok()?;
    Some(tag.into_owned())
}

fn metadata(path: &str, timeout: Duration) -> Result<Value> {
    // Authentication is confined to the API. Neither the redirect probe nor
    // release asset requests receive the user's GitHub token.
    let mut request = client(timeout, 0)
        .get(endpoint(&format!("{API}/{path}")))
        .header("Accept", "application/vnd.github.v3+json")
        .header("User-Agent", USER_AGENT);
    if let Some(token) = ["GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .find_map(|k| env::var(k).ok().filter(|s| !s.is_empty()))
    {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut res = request.call().map_err(network)?;
    if res.status().is_success() {
        return res.body_mut().read_json().map_err(api);
    }
    if res.status() == 404 {
        return Err(Error("NOT_FOUND", "No releases found".into()));
    }
    if res
        .headers()
        .get("x-ratelimit-remaining")
        .is_some_and(|s| s == "0")
    {
        let reset = res
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|&t| t > 0)
            .map(|t| {
                let ms = t
                    .saturating_mul(1000)
                    .saturating_sub(chrono::Utc::now().timestamp_millis());
                let minutes = ms.saturating_add(59999).div_euclid(60000).max(1);
                format!(" (resets in ~{minutes} min)")
            })
            .unwrap_or_default();
        return Err(Error(
            "RATE_LIMITED",
            format!(
                "GitHub API rate limit exceeded{reset}\nSuggestion: Set GITHUB_TOKEN (or GH_TOKEN) to raise the limit, or install manually from {WEB}"
            ),
        ));
    }
    Err(api(format!(
        "Failed to fetch release info: {}",
        res.status().canonical_reason().unwrap_or("Unknown error")
    )))
}

pub(super) struct Release {
    tag: String,
    metadata: Option<Value>,
}
impl Release {
    pub fn latest(seconds: u64) -> Result<Self> {
        let timeout = Duration::from_secs(seconds);
        let start = Instant::now();
        if let Some(tag) = redirect(timeout) {
            return Ok(Self {
                tag,
                metadata: None,
            });
        }
        let remaining = timeout
            .checked_sub(start.elapsed())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| {
                Error(
                    "NETWORK_ERROR",
                    format!("no answer from GitHub within {seconds}s"),
                )
            })?;
        let result = metadata("latest", remaining);
        if start.elapsed() >= timeout {
            return Err(Error(
                "NETWORK_ERROR",
                format!("no answer from GitHub within {seconds}s"),
            ));
        }
        let data = result?;
        let tag = text(&data, "tag_name").to_owned();
        validate_tag(&tag)?;
        Ok(Self {
            tag,
            metadata: Some(data),
        })
    }
    pub fn version(&self) -> &str {
        self.tag.strip_prefix('v').unwrap_or(&self.tag)
    }
    pub fn assets(&self) -> Result<Value> {
        // Resolve the exact tag seen by the check, even if another release
        // became latest while the user was reading the prompt.
        let data = match &self.metadata {
            Some(data) => data.clone(),
            None => metadata(&format!("tags/{}", self.tag), Duration::from_secs(30))?,
        };
        if data["tag_name"] != self.tag {
            return Err(api("Release tag mismatch"));
        }
        for bin in ["agentio", "agentio-session"] {
            asset(&data, bin)?;
        }
        Ok(data)
    }
}

pub(super) fn download(url: &str) -> Result<(ureq::Body, u64)> {
    let res = client(Duration::from_secs(180), 10)
        .get(endpoint(url))
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(network)?;
    if !res.status().is_success() {
        return Err(api(format!(
            "Download failed: {}",
            res.status().canonical_reason().unwrap_or("Unknown error")
        )));
    }
    let size = res
        .headers()
        .get("content-length")
        .and_then(|s| s.to_str().ok()?.parse().ok())
        .unwrap_or_default();
    Ok((res.into_body(), size))
}
