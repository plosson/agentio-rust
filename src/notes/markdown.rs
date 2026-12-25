// Adapt CommonMark events to the HTML emitted by the Notes plugin's marked renderer.
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd, html};

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn href(s: &str) -> String {
    s.replace('"', "%22")
        .replace('<', "%3C")
        .replace('>', "%3E")
        .replace(' ', "%20")
}
fn title_attr(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!(" title=\"{}\"", escape(s))
    }
}
fn autolink(text: &str) -> String {
    let mut out = String::new();
    for token in text.split_inclusive(char::is_whitespace) {
        let word = token.trim_end_matches(|c: char| c.is_whitespace() || ".,;:!?".contains(c));
        let target = if word.starts_with("https://") || word.starts_with("http://") {
            word.to_owned()
        } else if word.starts_with("www.") {
            format!("http://{word}")
        } else if word.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.contains('@')
        }) {
            format!("mailto:{word}")
        } else {
            out.push_str(&escape(token));
            continue;
        };
        let href = href(&target);
        out.push_str(&format!(
            "<a href=\"{href}\">{}</a>{}",
            escape(word),
            escape(&token[word.len()..])
        ));
    }
    out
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
    let mut inside_code = false;
    let mut image = None;
    let mut item_depth = 0usize;
    let events = Parser::new_ext(input, opts).map(|event| {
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
            Event::Start(Tag::CodeBlock(_)) => {
                inside_code = true;
                return event;
            }
            Event::End(TagEnd::CodeBlock) => {
                inside_code = false;
                return event;
            }
            Event::Text(s) if inside_code || inside_link => escape(&s),
            Event::Text(s) => autolink(&s),
            Event::Code(s) => format!("<code>{}</code>", escape(&s)),
            _ => return event,
        };
        Event::InlineHtml(fragment.into())
    });
    html::push_html(&mut output, events);
    output.trim().to_owned()
}
