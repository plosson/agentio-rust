use super::*;
use workspace::Kind::Presentation;
fn content(el: &Value) -> String {
    items(&el["shape"]["text"], "textElements")
        .iter()
        .map(|t| text(&t["textRun"], "content"))
        .collect::<String>()
        .trim()
        .into()
}
fn placeholder<'a>(page: &'a Value, kinds: &[&str]) -> Option<&'a Value> {
    items(page, "pageElements").iter().find(|e| {
        e["shape"]["text"].is_object() && kinds.contains(&text(&e["shape"]["placeholder"], "type"))
    })
}
pub(super) fn execute(ctx: &Context, api: &Client, path: &str) -> Result<()> {
    let a = ctx.args;
    if ctx.op() == "create" {
        ctx.writable("create presentation")?;
        let title = a.arg(0)?;
        let v = Presentation.request(
            api,
            "POST",
            "",
            json!({"title":title}),
            "create presentation",
        )?;
        workspace::required(
            &v["presentationId"],
            "presentation ID",
            "create presentation",
        )?;
        Presentation.created(
            text(&v, "presentationId"),
            v["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(title),
            "",
        );
        return Ok(());
    }
    let action = if ctx.op() == "metadata" {
        "get presentation metadata"
    } else {
        "get slide content"
    };
    let v = Presentation.request(api, "GET", path, Value::Null, action)?;
    let slides = items(&v, "slides");
    let id = text(&v, "presentationId");
    if ctx.op() == "metadata" {
        workspace::required(&v["presentationId"], "presentation ID", action)?;
        println!(
            "ID: {id}\nTitle: {}\nURL: https://docs.google.com/presentation/d/{id}\nSlides: {}",
            v["title"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("Untitled"),
            slides.len()
        );
        let dim = |k: &str| {
            v["pageSize"][k]["magnitude"].as_f64().map(|n| {
                let inches = n / 914400.;
                // JS toFixed rounds exact halfway cases away from zero. At two
                // decimal places these are precisely the odd eighths of an inch.
                if (inches * 4.).fract().abs() == 0.5 {
                    (inches * 100.).round() / 100.
                } else {
                    inches
                }
            })
        };
        if let (Some(w), Some(h)) = (dim("width"), dim("height")) {
            println!("Dimensions: {w:.2}\" × {h:.2}\"")
        }
        if !slides.is_empty() {
            println!("\nSlide index:")
        }
        for (i, s) in slides.iter().enumerate() {
            let title = placeholder(s, &["TITLE", "CENTERED_TITLE"])
                .map(content)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" — {s}"))
                .unwrap_or_default();
            println!("  [{i}] {}{title}", text(s, "objectId"));
        }
    } else {
        let index = if let Some(raw) = a.get("slide") {
            let n = decimal(raw).ok_or_else(|| invalid("Invalid slide index"))?;
            let last = slides.len() as i64 - 1;
            if n < 0 || n > last {
                return Err(invalid(format!(
                    "Slide index {n} out of range (0–{last})\nSuggestion: Use --slide 0 to {last}"
                )));
            }
            Some(n as usize)
        } else {
            None
        };
        if slides.is_empty() {
            println!("No slides found")
        }
        for (i, s) in slides.iter().enumerate() {
            if index.is_some_and(|n| i != n) {
                continue;
            }
            println!("\n--- Slide {} ({}) ---", i + 1, text(s, "objectId"));
            let lines = items(s, "pageElements")
                .iter()
                .map(content)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            if lines.is_empty() {
                println!("(no text content)")
            } else {
                println!("{}", lines.join("\n"))
            }
            if let Some(notes) = items(&s["slideProperties"]["notesPage"], "pageElements")
                .iter()
                .filter(|el| el["shape"]["placeholder"]["type"] == "BODY")
                .map(content)
                .find(|s| !s.is_empty())
            {
                println!("\nNotes:\n{notes}")
            }
        }
    }
    Ok(())
}
