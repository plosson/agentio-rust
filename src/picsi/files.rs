use super::*;
use std::io::Read;
use std::path::{Component, PathBuf};
const MAX_INPUT: u64 = 30 * 1024 * 1024;
const RECOVER: &str = "\nSuggestion: The swap completed; check Picsi before submitting it again";

fn occupied(path: &Path) -> Error {
    invalid(format!(
        "Output already exists: {}\nSuggestion: Choose a new file name",
        path.display()
    ))
}
pub(super) fn destination(a: &Args) -> Result<PathBuf> {
    let raw = a
        .get("output")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("--output must name a file"))?;
    let mut dest = PathBuf::new();
    for part in std::path::absolute(raw)?.components() {
        match part {
            Component::ParentDir => {
                dest.pop();
            }
            Component::CurDir => (),
            _ => dest.push(part),
        }
    }
    match std::fs::symlink_metadata(&dest) {
        Ok(_) => return Err(occupied(&dest)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(invalid(format!("Cannot access output: {}", dest.display()))),
    }
    Ok(dest)
}
pub(super) fn reserve(dest: &Path) -> Result<tempfile::NamedTempFile> {
    let dir = dest
        .parent()
        .ok_or_else(|| invalid("--output must name a file"))?;
    tempfile::NamedTempFile::new_in(dir).map_err(|_| {
        invalid(format!(
            "Output folder is missing or not writable: {}",
            dir.display()
        ))
    })
}
pub(super) fn append_image(
    form: &mut Vec<u8>,
    boundary: &str,
    field: &str,
    raw: &str,
) -> Result<()> {
    let path = Path::new(raw);
    let mime = match path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => {
            return Err(invalid(
                "Picsi image swaps take JPG, PNG or WebP files\nSuggestion: Use a local image file; GIF and video swaps are not supported by this command",
            ));
        }
    };
    let unreadable = || {
        invalid(format!(
            "Cannot read image: {raw}\nSuggestion: Use a non-empty image file of at most 30 MB"
        ))
    };
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(unreadable)?
        .replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A");
    let info = path.metadata().map_err(|_| unreadable())?;
    if !info.is_file() || !(1..=MAX_INPUT).contains(&info.len()) {
        return Err(unreadable());
    }
    write!(
        form,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
    )?;
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let size = file
        .take(MAX_INPUT + 1)
        .read_to_end(form)
        .map_err(|_| unreadable())?;
    if !(1..=MAX_INPUT).contains(&(size as u64)) {
        return Err(unreadable());
    }
    form.extend(b"\r\n");
    Ok(())
}
fn image_type(mime: &str) -> bool {
    matches!(
        mime.to_ascii_lowercase().as_str(),
        "image/jpeg" | "image/jpg" | "image/png" | "image/webp"
    )
}
fn api_error(msg: &str) -> Error {
    Error("API_ERROR", msg.into())
}
fn check_url(url: &url::Url) -> Result<()> {
    let local = url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    if !(url.scheme() == "https" || local) || !url.username().is_empty() || url.password().is_some()
    {
        return Err(api_error("Picsi returned an unsupported image address"));
    }
    Ok(())
}
impl Client<'_> {
    pub(super) fn download(&self, s: &str) -> Result<Vec<u8>> {
        let unsupported = || api_error("Picsi returned an unsupported image address");
        if let Some((mime, data)) = s
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
        {
            if !image_type(mime) || mime != mime.to_ascii_lowercase() || data.is_empty() {
                return Err(unsupported());
            }
            let input = data.trim_end_matches('=');
            if input.is_empty() || data.len() - input.len() > 2 {
                return Err(unsupported());
            }
            return base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(input)
                .map_err(|_| unsupported());
        }
        let mut url =
            url::Url::parse(s).map_err(|_| api_error("Picsi returned an invalid image address"))?;
        let network = || {
            Error(
                "NETWORK_ERROR",
                format!("Could not download the swapped image{RECOVER}"),
            )
        };
        let start = Instant::now();
        // Download independently of the authenticated API. Validate each redirect
        // before following it and never attach session or processing credentials.
        for _ in 0..=20 {
            check_url(&url)?;
            let remaining = Duration::from_secs(60)
                .checked_sub(start.elapsed())
                .ok_or_else(network)?;
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(remaining))
                .http_status_as_error(false)
                .build()
                .into();
            let mut r = agent.get(url.as_str()).call().map_err(|_| network())?;
            let status = r.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = r.headers().get("location")
            {
                url = url
                    .join(location.to_str().map_err(|_| network())?)
                    .map_err(|_| network())?;
                continue;
            }
            if !r.status().is_success() {
                return Err(api_error(&format!(
                    "Could not download the swapped image (HTTP {status}){RECOVER}"
                )));
            }
            if !r
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.split(';').next())
                .is_some_and(image_type)
            {
                return Err(api_error(
                    "Picsi returned a download that is not a supported image",
                ));
            }
            return r
                .body_mut()
                .with_config()
                .limit(64 * 1024 * 1024)
                .read_to_vec()
                .map_err(|_| network());
        }
        Err(network())
    }
    pub(super) fn save(
        &self,
        a: &Args,
        output: &str,
        mut file: tempfile::NamedTempFile,
    ) -> Result<PathBuf> {
        let dest = destination(a)?;
        let bytes = self.download(output)?;
        if bytes.is_empty() {
            return Err(api_error("Picsi returned an empty image"));
        }
        let failed = || {
            api_error(&format!(
                "Could not save the swapped image to {}{RECOVER}",
                dest.display()
            ))
        };
        file.write_all(&bytes).map_err(|_| failed())?;
        file.persist_noclobber(&dest).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                occupied(&dest)
            } else {
                failed()
            }
        })?;
        Ok(dest)
    }
}
