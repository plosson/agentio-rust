use super::*;
use crate::services;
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

enum Resource<'a> {
    Metadata(Option<&'a str>),
    Manifest,
    Binary,
}

// Metadata supplies the trusted checksums, so it must stay on the API
// origin even for anonymous requests. Binary downloads can move to a CDN
// and never carry credentials. Each chain shares one transfer deadline.
fn get(
    url: &str,
    timeout: Duration,
    resource: Resource<'_>,
) -> Result<ureq::http::Response<ureq::Body>> {
    let agent = services::update_agent(timeout);
    let initial = endpoint(url);
    services::follow_redirects(
        "GET",
        &initial,
        timeout,
        services::FETCH_REDIRECT_LIMIT,
        |_, target, same_origin, remaining| {
            // The manifest supplies both trusted digests. Only the exact
            // release URL and GitHub's HTTPS release CDN may serve it.
            if matches!(resource, Resource::Manifest)
                && target != initial
                && !target.starts_with("https://release-assets.githubusercontent.com/")
            {
                return Err(api("Unexpected release checksum redirect"));
            }
            let mut request = agent
                .get(target)
                .config()
                .timeout_global(Some(remaining))
                .build()
                .header("User-Agent", USER_AGENT);
            if let Resource::Metadata(token) = resource {
                if !same_origin {
                    return Err(api("Unexpected release metadata redirect"));
                }
                request = request.header("Accept", "application/vnd.github.v3+json");
                if let Some(token) = token {
                    request = request.header("Authorization", format!("Bearer {token}"));
                }
            }
            request.call().map_err(|e| network(target, e))
        },
    )
}

fn network(url: &str, error: ureq::Error) -> Error {
    let reason = services::fetch_reason(url, error).unwrap_or_else(|| "Request failed".into());
    Error(
        "NETWORK_ERROR",
        format!(
            "Could not reach GitHub: {reason}\nSuggestion: Check your network connection and try again"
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
    let res = services::update_agent(timeout)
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
    let token = ["GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .find_map(|k| env::var(k).ok().filter(|s| !s.is_empty()));
    let mut res = get(
        &format!("{API}/{path}"),
        timeout,
        Resource::Metadata(token.as_deref()),
    )?;
    if matches!(res.status().as_u16(), 204 | 205) {
        return Err(Error(
            "UNKNOWN_ERROR",
            "Unexpected end of JSON input".into(),
        ));
    }
    if res.status().is_success() {
        // Finish the transfer before accepting a tag, even when the bytes
        // received before a disconnect already form a valid JSON document.
        let bytes = services::response_bytes(res.body_mut(), 10 * 1024 * 1024, "GitHub release")?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        let raw = services::fetch_text(&bytes);
        // Release notes and uploader metadata are unrelated to the update.
        // Validate the entire document but decode only the fields used for
        // version checks and verification of the two executable assets.
        use services::fields::Shape::{Keep, Object, Rows};
        const ASSETS: services::fields::Shape = Rows(&[
            ("name", Keep),
            ("browser_download_url", Keep),
            ("digest", Keep),
        ]);
        let release = Object(&[("tag_name", Keep), ("assets", ASSETS)]);
        return release
            .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
            .map_err(|err| {
                let message = if token.as_deref().is_some_and(|t| raw.contains(t)) {
                    "Invalid JSON response".into()
                } else {
                    services::json_parse_error(&raw, &err)
                };
                Error("UNKNOWN_ERROR", message)
            });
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

// Bun can install using the public release redirect when API quota is
// exhausted. Use the same per-platform checksum file as scripts/install.sh
// and pass the result through the normal paired asset validation.
fn manifest_assets(tag: &str, rate_error: Error) -> Result<Value> {
    let platform = platform()?;
    let base = format!("{WEB}/download/{tag}");
    let mut res = get(
        &format!("{base}/SHA256SUMS-{platform}"),
        Duration::from_secs(30),
        Resource::Manifest,
    )?;
    if res.status() != 200 {
        return Err(rate_error);
    }
    let bytes = services::response_bytes(res.body_mut(), 16 * 1024, "Release checksums")?;
    let invalid = || api("Invalid release checksum manifest");
    let manifest = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let mut assets = Vec::new();
    for bin in ["agentio", "agentio-session"] {
        let name = format!("{bin}-{platform}");
        let mut digests = manifest.lines().filter_map(|line| {
            let (digest, file) = line.split_once("  ")?;
            (file == name).then_some(digest)
        });
        let digest = digests.next().ok_or_else(invalid)?;
        if digests.next().is_some() {
            return Err(invalid());
        }
        assets.push(json!({
            "name": name,
            "browser_download_url": format!("{base}/{name}"),
            "digest": format!("sha256:{digest}"),
        }));
    }
    Ok(json!({"tag_name": tag, "assets": assets}))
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
        if data.is_null() {
            return Err(js_missing_object(Some(&data), "release.tag_name"));
        }
        let tag = match data.get("tag_name") {
            Some(Value::String(tag)) => tag.clone(),
            missing @ (None | Some(Value::Null)) => return Err(js_missing_object(missing, "release.tag.replace")),
            _ => return Err(Error("UNKNOWN_ERROR", r#"release.tag.replace is not a function. (In 'release.tag.replace(/^v/, "")', 'release.tag.replace' is undefined)"#.into())),
        };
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
            None => match metadata(&format!("tags/{}", self.tag), Duration::from_secs(30)) {
                Err(e @ Error("RATE_LIMITED", _)) => manifest_assets(&self.tag, e)?,
                result => result?,
            },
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
    let res = get(url, Duration::from_secs(180), Resource::Binary)?;
    if !res.status().is_success() {
        return Err(api(format!(
            "Download failed: {}",
            res.status().canonical_reason().unwrap_or("Unknown error")
        )));
    }
    let size = res
        .headers()
        .get("content-length")
        .filter(|_| !res.headers().contains_key("content-encoding"))
        .and_then(|s| s.to_str().ok()?.parse().ok())
        .unwrap_or_default();
    Ok((res.into_body(), size))
}
