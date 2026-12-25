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

// CommonMark decodes entities in link destinations and titles, while
// Marked preserves them. Escape the ampersand only in those source ranges.
// This leaves code spans and literal HTML untouched.
fn preserve_link_entities(input: &str, opts: Options) -> std::borrow::Cow<'_, str> {
    if !input.contains('&') || !input.contains(';') || !input.contains(']') {
        return input.into();
    }
    let parser = Parser::new_ext(input, opts);
    let mut ranges: Vec<_> = parser
        .reference_definitions()
        .iter()
        .filter_map(|(_, link)| {
            let start = input[link.span.clone()].find("]:")?;
            Some(link.span.start + start + 2..link.span.end)
        })
        .collect();
    for (event, span) in parser.into_offset_iter() {
        if let Event::Start(
            Tag::Link {
                link_type: pulldown_cmark::LinkType::Inline,
                ..
            }
            | Tag::Image {
                link_type: pulldown_cmark::LinkType::Inline,
                ..
            },
        ) = event
            && let Some(i) = input[span.clone()].rfind("](")
        {
            ranges.push(span.start + i + 2..span.end);
        }
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut result = String::new();
    let mut cursor = 0;
    for range in ranges {
        for (i, _) in input[range.clone()].match_indices('&') {
            let at = range.start + i;
            if at >= cursor && entity(&input[at + 1..range.end]) {
                result.push_str(&input[cursor..=at]);
                result.push_str("amp;");
                cursor = at + 1;
            }
        }
    }
    if cursor == 0 {
        return input.into();
    }
    result.push_str(&input[cursor..]);
    result.into()
}

// Marked allows one nested label. At deeper levels the outer brackets
// stay literal and parsing resumes with the inner image or link.
fn limit_nested_labels(input: &str, opts: Options) -> std::borrow::Cow<'_, str> {
    if input.match_indices('[').nth(2).is_none() {
        return input.into();
    }
    let mut labels = Vec::new();
    let mut escapes = Vec::new();
    for (event, span) in Parser::new_ext(input, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { .. } | Tag::Link { .. }) => {
                if labels.len() >= 2 {
                    escapes.push(labels[labels.len() - 2]);
                }
                labels.push(span.start + usize::from(input[span].starts_with('!')));
            }
            Event::End(TagEnd::Image | TagEnd::Link) => {
                labels.pop();
            }
            _ => {}
        }
    }
    if escapes.is_empty() {
        return input.into();
    }
    escapes.sort_unstable();
    escapes.dedup();
    let mut result = String::new();
    let mut cursor = 0;
    for at in escapes {
        result.push_str(&input[cursor..at]);
        result.push('\\');
        cursor = at;
    }
    result.push_str(&input[cursor..]);
    result.into()
}

fn continuation(input: &str, skip: usize) -> &str {
    let line = input.split_once('\n').map_or(input, |(line, _)| line);
    let rest = line
        .rsplit_once('>')
        .map_or(line, |(_, after)| after.strip_prefix(' ').unwrap_or(after));
    let padding = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    &rest[skip.min(padding)..padding]
}

pub(super) fn render(input: &str) -> String {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let labels = limit_nested_labels(input, opts);
    let prepared = preserve_link_entities(&labels, opts);
    let input = prepared.as_ref();
    let mut indents = Vec::new();
    let mut pending = None;
    let mut table = Table::default();
    let mut output = String::new();
    let mut inside_link = false;
    let mut literal_email = false;
    let mut raw = false;
    let mut code = None::<String>;
    let mut image = None;
    let mut nested_images = 0usize;
    let mut item_depth = 0usize;
    let mut parser = Parser::new_ext(input, opts).into_offset_iter().peekable();
    // CommonMark can split one URL into several text events at punctuation.
    let events = std::iter::from_fn(|| {
        if let Some(extra) = pending.take() {
            return Some(Event::Text(extra));
        }
        let (event, range) = parser.next()?;
        match &event {
            Event::Start(Tag::Paragraph) if indents.is_empty() => {
                let prefix = input[..range.start].rsplit('\n').next().unwrap_or_default();
                if !prefix.is_empty() && prefix.bytes().all(|b| b == b' ') {
                    pending = Some(prefix.into());
                }
            }
            Event::Start(Tag::Item) => {
                let item = &input[range.clone()];
                let marker = item.bytes().take_while(u8::is_ascii_digit).count() + 1;
                let padding = item[marker..].bytes().take_while(|b| *b == b' ').count();
                indents.push(indents.last().copied().unwrap_or(0) + marker + padding.max(1));
            }
            Event::End(TagEnd::Item) => {
                indents.pop();
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, next)) = parser.peek()
                    && next.start > range.end
                {
                    let ws = continuation(
                        &input[range.end..next.start],
                        indents.last().copied().unwrap_or(0),
                    );
                    if !ws.is_empty() {
                        pending = Some(ws.into());
                    }
                }
            }
            Event::TaskListMarker(_) => {
                let tail = &input[range.end..];
                let padding = tail.len() - tail.trim_start_matches([' ', '\t']).len();
                if tail[padding..].is_empty() || tail[padding..].starts_with(['\r', '\n']) {
                    let end = if tail.trim().is_empty() {
                        range.end
                    } else {
                        range.end + padding
                    };
                    return Some(Event::Text(input[range.start..end].into()));
                }
            }
            _ => {}
        }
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
                Event::Start(Tag::Image { .. }) => nested_images += 1,
                Event::End(TagEnd::Image) if nested_images > 0 => nested_images -= 1,
                Event::End(TagEnd::Image) => {
                    let tag = format!("<img src=\"{src}\" alt=\"{}\"{title}>", escape(alt));
                    image = None;
                    return Event::InlineHtml(tag.into());
                }
                Event::Text(s) | Event::Code(s) => alt.push_str(s),
                Event::InlineHtml(s) => alt.push_str(s),
                Event::SoftBreak => alt.push('\n'),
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
                    if dest_url
                        .rsplit_once('@')
                        .is_some_and(|(_, domain)| !domain.contains('.'))
                    {
                        literal_email = true;
                        return Event::InlineHtml("&lt;".into());
                    }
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
                if std::mem::take(&mut literal_email) {
                    "&gt;".into()
                } else {
                    "</a>".into()
                }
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
    output.trim_matches(crate::cli::js_space).to_owned()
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
