use super::*;
use crate::services::fields::{Fields, Shape::*};
use workspace::Kind::Presentation;

const ELEMENTS: Fields = &[(
    "shape",
    Object(&[
        ("placeholder", Object(&[("type", Keep)])),
        (
            "text",
            Object(&[(
                "textElements",
                Rows(&[("textRun", Object(&[("content", Keep)]))]),
            )]),
        ),
    ]),
)];
const DECK: Fields = &[
    ("presentationId", Keep),
    ("title", Keep),
    (
        "pageSize",
        Object(&[
            ("height", Object(&[("magnitude", Keep)])),
            ("width", Object(&[("magnitude", Keep)])),
        ]),
    ),
    (
        "slides",
        Rows(&[
            ("objectId", Keep),
            ("pageElements", Rows(ELEMENTS)),
            (
                "slideProperties",
                Object(&[("notesPage", Object(&[("pageElements", Rows(ELEMENTS))]))]),
            ),
        ]),
    ),
];
fn read_id(raw: &str) -> String {
    use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
    // Do not let URL normalization move the read outside /presentations/.
    if raw
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .split('/')
        .any(|part| {
            let decoded = percent_encoding::percent_decode_str(part).decode_utf8_lossy();
            matches!(decoded.as_ref(), "." | "..")
        })
    {
        return enc(raw);
    }
    const ESC: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'<')
        .add(b'>')
        .add(b'[')
        .add(b']')
        .add(b'\\')
        .add(b'^')
        .add(b'`')
        .add(b'{')
        .add(b'|')
        .add(b'}');
    utf8_percent_encode(raw, ESC).to_string()
}

fn elements(page: &Value) -> Result<&[Value]> {
    let list = &page["pageElements"];
    if js_truthy(list) && !list.is_array() && !list.is_string() {
        return Err(Error("API_ERROR", format!("{list} is not iterable")));
    }
    Ok(items(page, "pageElements"))
}

fn content(shape: &Value) -> Result<String> {
    let mut result = String::new();
    for run in response::rows(
        &shape["text"],
        "textElements",
        "textContent.textElements",
        r#"(el) => el.textRun?.content || """#,
    )? {
        response::present(run, "el.textRun")?;
        let value = &run["textRun"]["content"];
        if js_truthy(value) {
            result.push_str(&js_label(value))
        }
    }
    Ok(result.trim_matches(js_space).into())
}

fn placeholder(page: &Value, notes: bool) -> Result<String> {
    for el in elements(page)? {
        response::present(el, "element.shape")?;
        let shape = &el["shape"];
        let kind = text(&shape["placeholder"], "type");
        let matches = if notes {
            kind == "BODY"
        } else {
            matches!(kind, "TITLE" | "CENTERED_TITLE")
        };
        if matches && js_truthy(&shape["text"]) {
            let value = content(shape)?;
            if !notes || !value.is_empty() {
                return Ok(value);
            }
        }
    }
    Ok(String::new())
}

fn titles(data: &Value) -> Result<Vec<String>> {
    response::present(data, "data.pageSize")?;
    let slides = response::rows(
        data,
        "slides",
        "data.slides",
        r#"(slide, index) => ({
        index,
        objectId: slide.objectId || "",
        title: this.extractSlideTitle(slide) || void 0
      })"#,
    )?;
    slides
        .iter()
        .map(|slide| {
            response::present(slide, "slide.objectId")?;
            placeholder(slide, false)
        })
        .collect()
}

// The SDK parses every selected slide before the CLI prints the first one.
fn read_slides(data: &Value, index: Option<&str>) -> Result<Vec<String>> {
    response::present(
        data,
        "(await this.slides.presentations.get({ presentationId })).data.slides",
    )?;
    let slides = items(data, "slides");
    let malformed = js_truthy(&data["slides"]) && !data["slides"].is_array();
    let selected = if let Some(raw) = index {
        let n = decimal_number(raw);
        if n < 0. || (!malformed && n >= slides.len() as f64) {
            let last = slides.len() as i64 - 1;
            return Err(invalid(format!(
                "Slide index {} out of range (0–{last})\nSuggestion: Use --slide 0 to {last}",
                decimal_string(n)
            )));
        }
        if n.is_nan() || malformed {
            return Err(js_missing_object(None, "slide.pageElements"));
        }
        n as usize..n as usize + 1
    } else {
        if malformed {
            return Err(response::invalid_method(
                "allSlides.map",
                "(slide, i) => this.parseSlide(slide, i)",
            ));
        }
        0..slides.len()
    };
    let mut results = Vec::new();
    for i in selected {
        let slide = &slides[i];
        response::present(slide, "slide.pageElements")?;
        let mut lines = vec![];
        for el in elements(slide)? {
            response::present(el, "element.shape")?;
            if js_truthy(&el["shape"]["text"]) {
                let line = content(&el["shape"])?;
                if !line.is_empty() {
                    lines.push(line)
                }
            }
        }
        let notes = placeholder(&slide["slideProperties"]["notesPage"], true)?;
        let mut rendered = format!(
            "\n--- Slide {} ({}) ---\n",
            i + 1,
            file_label(slide, "objectId", "")
        );
        if lines.is_empty() {
            rendered.push_str("(no text content)")
        } else {
            rendered.push_str(&lines.join("\n"))
        }
        if !notes.is_empty() {
            rendered.push_str(&format!("\n\nNotes:\n{notes}"))
        }
        results.push(rendered);
    }
    Ok(results)
}
pub(super) fn execute(ctx: &Context, api: &Client, file: &str) -> Result<()> {
    let a = ctx.args;
    if ctx.op() == "create" {
        ctx.writable("create presentation")?;
        let title = a.arg(0)?;
        let v = Presentation.request_fields(
            api,
            "POST",
            "",
            json!({"title":title}),
            "create presentation",
            SdkFields::Object(&["presentationId", "title"]),
        )?;
        workspace::check_data(&v, "create presentation", "response.data.presentationId")?;
        workspace::required(
            &v["presentationId"],
            "presentation ID",
            "create presentation",
        )?;
        Presentation.created(
            &v["presentationId"],
            file_label(&v, "title", title),
            &Value::Null,
        );
        return Ok(());
    }
    let action = if ctx.op() == "metadata" {
        "get presentation metadata"
    } else {
        "get slide content"
    };
    // The Slides SDK uses {+presentationId} for reads, but a single
    // escaped path segment for batch writes, copies and exports.
    let path = format!("/{}", read_id(file));
    let v = Presentation.request_fields(
        api,
        "GET",
        &path,
        Value::Null,
        action,
        SdkFields::Editor(DECK),
    )?;
    let failed = |Error(code, msg)| {
        if code == "INVALID_PARAMS" {
            Error(code, msg)
        } else {
            Error("API_ERROR", format!("Failed to {action}: {msg}"))
        }
    };
    let slides = items(&v, "slides");
    if ctx.op() == "metadata" {
        let titles = titles(&v).map_err(failed)?;
        workspace::required(&v["presentationId"], "presentation ID", action)?;
        let id = js_label(&v["presentationId"]);
        println!(
            "ID: {id}\nTitle: {}\nURL: https://docs.google.com/presentation/d/{id}\nSlides: {}",
            file_label(&v, "title", "Untitled"),
            slides.len()
        );
        let dim = |key: &str| {
            let magnitude = &v["pageSize"][key]["magnitude"];
            (!magnitude.is_null()).then(|| fixed_two(provider_number(magnitude) / 914400.))
        };
        if let (Some(w), Some(h)) = (dim("width"), dim("height")) {
            println!("Dimensions: {w}\" × {h}\"")
        }
        if !slides.is_empty() {
            println!("\nSlide index:")
        }
        for (i, (slide, title)) in slides.iter().zip(titles).enumerate() {
            let sep = if title.is_empty() { "" } else { " — " };
            println!("  [{i}] {}{sep}{title}", file_label(slide, "objectId", ""));
        }
    } else {
        let pages = read_slides(&v, a.get("slide")).map_err(failed)?;
        if pages.is_empty() {
            println!("No slides found")
        }
        for page in pages {
            println!("{page}")
        }
    }
    Ok(())
}
