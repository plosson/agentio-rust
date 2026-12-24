//! Render the HTML inside Slack's canvas, preserving the constructs accepted
//! by canvases.edit and reporting each lossy conversion once.
use crate::cli::{Error, Result};
use scraper::{ElementRef as Element, Html, Selector};

fn class(el: Element<'_>, name: &str) -> bool {
    el.value().classes().any(|c| c == name)
}
fn plain(el: Element<'_>) -> String {
    el.text().collect()
}
fn slack_id(id: &str, prefixes: &str) -> bool {
    id.len() > 1
        && id.starts_with(|c| prefixes.contains(c))
        && id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
fn block(s: &str) -> String {
    if s.trim().is_empty() {
        String::new()
    } else {
        format!("\n\n{}\n\n", s.trim_matches('\n'))
    }
}
fn code(el: Element<'_>) -> String {
    let mut raw = String::new();
    for child in el.descendants() {
        if let Some(t) = child.value().as_text() {
            raw.push_str(t)
        } else if child.value().as_element().is_some_and(|e| e.name() == "br") {
            raw.push('\n')
        }
    }
    let body = raw
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    block(&format!("```\n{}\n```", body.trim_matches('\n')))
}
fn escaped(text: &str) -> String {
    if text.contains('\u{200b}') && text.chars().all(|c| c.is_whitespace() || c == '\u{200b}') {
        return String::new();
    }
    let mut out = String::new();
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r') {
            if !out.ends_with(' ') {
                out.push(' ')
            }
            continue;
        }
        if matches!(c, '\\' | '*' | '_' | '[' | ']' | '\x60')
            || (out.is_empty() && matches!(c, '-' | '+' | '#' | '>'))
        {
            out.push('\\')
        }
        out.push(c)
    }
    out
}
#[derive(Default)]
struct Renderer {
    losses: Vec<String>,
}
impl Renderer {
    fn warn(&mut self, what: impl Into<String>) {
        let s = what.into();
        if !self.losses.contains(&s) {
            self.losses.push(s)
        }
    }
    fn children(&mut self, el: Element<'_>, skip: Option<Element<'_>>) -> String {
        let mut out = String::new();
        for n in el.children() {
            let s = if let Some(t) = n.value().as_text() {
                escaped(t)
            } else if let Some(child) = Element::wrap(n) {
                if Some(child) == skip {
                    continue;
                }
                self.render(child)
            } else {
                continue;
            };
            if s.starts_with("\n\n") {
                out.truncate(out.trim_end_matches([' ', '\n']).len());
            }
            if out.ends_with([' ', '\n']) || out.is_empty() {
                out.push_str(s.trim_start_matches(' '))
            } else {
                out.push_str(&s)
            }
        }
        out
    }
    fn inline(&mut self, el: Element<'_>) -> String {
        self.children(el, None)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn list(&mut self, el: Element<'_>, style: &str, depth: usize, lines: &mut Vec<String>) {
        let mut n = 0;
        for child in el.child_elements() {
            match child.value().name() {
                "ul" | "ol" => self.list(child, style, depth + 1, lines),
                "li" => {
                    n += 1;
                    let mark = match style {
                        "6" => format!("{n}."),
                        "7" if class(child, "checked") => "- [x]".into(),
                        "7" => "- [ ]".into(),
                        _ => "-".into(),
                    };
                    let indent = " ".repeat(depth * if style == "6" { 3 } else { 2 });
                    lines.push(format!("{indent}{mark} {}", self.inline(child)));
                }
                _ => (),
            }
        }
    }
    fn table(&mut self, el: Element<'_>) -> String {
        let mut rows: Vec<Vec<String>> = el
            .select(&Selector::parse("tr").unwrap())
            .map(|r| {
                r.child_elements()
                    .filter(|c| matches!(c.value().name(), "td" | "th"))
                    .map(|c| self.inline(c).replace('|', "\\|"))
                    .collect()
            })
            .collect();
        let Some(width) = rows.iter().map(Vec::len).max() else {
            return String::new();
        };
        self.warn("table header row");
        rows.insert(1, vec!["---".into(); width]);
        block(
            &rows
                .into_iter()
                .map(|mut row| {
                    row.resize(width, String::new());
                    format!("| {} |", row.join(" | "))
                })
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
    fn control(&mut self, el: Element<'_>) -> String {
        if let Some(alt) = el
            .select(&Selector::parse("img").unwrap())
            .next()
            .and_then(|e| e.attr("alt"))
            .filter(|a| !a.is_empty())
        {
            return format!(":{alt}:");
        }
        let value = plain(el);
        let s = value.trim();
        if s.strip_prefix(['@', '#'])
            .is_some_and(|id| slack_id(id, "UWCG"))
        {
            if s.starts_with('@')
                && el
                    .parent()
                    .and_then(Element::wrap)
                    .is_some_and(|p| plain(p).trim() == s)
            {
                self.warn("mention alone on its line (shown as a profile card)")
            }
            return format!("![]({s})");
        }
        self.warn("special element");
        s.into()
    }
    fn render(&mut self, el: Element<'_>) -> String {
        let tag = el.value().name();
        match tag {
            "br" => return "  \n".into(),
            "hr" => return block("---"),
            "control" => return self.control(el),
            "table" => return self.table(el),
            "p" | "pre" if class(el, "prettyprint") => return code(el),
            "p" if class(el, "embedded-file") => {
                let raw = plain(el);
                if let Some((id, url)) = raw
                    .split_once("File ID: sf:")
                    .and_then(|(_, s)| s.split_once(", File URL: "))
                    && slack_id(id, "F")
                    && let Some(href) = url.split_whitespace().next()
                {
                    self.warn(format!("embedded file {id}"));
                    return block(&format!("[{id}]({href})"));
                }
                self.warn("embedded file");
                return String::new();
            }
            "img" => {
                let alt = el.attr("alt").unwrap_or("");
                if let Some(id) = alt
                    .strip_prefix("_SLACK_FILE_ALT_PLACEHOLDER_")
                    .filter(|s| slack_id(s, "F"))
                {
                    self.warn(format!("embedded file {id}"));
                    return String::new();
                }
                return el
                    .attr("src")
                    .map(|url| format!("![{alt}]({url})"))
                    .unwrap_or_default();
            }
            "div"
                if let Some(style) = el.attr("data-section-style")
                    && el
                        .child_elements()
                        .any(|c| matches!(c.value().name(), "ul" | "ol")) =>
            {
                if !matches!(style, "5" | "6" | "7") {
                    self.warn(format!("list style {style}"))
                }
                let mut lines = vec![];
                for child in el
                    .child_elements()
                    .filter(|e| matches!(e.value().name(), "ol" | "ul"))
                {
                    self.list(child, style, 0, &mut lines);
                }
                return block(&lines.join("\n"));
            }
            "code" => return format!("\x60{}\x60", plain(el)),
            "script" | "style" => return String::new(),
            _ => (),
        }
        let s = self.children(el, None);
        let body = s.trim();
        let wrap = |marker: &str| format!("{marker}{body}{marker}");
        match tag {
            "div" | "p" | "pre" => {
                if class(el, "flexbox") {
                    self.warn("layout columns")
                }
                block(&s)
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => block(&format!(
                "{} {body}",
                "#".repeat((tag.as_bytes()[1] - b'0') as usize)
            )),
            "blockquote" => block(
                &body
                    .lines()
                    .map(|line| format!("> {line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            "del" | "s" | "strike" => wrap("~~"),
            "strong" | "b" => wrap("**"),
            "em" | "i" => wrap("*"),
            "lnk" | "a" => {
                if let Some(url) = el.attr("href").filter(|s| !s.is_empty()) {
                    format!("[{s}]({url})")
                } else {
                    s
                }
            }
            "span" => s,
            "u" => {
                self.warn("underline");
                s
            }
            _ => {
                self.warn(format!("<{tag}> element"));
                s
            }
        }
    }
}
pub(super) fn markdown(html: &str, title: &str) -> Result<(String, Vec<String>)> {
    let doc = Html::parse_document(html);
    let root = doc
        .select(&Selector::parse(".quip-canvas-content").unwrap())
        .next()
        .ok_or_else(|| Error("API_ERROR", "Slack sent a page that is not a canvas".into()))?;
    // Check depth iteratively before recursing through remote HTML.
    if root
        .descendants()
        .any(|node| node.ancestors().nth(128).is_some())
    {
        return Err(Error(
            "API_ERROR",
            "Slack canvas is too deeply nested".into(),
        ));
    }
    let skip = root.child_elements().next().filter(|e| {
        !title.trim().is_empty() && e.value().name() == "h1" && plain(*e).trim() == title.trim()
    });
    let mut renderer = Renderer::default();
    let content = renderer.children(root, skip);
    Ok((content.trim_matches('\n').to_owned(), renderer.losses))
}

#[test]
fn rejects_login_page() {
    assert_eq!(
        markdown(
            "<script>var c='quip-canvas-content'</script><h1>Sign in</h1>",
            ""
        )
        .unwrap_err()
        .0,
        "API_ERROR"
    );
}

#[test]
#[ignore = "uses the pinned Bun source in the Docker comparison image"]
fn compare_bun() {
    use serde_json::{Value, json};
    let output = std::process::Command::new("bun")
        .arg("tests/slack-canvas.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(cases.len() >= 12);
    for c in cases {
        let (md, warnings) = markdown(
            c["html"].as_str().unwrap(),
            c["title"].as_str().unwrap_or(""),
        )
        .unwrap();
        assert_eq!(json!({"markdown":md,"unconverted":warnings}), c["expected"]);
    }
}
