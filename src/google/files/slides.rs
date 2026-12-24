use super::*;
fn content(el: &Value) -> String {
    items(&el["shape"]["text"], "textElements")
        .iter()
        .map(|t| text(&t["textRun"], "content"))
        .collect::<String>()
        .trim()
        .into()
}
fn placeholder<'a>(page: &'a Value, kinds: &[&str]) -> Option<&'a Value> {
    items(page, "pageElements")
        .iter()
        .find(|e| kinds.contains(&text(&e["shape"]["placeholder"], "type")))
}
pub(super) fn execute(ctx: &Context, api: &Client, path: &str) -> Result<()> {
    let a = ctx.args;
    if ctx.op() == "create" {
        let v = api.call("POST", "", json!({"title":a.arg(0)?}))?;
        created(ctx.service, text(&v, "presentationId"), text(&v, "title"));
        return Ok(());
    }
    let v = api.get(path)?;
    let slides = items(&v, "slides");
    let id = text(&v, "presentationId");
    if ctx.op() == "metadata" {
        println!(
            "ID: {id}\nTitle: {}\nURL: https://docs.google.com/presentation/d/{id}/edit\nSlides: {}",
            text(&v, "title"),
            slides.len()
        );
        let dim = |k: &str| v["pageSize"][k]["magnitude"].as_f64().map(|n| n / 914400.);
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
        let index = a
            .get("slide")
            .map(|s| {
                s.parse::<usize>()
                    .ok()
                    .filter(|n| *n < slides.len())
                    .ok_or_else(|| invalid("Slide index out of range"))
            })
            .transpose()?;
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
            if let Some(notes) = placeholder(&s["slideProperties"]["notesPage"], &["BODY"])
                .map(content)
                .filter(|s| !s.is_empty())
            {
                println!("\nNotes:\n{notes}")
            }
        }
    }
    Ok(())
}
