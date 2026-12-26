use super::*;
use std::io::Read;
use std::path::PathBuf;
use zeroize::Zeroizing;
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
        .filter(|s| !s.trim_matches(js_space).is_empty())
        .ok_or_else(|| invalid("--output must name a file"))?;
    let dest = paths::resolve(raw)?;
    match std::fs::symlink_metadata(&dest) {
        Ok(_) => return Err(occupied(&dest)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return Err(invalid(format!("Cannot access output: {}", dest.display()))),
    }
    Ok(dest)
}
pub(super) fn reserve(dest: &Path) -> Result<(tempfile::TempDir, tempfile::NamedTempFile)> {
    let dir = dest
        .parent()
        .ok_or_else(|| invalid("--output must name a file"))?;
    crate::attachment::stage_media(dir).map_err(|_| {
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
    pub(super) fn download<'a>(&self, s: &'a str) -> Result<Box<dyn Read + 'a>> {
        let unsupported = || api_error("Picsi returned an unsupported image address");
        if let Some((mime, data)) = s
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
        {
            if !image_type(mime) || mime != mime.to_ascii_lowercase() || data.is_empty() {
                return Err(unsupported());
            }
            let input = data.trim_end_matches('=');
            if input.is_empty()
                || data.len() - input.len() > 2
                || !input
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
            {
                return Err(unsupported());
            }
            // Picsi checks the alphabet first, then Buffer.from ignores
            // unused trailing bits and a lone final sextet.
            use base64::{
                alphabet,
                engine::general_purpose::{GeneralPurpose, NO_PAD},
            };
            const DECODER: GeneralPurpose = GeneralPurpose::new(
                &alphabet::STANDARD,
                NO_PAD.with_decode_allow_trailing_bits(true),
            );
            let end = input.len() - usize::from(input.len() % 4 == 1);
            return Ok(Box::new(base64::read::DecoderReader::new(
                &input.as_bytes()[..end],
                &DECODER,
            )));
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
        for _ in 0..=crate::services::FETCH_REDIRECT_LIMIT {
            check_url(&url)?;
            let remaining = Duration::from_secs(60)
                .checked_sub(start.elapsed())
                .ok_or_else(network)?;
            let agent = crate::services::http_agent(remaining);
            let r = agent.get(url.as_str()).call().map_err(|_| network())?;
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
            return Ok(Box::new(r.into_body().into_reader()));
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
        let mut source = self.download(output)?;
        let failed = || {
            api_error(&format!(
                "Could not save the swapped image to {}{RECOVER}",
                dest.display()
            ))
        };
        // The preflight reservation remains private until EOF. Keep read
        // and write failures distinct so a disk error carries recovery advice.
        let mut buffer = Zeroizing::new([0u8; 32 * 1024]);
        let mut empty = true;
        loop {
            let count = match source.read(&mut *buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(crate::services::response_read_error(
                        e.into(),
                        "Picsi image",
                    ));
                }
            };
            file.write_all(&buffer[..count]).map_err(|_| failed())?;
            empty = false;
        }
        if empty {
            return Err(api_error("Picsi returned an empty image"));
        }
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
