//! Cover metadata and uploads use the Spotify API. Image downloads go to
//! the URL supplied by the catalog, without API headers or credentials.
use super::*;
use std::io::{ErrorKind, Read, Seek};

fn file_error(file: &str, err: std::io::Error, reading: bool) -> Error {
    let detail = match err.kind() {
        ErrorKind::NotFound => "ENOENT: no such file or directory",
        ErrorKind::PermissionDenied => "EACCES: permission denied",
        ErrorKind::NotADirectory => "ENOTDIR: not a directory",
        ErrorKind::IsADirectory if reading => {
            return Error(
                "UNKNOWN_ERROR",
                "EISDIR: illegal operation on a directory, read".into(),
            );
        }
        ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory",
        _ => return Error("UNKNOWN_ERROR", err.to_string()),
    };
    Error("UNKNOWN_ERROR", format!("{detail}, open '{file}'"))
}

fn download(url: &str, file: &str) -> Result<()> {
    if url.is_empty() {
        return Err(Error("NOT_FOUND", "Playlist has no cover image".into()));
    }
    let endpoint = url::Url::parse(url)
        .ok()
        .filter(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none()
        })
        .ok_or_else(|| invalid("Invalid cover URL"))?;
    let mut response = services::follow_redirects(
        "GET",
        endpoint.as_str(),
        std::time::Duration::from_secs(60),
        services::FETCH_REDIRECT_LIMIT,
        |_, url, _, remaining| {
            services::http_agent(remaining)
                .get(url)
                .call()
                .map_err(|e| {
                    Error(
                        "UNKNOWN_ERROR",
                        services::fetch_reason(url, e)
                            .unwrap_or_else(|| "Cannot download cover".into()),
                    )
                })
        },
    )
    .map_err(|Error(_, detail)| Error("UNKNOWN_ERROR", detail))?;
    // Bun writes the fetched bytes, including response bodies with a non-2xx
    // status. Finish the transfer before touching an existing destination.
    let mut spool = tempfile::tempfile()?;
    let size = std::io::copy(&mut response.body_mut().as_reader(), &mut spool)
        .map_err(|e| services::body_disconnect(&e).unwrap_or_else(|| e.into()))?;
    spool.rewind()?;
    let mut dest = std::fs::File::create(file).map_err(|e| file_error(file, e, false))?;
    std::io::copy(&mut spool, &mut dest)?;
    eprintln!("Wrote {file} ({size} bytes)");
    Ok(())
}

pub(super) fn run(ctx: &Context, api: &Api, path: &str, uri: &str) -> Result<()> {
    let route = format!("{path}/images");
    let a = ctx.args;
    if let Some(file) = a.get("set").filter(|s| !s.is_empty()) {
        writable(ctx)?;
        const MAX: u64 = 256 * 1024;
        let mut bytes = vec![];
        std::fs::File::open(file)
            .and_then(|f| f.take(MAX + 1).read_to_end(&mut bytes))
            .map_err(|e| file_error(file, e, true))?;
        if bytes.len() as u64 > MAX {
            return Err(invalid("Cover JPEG must be at most 256 KB"));
        }
        api.call("COVER", &route, STANDARD.encode(bytes).into())?;
        println!("Cover updated for {uri}");
        return Ok(());
    }
    let images = api.get(&route)?;
    if let Some(file) = a.get("output").filter(|s| !s.is_empty()) {
        return download(text(&images[0], "url"), file);
    }
    let rows = match &images {
        Value::Array(rows) => rows,
        // JavaScript iterates strings by code point. Each character lacks all three fields.
        Value::String(s) => {
            for _ in s.chars() {
                println!("?x?  undefined");
            }
            return Ok(());
        }
        other => {
            let kind = match other {
                Value::Number(_) => "number".to_owned(),
                Value::Object(_) => "{}".to_owned(),
                _ => js_label(other),
            };
            return Err(Error("UNKNOWN_ERROR", format!("{kind} is not iterable")));
        }
    };
    for img in rows {
        decode::required(Some(img), "img.width")?;
        let dimension = |k: &str| {
            if img[k].is_null() {
                "?".to_owned()
            } else {
                js_label(&img[k])
            }
        };
        println!(
            "{}x{}  {}",
            dimension("width"),
            dimension("height"),
            js_field(img, "url")
        );
    }
    Ok(())
}
