// Adapt CommonMark events to the HTML emitted by the Notes plugin's marked renderer.
use super::links::{autolink, href};
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd, html};

// Ordinary Markdown preserves references. Code spans and blocks escape them literally.
fn entity(tail: &str) -> bool {
    if let Some(number) = tail.strip_prefix('#') {
        let hex = number.starts_with(['x', 'X']);
        let digits = if hex { &number[1..] } else { number };
        let n = digits
            .bytes()
            .take_while(|b| {
                if hex {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count();
        return (1..=if hex { 6 } else { 7 }).contains(&n) && digits[n..].starts_with(';');
    }
    let n = tail
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    n > 0 && tail[n..].starts_with(';')
}

pub(super) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '&' if !entity(&s[i + 1..]) => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn escape_code(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn title_attr(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!(" title=\"{}\"", escape(s))
    }
}
#[derive(Default)]
struct Table {
    align: Vec<Alignment>,
    header: bool,
    column: usize,
    body: bool,
}
impl Table {
    fn cell(&mut self) -> String {
        let tag = if self.header { "th" } else { "td" };
        let align = match self.align.get(self.column) {
            Some(Alignment::Left) => " align=\"left\"",
            Some(Alignment::Right) => " align=\"right\"",
            Some(Alignment::Center) => " align=\"center\"",
            _ => "",
        };
        self.column += 1;
        format!("<{tag}{align}>")
    }
}

pub(super) fn render(input: &str) -> String {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut table = Table::default();
    let mut output = String::new();
    let mut inside_link = false;
    let mut raw = false;
    let mut code = None::<String>;
    let mut image = None;
    let mut item_depth = 0usize;
    let mut parser = Parser::new_ext(input, opts).into_offset_iter().peekable();
    // CommonMark can split one URL into several text events at punctuation.
    let events = std::iter::from_fn(|| {
        let (event, range) = parser.next()?;
        match event {
            Event::Text(s) => {
                let mut text = String::new();
                let mut append = |piece: &str, range: std::ops::Range<usize>| {
                    let source = &input[range];
                    text.push_str(
                        if source.strip_prefix('&').is_some_and(entity) && source.ends_with(';') {
                            source
                        } else {
                            piece
                        },
                    );
                };
                append(&s, range);
                while let Some((Event::Text(piece), span)) =
                    parser.next_if(|(e, _)| matches!(e, Event::Text(_)))
                {
                    append(&piece, span);
                }
                Some(Event::Text(text.into()))
            }
            Event::Html(s) if matches!(parser.peek(), Some((Event::End(TagEnd::HtmlBlock), _))) => {
                Some(Event::Html(s.trim_end_matches('\n').to_string().into()))
            }
            _ => Some(event),
        }
    })
    .map(|event| {
        if let Some((src, title, alt)) = &mut image {
            let alt: &mut String = alt;
            match &event {
                Event::End(TagEnd::Image) => {
                    let tag = format!("<img src=\"{src}\" alt=\"{}\"{title}>", escape(alt));
                    image = None;
                    return Event::InlineHtml(tag.into());
                }
                Event::Text(s) | Event::Code(s) => alt.push_str(s),
                Event::HardBreak | Event::SoftBreak => alt.push(' '),
                _ => (),
            }
            return Event::InlineHtml("".into());
        }
        let fragment = match event {
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                image = Some((href(&dest_url), title_attr(&title), String::new()));
                String::new()
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                inside_link = true;
                let prefix = if link_type == pulldown_cmark::LinkType::Email {
                    "mailto:"
                } else {
                    ""
                };
                format!(
                    "<a href=\"{prefix}{}\"{}>",
                    href(&dest_url),
                    title_attr(&title)
                )
            }
            Event::End(TagEnd::Link) => {
                inside_link = false;
                "</a>".into()
            }
            Event::Start(Tag::BlockQuote(_)) => "<blockquote>\n".into(),
            Event::Start(Tag::Heading { level, .. }) => format!("<{level}>"),
            Event::Start(Tag::Paragraph) => "<p>".into(),
            Event::Start(Tag::Item) => {
                item_depth += 1;
                return event;
            }
            Event::End(TagEnd::Item) => {
                item_depth -= 1;
                return event;
            }
            Event::Start(Tag::List(start)) if item_depth > 0 => match start {
                None => "<ul>\n".into(),
                Some(1) => "<ol>\n".into(),
                Some(n) => format!("<ol start=\"{n}\">\n"),
            },
            Event::Start(Tag::Table(align)) => {
                table = Table {
                    align,
                    ..Table::default()
                };
                "<table>\n".into()
            }
            Event::Start(Tag::TableHead) => {
                table.header = true;
                "<thead>\n<tr>\n".into()
            }
            Event::End(TagEnd::TableHead) => {
                table.header = false;
                "</tr>\n</thead>\n".into()
            }
            Event::Start(Tag::TableRow) => {
                table.column = 0;
                if table.body {
                    "<tr>\n".into()
                } else {
                    table.body = true;
                    "<tbody><tr>\n".into()
                }
            }
            Event::End(TagEnd::TableRow) => "</tr>\n".into(),
            Event::Start(Tag::TableCell) => table.cell(),
            Event::End(TagEnd::TableCell) => {
                if table.header {
                    "</th>\n".into()
                } else {
                    "</td>\n".into()
                }
            }
            Event::End(TagEnd::Table) => {
                if table.body {
                    "</tbody></table>\n".into()
                } else {
                    "</table>\n".into()
                }
            }
            Event::TaskListMarker(checked) => {
                let attr = if checked { " checked=\"\"" } else { "" };
                format!("<input{attr} disabled=\"\" type=\"checkbox\"> ")
            }
            Event::HardBreak => "<br>".into(),
            Event::Rule => "<hr>\n".into(),
            Event::Start(Tag::CodeBlock(kind)) => {
                code = Some(String::new());
                let language = match &kind {
                    pulldown_cmark::CodeBlockKind::Fenced(info) => info.split_whitespace().next(),
                    _ => None,
                };
                match language {
                    Some(lang) => format!("<pre><code class=\"language-{}\">", escape_code(lang)),
                    None => "<pre><code>".into(),
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                let mut body = code.take().unwrap();
                if body.ends_with("\n\n") {
                    body.pop();
                }
                if !body.ends_with('\n') {
                    body.push('\n');
                }
                format!("{}</code></pre>\n", escape_code(&body))
            }
            Event::InlineHtml(ref tag) => {
                let lower = tag.to_ascii_lowercase();
                let name = lower
                    .trim_start_matches('<')
                    .trim_start_matches('/')
                    .split([' ', '>', '\t', '\n'])
                    .next()
                    .unwrap_or("");
                match name {
                    "a" => inside_link = !lower.starts_with("</"),
                    "pre" | "code" | "kbd" | "script" => raw = !lower.starts_with("</"),
                    _ => {}
                }
                return event;
            }
            Event::Text(s) if code.is_some() => {
                code.as_mut().unwrap().push_str(&s);
                String::new()
            }
            Event::Text(s) if inside_link => escape(&s),
            Event::Text(s) => autolink(&s, raw),
            Event::Code(s) => format!("<code>{}</code>", escape_code(&s)),
            _ => return event,
        };
        Event::InlineHtml(fragment.into())
    });
    html::push_html(&mut output, events);
    output.trim().to_owned()
}

#[test]
#[ignore = "requires Bun and the Notes reference plugin in Docker"]
fn compare_bun_notes_markdown() {
    assert!(std::path::Path::new("/.dockerenv").exists());
    let result = std::process::Command::new("bun")
        .arg("tests/notes-markdown.ts")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let cases: Vec<(String, String)> = serde_json::from_slice(&result.stdout).unwrap();
    let mut failures = 0;
    for (input, expected) in &cases {
        let actual = render(input);
        if &actual != expected {
            eprintln!("{input:?} expected {expected:?} got {actual:?}");
            failures += 1;
        }
    }
    assert_eq!(failures, 0, "{} Notes Markdown cases", cases.len());
    println!("Matched {} Notes Markdown cases", cases.len());
}
