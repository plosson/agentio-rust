// Adapt CommonMark events to the HTML emitted by the Notes plugin's marked renderer.
use super::links::{TextMode, href, inline_text};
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

// Marked knows about blank lines between sibling items before it parses
// checkboxes. Blank lines inside an item make the list loose only after
// that item's checkbox has been emitted. In the latter case the checkbox
// precedes the paragraph, even though CommonMark wraps it in the paragraph.
fn outside_tasks(input: &str, opts: Options) -> std::collections::HashSet<usize> {
    #[derive(Default)]
    struct List {
        loose: bool,
        separated: bool,
        trailing_blank: bool,
        tasks: Vec<usize>,
    }
    let mut outside = std::collections::HashSet::new();
    if !input.contains("[ ]") && !input.contains("[x]") && !input.contains("[X]") {
        return outside;
    }
    let mut lists = Vec::new();
    for (event, span) in Parser::new_ext(input, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::List(_)) => lists.push(List::default()),
            Event::End(TagEnd::List(_)) => {
                let list = lists.pop().unwrap();
                if !list.separated {
                    outside.extend(list.tasks);
                }
            }
            Event::Start(Tag::Item) => {
                let list = lists.last_mut().unwrap();
                list.separated |= list.trailing_blank;
            }
            Event::TaskListMarker(_) => {
                let list = lists.last_mut().unwrap();
                if !list.loose {
                    list.tasks.push(span.start);
                }
            }
            Event::End(TagEnd::Item) => {
                let list = lists.last_mut().unwrap();
                let item = &input[span];
                let trimmed = item.trim_end();
                list.trailing_blank = item[trimmed.len()..].matches('\n').count() > 1;
                list.loose |= trimmed.lines().any(|line| line.trim().is_empty());
            }
            _ => {}
        }
    }
    outside
}

// CommonMark removes up to the opening indentation in columns. Marked
// removes exactly that many whitespace characters, only when all are
// present. Give the parser a space prefix to consume on affected lines,
// keeping the original fence boundaries and the code itself intact.
fn backtick_layout(block: &str, indent: usize, out: &mut String) {
    let width = block.bytes().take_while(|&b| b == b'`').count();
    let mut lines = block.split_inclusive('\n');
    out.push_str(lines.next().unwrap());
    for line in lines {
        let marker = line.trim_start_matches(' ');
        if line.len() - marker.len() <= 3
            && marker.bytes().take_while(|&b| b == b'`').count() >= width
            && marker
                .trim_start_matches('`')
                .trim_matches([' ', '\t', '\r', '\n'])
                .is_empty()
        {
            out.push_str(line);
            continue;
        }
        let count = line
            .chars()
            .take(indent)
            .take_while(|&c| c != '\n' && c != '\r' && crate::cli::js_space(c))
            .count();
        let skip = if count == indent {
            line.char_indices()
                .nth(indent)
                .map_or(line.len(), |(i, _)| i)
        } else {
            0
        };
        out.push_str(&"   "[..indent]);
        out.push_str(&line[skip..]);
    }
}

// Marked preserves all indentation within tilde fences.
fn block_layout(input: &str, opts: Options) -> std::borrow::Cow<'_, str> {
    if !input.contains("[ ]")
        && !input.contains("[x]")
        && !input.contains("[X]")
        && !input.contains(" ~~~")
        && !input.contains(" ```")
        && !(input.contains('>') && input.contains("\n    "))
    {
        return input.into();
    }
    let mut result = String::new();
    let mut cursor = 0;
    let mut quotes = 0;
    let mut items = 0;
    for (event, span) in Parser::new_ext(input, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes -= 1,
            Event::Start(Tag::Item) => items += 1,
            Event::End(TagEnd::Item) => items -= 1,
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(_)))
                if items == 0 && quotes == 0 && input[span.start..].starts_with("~~~") =>
            {
                let start = input[..span.start].trim_end_matches(' ').len();
                result.push_str(&input[cursor..start]);
                cursor = span.start;
            }
            Event::Start(Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(_)))
                if items == 0 && quotes == 0 && input[span.start..].starts_with("```") =>
            {
                let indent = span.start - input[..span.start].trim_end_matches(' ').len();
                if (1..=3).contains(&indent) {
                    result.push_str(&input[cursor..span.start]);
                    cursor = span.end;
                    backtick_layout(&input[span], indent, &mut result);
                }
            }
            // Marked requires content on the same line as the checkbox.
            // Escape the opening bracket before parsing the list so a bare
            // marker still starts a paragraph and accepts continuation lines.
            Event::TaskListMarker(_) => {
                let tail = input[span.end..].trim_start_matches([' ', '\t']);
                if tail.is_empty() || tail.starts_with(['\r', '\n']) {
                    result.push_str(&input[cursor..span.start]);
                    result.push('\\');
                    cursor = span.start;
                    // Marked expands tabs to four-column stops before
                    // deciding whether whitespace marks a hard break.
                    let end = input.len() - tail.len();
                    let padding = &input[span.end..end];
                    if padding.contains('\t') {
                        result.push_str(&input[cursor..span.end]);
                        let mut column = input[..span.end].rsplit('\n').next().unwrap().chars().count();
                        for byte in padding.bytes() {
                            let width = if byte == b'\t' { 4 - column % 4 } else { 1 };
                            result.extend(std::iter::repeat_n(' ', width));
                            column += width;
                        }
                        cursor = end;
                    }
                }
            }
            // In a quoted list Marked keeps an indented sublist inside
            // the quote even if the continuation omits its '>' marker.
            Event::SoftBreak if quotes == 1 && items > 0 => {
                let next = &input[span.end..];
                if next.starts_with("    ")
                    && ["- ", "* ", "+ "]
                        .iter()
                        .any(|marker| next.trim_start_matches(' ').starts_with(marker))
                {
                    result.push_str(&input[cursor..span.end]);
                    result.push_str("> ");
                    cursor = span.end;
                }
            }
            _ => {}
        }
    }
    if cursor == 0 {
        return input.into();
    }
    result.push_str(&input[cursor..]);
    result.into()
}

fn continuation<'a>(input: &'a str, indents: &[usize], quoted: bool) -> &'a str {
    let line = input.split_once('\n').map_or(input, |(line, _)| line);
    let rest = line
        .rsplit_once('>')
        .map_or(line, |(_, after)| after.strip_prefix(' ').unwrap_or(after));
    let padding = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    // A lazy continuation can cover only the outer list markers.
    // Preserve any indentation left after the last complete marker.
    let skip = indents
        .iter()
        .rev()
        .copied()
        .find(|&n| n <= padding)
        .unwrap_or(0);
    let spaces = &rest[skip..padding];
    if skip > 0 || (quoted && !line.contains('>')) {
        spaces.strip_prefix("    ").unwrap_or(spaces)
    } else {
        spaces
    }
}

// Marked uses the top-level inline token's text for an image description.
// Keep nested markup literal and let the image renderer escape it once.
fn caption_text<'a>(tag: &Tag<'_>, source: &'a str) -> Option<&'a str> {
    let width = match tag {
        Tag::Emphasis => 1,
        Tag::Strong => 2,
        Tag::Strikethrough => 1 + usize::from(source.starts_with("~~")),
        Tag::Image { .. } | Tag::Link { .. } => {
            let label = source.strip_prefix('!').unwrap_or(source).strip_prefix('[')?;
            let mut depth = 0;
            let mut chars = label.char_indices();
            while let Some((i, c)) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '[' => depth += 1,
                    ']' if depth == 0 => return Some(&label[..i]),
                    ']' => depth -= 1,
                    _ => {}
                }
            }
            return None;
        }
        _ => return None,
    };
    source.get(width..source.len().checked_sub(width)?)
}

pub(super) fn render(input: &str) -> String {
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let layout = block_layout(input, opts);
    let labels = limit_nested_labels(&layout, opts);
    let prepared = preserve_link_entities(&labels, opts);
    let input = prepared.as_ref();
    let outside = outside_tasks(input, opts);
    let mut quotes = 0;
    let mut indents = Vec::new();
    let mut list_ends = Vec::new();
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
    let mut image_depth = 0usize;
    let mut parser = Parser::new_ext(input, opts).into_offset_iter().peekable();
    // CommonMark can split one URL into several text events at punctuation.
    let events = std::iter::from_fn(|| {
        if let Some(extra) = pending.take() {
            return Some((extra, None));
        }
        let (event, range) = parser.next()?;
        match &event {
            Event::End(TagEnd::Image) => image_depth -= 1,
            Event::Start(tag @ (Tag::Emphasis | Tag::Strong))
                if let Some(fragment) = super::emphasis::overlapping(
                    &input[range.clone()],
                    if matches!(tag, Tag::Strong) { 2 } else { 1 },
                    image_depth != 0,
                ) =>
            {
                let end = Event::End(tag.to_end());
                parser.find(|(e, span)| *e == end && *span == range);
                return Some((Event::InlineHtml(fragment.into()), None));
            }
            Event::Start(tag)
                if image_depth != 0
                    && let Some(text) = caption_text(tag, &input[range.clone()]) =>
            {
                let end = Event::End(tag.to_end());
                parser.find(|(e, span)| *e == end && *span == range);
                return Some((Event::Text(text.into()), None));
            }
            Event::Start(tag @ Tag::Image { .. }) => {
                image_depth += 1;
                if let Some(label) = caption_text(tag, &input[range.clone()])
                    && let Some(alt) = super::emphasis::caption(label)
                {
                    // Keep the image events so the normal renderer handles
                    // the destination, title and escaping of the caption.
                    let end = Event::End(TagEnd::Image);
                    while parser.next_if(|(e, span)| *e != end || *span != range).is_some() {}
                    pending = Some(Event::Text(alt.into()));
                }
            }
            Event::Start(Tag::BlockQuote(_)) => quotes += 1,
            Event::End(TagEnd::BlockQuote(_)) => quotes -= 1,
            Event::Start(Tag::Paragraph) => {
                if let Some((task, _)) = parser.next_if(|(e, span)| {
                    matches!(e, Event::TaskListMarker(_)) && outside.contains(&span.start)
                }) {
                    pending = Some(event);
                    return Some((task, None));
                }
                let prefix = input[..range.start].rsplit('\n').next().unwrap_or_default();
                if !prefix.is_empty() && prefix.bytes().all(|b| b == b' ') {
                    let skip = indents.last().copied().unwrap_or(0);
                    if prefix.len() > skip {
                        pending = Some(Event::Text(prefix[skip..].into()));
                    }
                }
            }
            Event::Start(Tag::List(_)) => list_ends.push(range.end),
            Event::End(TagEnd::List(_)) => {
                list_ends.pop();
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
                    let ws = continuation(&input[range.end..next.start], &indents, quotes > 0);
                    if !ws.is_empty() {
                        pending = Some(Event::Text(ws.into()));
                    }
                }
            }
            _ => {}
        }
        match event {
            Event::Text(s) => {
                // Marked recognizes a bare URL before interpreting backslash
                // escapes. Keep the original spelling for that pass only.
                let start = if input[..range.start].ends_with('\\')
                    && s.as_bytes().first().is_some_and(u8::is_ascii_punctuation)
                {
                    range.start - 1
                } else {
                    range.start
                };
                let mut end = range.end;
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
                    end = span.end;
                    append(&piece, span);
                }
                // Marked trims only the final item in a list. Preserve
                // padding after literal checkboxes unless it formed a break.
                if matches!(text.as_str(), "[ ]" | "[x]" | "[X]")
                    && let Some(&limit) = list_ends.last()
                    && !matches!(parser.peek(), Some((Event::HardBreak, _)))
                {
                    let rest = &input[end..limit];
                    let padding = rest.len() - rest.trim_start_matches(' ').len();
                    if padding > 0
                        && rest[padding..].starts_with(['\r', '\n'])
                        && !rest.trim_start().is_empty()
                    {
                        text.push_str(&rest[..padding]);
                    }
                }
                let source = &input[start..end];
                let original =
                    (source.len() > text.len() && source.contains('\\')).then_some(source);
                Some((Event::Text(text.into()), original))
            }
            Event::Html(s) if matches!(parser.peek(), Some((Event::End(TagEnd::HtmlBlock), _))) => {
                Some((
                    Event::Html(s.trim_end_matches('\n').to_string().into()),
                    None,
                ))
            }
            _ => Some((event, None)),
        }
    })
    .map(|(event, original)| {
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
                if std::mem::take(&mut table.body) {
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
                    "a" if lower.starts_with("</") => inside_link = false,
                    "a" if lower.starts_with("<a ") => inside_link = true,
                    "pre" | "code" | "kbd" | "script" => raw = !lower.starts_with("</"),
                    _ => {}
                }
                return event;
            }
            Event::Text(s) if code.is_some() => {
                code.as_mut().unwrap().push_str(&s);
                String::new()
            }
            Event::Text(s) if inside_link && original.is_none() => escape(&s),
            Event::Text(s) => {
                let mode = if inside_link {
                    TextMode::LinkLabel
                } else if raw {
                    TextMode::Raw
                } else {
                    TextMode::Normal
                };
                inline_text(original.unwrap_or(&s), mode, table.header || table.body)
            }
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
