//! Cover metadata and uploads use the Spotify API. Image downloads go to
//! the URL supplied by the catalog, without API headers or credentials.
use super::*;
use std::io::Read;

fn download(url: &str, file: &str) -> Result<()> {
    let endpoint = url::Url::parse(url)
        .ok()
        .filter(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none()
        })
        .ok_or_else(|| Error("UNKNOWN_ERROR", "fetch() URL is invalid".into()))?;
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
    let size = crate::attachment::write_download(
        std::path::Path::new(file),
        response.body_mut().as_reader(),
    )?;
    eprintln!("Wrote {file} ({size} bytes)");
    Ok(())
}

pub(super) fn run(ctx: &Context, api: &Api, source: &JsonDocument, playlist: &Value) -> Result<()> {
    let route = || collections::playlist_path(source, playlist).map(|path| format!("{path}/images"));
    let a = ctx.args;
    if let Some(file) = a.get("set").filter(|s| !s.is_empty()) {
        writable(ctx)?;
        const MAX: u64 = 256 * 1024;
        let mut bytes = vec![];
        std::fs::File::open(file)
            .and_then(|f| f.take(MAX + 1).read_to_end(&mut bytes))
            .map_err(|e| paths::read_error(file.as_ref(), e))?;
        if bytes.len() as u64 > MAX {
            return Err(invalid("Cover JPEG must be at most 256 KB"));
        }
        api.call("COVER", &route()?, STANDARD.encode(bytes).into())?;
        check_interpolation(&playlist["uri"])?;
        println!("Cover updated for {}", source.display(&js_field(playlist, "uri")));
        return Ok(());
    }
    let doc = api.document(&route()?)?;
    let images = &doc.value;
    if let Some(file) = a.get("output").filter(|s| !s.is_empty()) {
        // JavaScript images[0] also reads the property "0" on an object.
        // Only the first entry can supply the download URL.
        let first = images.get(0).or_else(|| images.get("0"));
        let url = first
            .and_then(|image| image.get("url"))
            .unwrap_or(&Value::Null);
        if !js_truthy(url) {
            return Err(Error("NOT_FOUND", "Playlist has no cover image".into()));
        }
        // Bun checks the first image before fetch converts its URL to a string.
        check_interpolation(url)?;
        return download(&doc.display(&js_label(url)), file);
    }
    let rows = match images {
        Value::Array(rows) => rows,
        // JavaScript iterates strings by code point. Each character lacks all three fields.
        Value::String(s) => {
            for _ in doc.display(s).chars() {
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
        // Template interpolation can fail on a single row after earlier
        // covers have already been printed.
        for key in ["width", "height", "url"] {
            check_interpolation(&img[key])?;
        }
        let dimension = |k: &str| {
            if img[k].is_null() {
                "?".to_owned()
            } else {
                js_label(&img[k])
            }
        };
        println!(
            "{}x{}  {}",
            doc.display(&dimension("width")),
            doc.display(&dimension("height")),
            doc.display(&js_field(img, "url"))
        );
    }
    Ok(())
}
