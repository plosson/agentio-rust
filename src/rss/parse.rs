use super::*;
use crate::cli::inspect::quoted;
use roxmltree::{Document, Node};

#[derive(Default)]
pub(super) struct Feed {
    pub title: Field,
    pub description: Field,
    pub link: Field,
    pub language: Field,
    pub updated: Field,
    pub items: Vec<Article>,
}

#[derive(Default)]
pub(super) struct Article {
    pub id: Field,
    pub title: Field,
    pub author: Field,
    pub link: Field,
    pub date: Field,
    pub categories: Vec<Option<String>>,
    pub content: String,
    pub description: String,
}

// RSS uses names like dc:title, content:encoded and atom:link alongside
// unqualified fields. Local names alone would confuse those pairs.
fn tag<'a>(node: Node<'_, 'a>) -> &'a str {
    if !node.is_element() {
        return "";
    }
    let source = &node.document().input_text()[node.range()];
    source[1..]
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))
        .next()
        .unwrap_or_default()
}
fn child<'a, 'b>(node: Node<'a, 'b>, key: &str) -> Option<Node<'a, 'b>> {
    node.children().find(|&n| tag(n) == key)
}
fn direct(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|n| n.text())
        .collect()
}
// xml2js builds objects with a null prototype for structured fields.
// They are truthy, but string interpolation fails only when displayed.
#[derive(Clone)]
pub(super) enum Field {
    Text(String),
    Object,
}
impl Default for Field {
    fn default() -> Self {
        Self::Text(String::new())
    }
}
impl Field {
    pub fn text(&self) -> Result<&str> {
        match self {
            Self::Text(value) => Ok(value),
            Self::Object => Err(Error("UNKNOWN_ERROR", "No default value".into())),
        }
    }
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Text(value) if value.is_empty())
    }
}
fn structured(n: Node<'_, '_>) -> bool {
    has_attributes(n) || n.first_element_child().is_some()
}
fn field(node: Node<'_, '_>, key: &str) -> Field {
    let Some(n) = child(node, key) else {
        return Field::default();
    };
    let value = direct(n);
    if structured(n) && value.trim_matches(js_space).is_empty() {
        Field::Object
    } else {
        Field::Text(value)
    }
}
// rss-parser scans links in document order until it finds the requested
// relation. Only the inspected links need an XML attribute map.
fn atom_link(node: Node<'_, '_>, relation: &str, fallback: usize) -> Result<String> {
    let mut default = "";
    for (index, link) in node.children().filter(|&n| tag(n) == "link").enumerate() {
        if !has_attributes(link) {
            return Err(parse_error(
                "TypeError: undefined is not an object (evaluating 'links[i].$.rel')",
            ));
        }
        let href = link.attribute("href").unwrap_or_default();
        if link.attribute("rel") == Some(relation) {
            return Ok(href.into());
        }
        if index == fallback {
            default = href;
        }
    }
    Ok(default.into())
}

// roxmltree separates namespace declarations from regular attributes.
// Read only their original order from the already validated start tag.
// The parser still supplies every decoded value.
fn attribute_names<'a>(node: Node<'_, 'a>) -> impl Iterator<Item = &'a str> {
    let source = &node.document().input_text()[node.range()];
    let mut rest = &source[1 + tag(node).len()..];
    std::iter::from_fn(move || {
        rest = rest.trim_start();
        if rest.starts_with(['/', '>']) {
            return None;
        }
        let (key, value) = rest.split_once('=')?;
        let value = value.trim_start();
        let quote = value.chars().next()?;
        rest = value[1..].split_once(quote)?.1;
        Some(key.trim_end())
    })
}

fn has_attributes(node: Node<'_, '_>) -> bool {
    node.attributes().len() > 0 || attribute_names(node).next().is_some()
}

fn attributes<'a, 'b>(node: Node<'a, 'b>) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut attrs = node.attributes();
    attribute_names(node).map(move |key| {
        let value = if key == "xmlns" {
            node.default_namespace()
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            node.lookup_namespace_uri(Some(prefix))
        } else {
            attrs.next().map(|attr| attr.value())
        };
        (key, value.unwrap_or_default())
    })
}

fn grouped<'a, 'b>(node: Node<'a, 'b>) -> impl Iterator<Item = (&'a str, Vec<Node<'a, 'b>>)> {
    // xml2js stores repeated element names in one array, preserving the
    // order in which each name first appeared.
    let mut groups = std::collections::HashMap::new();
    let mut order = Vec::new();
    for child in node.children().filter(Node::is_element) {
        let key = tag(child);
        groups
            .entry(key)
            .or_insert_with(|| {
                order.push(key);
                Vec::new()
            })
            .push(child);
    }
    order
        .into_iter()
        .map(move |key| (key, groups.remove(key).unwrap()))
}

// xml2js builds markup for structured Atom XHTML when there is no direct text.
fn markup(node: Node<'_, '_>, name: &str, out: &mut String) {
    out.push('<');
    out.push_str(name);
    for (key, value) in attributes(node) {
        let value = value
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('\t', "&#x9;")
            .replace('\n', "&#xA;")
            .replace('\r', "&#xD;");
        out.push_str(&format!(" {key}=\"{value}\""));
    }

    let mut groups = grouped(node).peekable();
    let text = direct(node);
    let whitespace = text.trim_matches(js_space).is_empty();
    let keep_text =
        !whitespace || (!has_attributes(node) && groups.peek().is_none() && !text.is_empty());
    if !keep_text && groups.peek().is_none() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    if keep_text {
        out.push_str(
            &text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\r', "&#xD;"),
        );
    }
    for (key, children) in groups {
        for child in children {
            markup(child, key, out)
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}
fn content(node: Node<'_, '_>, key: &str) -> String {
    let Some(n) = child(node, key) else {
        return String::new();
    };
    let raw = direct(n);
    if !raw.trim_matches(js_space).is_empty()
        || (!has_attributes(n) && !n.children().any(|c| c.is_element()))
    {
        return raw;
    }
    let mut out = String::new();
    markup(n, "div", &mut out);
    out
}

// JavaScript's (?:.|\n) accepts LF but excludes the other three line
// terminators. A block replacement also requires a non-LF after '>', so
// its lazy match can extend past several closing brackets.
fn strip_tags(s: &str, blocks: bool) -> String {
    let mut out = String::new();
    let mut copied = 0;
    let mut cursor = 0;
    let mut consumed = 0;
    'tags: while let Some(offset) = s[cursor..].find('<') {
        let start = cursor + offset;
        cursor = start + 1;
        if blocks {
            let tail = s[cursor..].strip_prefix('/').unwrap_or(&s[cursor..]);
            if start == consumed
                || s.as_bytes()[start - 1] == b'\n'
                || ![
                    "h",
                    "br",
                    "p",
                    "ul",
                    "ol",
                    "li",
                    "blockquote",
                    "section",
                    "table",
                    "tr",
                    "div",
                ]
                .iter()
                .any(|prefix| tail.starts_with(prefix))
            {
                continue;
            }
        }
        // Each candidate scans only to a successful match or a hard
        // boundary. No later '<' within a failed span can succeed either.
        loop {
            let Some(offset) = s[cursor..].find(['>', '\r', '\u{2028}', '\u{2029}']) else {
                break 'tags;
            };
            let end = cursor + offset;
            let ch = s[end..].chars().next().unwrap();
            cursor = end + ch.len_utf8();
            if ch != '>' {
                break;
            }
            if blocks {
                let Some(next) = s[cursor..].chars().next().filter(|c| *c != '\n') else {
                    continue;
                };
                out.push_str(&s[copied..start]);
                out.push('\n');
                // The regexp consumes one UTF-16 unit on each side.
                // A supplementary character still has a second unit
                // available as the prefix of the next replacement.
                if next.len_utf16() == 1 {
                    cursor += next.len_utf8();
                    consumed = cursor;
                }
            } else {
                out.push_str(&s[copied..start]);
            }
            copied = end + 1;
            break;
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn snippet(s: &str) -> String {
    let mut plain = if s.contains('<') {
        strip_tags(&strip_tags(s, true), false)
    } else {
        s.to_owned()
    };
    if plain.contains('&') {
        // HTML parsing normalizes literal CRs, unlike decodeHTML.
        plain = scraper::Html::parse_fragment(&plain.replace('<', "&lt;").replace('\r', "&#13;"))
            .root_element()
            .text()
            .collect();
    }
    let clean = plain.trim_matches(js_space);
    if clean.is_empty() {
        s.into()
    } else {
        clean.into()
    }
}

#[test]
fn preview_boundaries() {
    assert_eq!(snippet("one<br>\ntwo<br>three"), "one\nthree");
    assert_eq!(snippet("a<br>🙂<br>b"), "a\n🙂\nb");
    assert_eq!(snippet("a<br>x<br>b"), "a\nxb");
    assert_eq!(snippet("A\r\nB &amp; C"), "A\r\nB & C");
    assert_eq!(snippet("A<em\r>B</em>"), "A<em\r>B");
    let incomplete = "Text <p".repeat(20_000);
    assert_eq!(snippet(&incomplete), incomplete);
}

fn iso(raw: &str) -> Option<String> {
    date(raw).and_then(dates::iso_millis)
}
fn article(n: Node<'_, '_>, atom: bool) -> Result<Article> {
    let mut item = Article {
        title: field(n, "title"),
        author: field(n, "dc:creator"),
        ..Default::default()
    };
    let body;
    if atom {
        item.link = Field::Text(atom_link(n, "alternate", 0)?);
        // rss-parser checks .length on the original Atom date value.
        if let Some(raw) = ["published", "updated"]
            .into_iter()
            .filter_map(|key| child(n, key))
            .filter(|&node| !structured(node))
            .map(direct)
            .find(|s| !s.is_empty())
        {
            item.date =
                Field::Text(iso(&raw).ok_or_else(|| parse_error("RangeError: Invalid Date"))?);
        }
        body = content(n, "content");
    } else {
        if child(n, "title").is_none() {
            item.title = field(n, "dc:title")
        }
        if child(n, "dc:creator").is_none() {
            item.author = field(n, "author")
        }
        item.id = field(n, "guid");
        item.link = field(n, "link");
        item.date = field(n, "pubDate");
        if item.date.is_empty() {
            item.date = Field::Text(
                field(n, "dc:date")
                    .text()
                    .ok()
                    .and_then(|v| iso(v.trim_matches(js_space)))
                    .unwrap_or_default(),
            )
        }
        item.categories = n
            .children()
            .filter(|&c| tag(c) == "category")
            // The reference XML parser represents structured categories as
            // objects. They cannot be joined as text by the get command.
            .map(|c| (!has_attributes(c) && c.first_element_child().is_none()).then(|| direct(c)))
            .collect();
        body = content(n, "description");
    }
    // Agentio chooses guid, then link, then the original title (before fallback).
    if item.id.is_empty() {
        item.id = if item.link.is_empty() {
            item.title.clone()
        } else {
            item.link.clone()
        }
    }
    if item.title.is_empty() {
        item.title = Field::Text("Untitled".into())
    }
    item.description = snippet(&body);
    item.content = child(n, "content:encoded").map(encoded).unwrap_or_default();
    if item.content.is_empty() {
        item.content = body
    }
    Ok(item)
}

fn parse_root(root: Node<'_, '_>) -> Result<Feed> {
    let mut feed = Feed::default();
    let (parent, entry) = match tag(root) {
        "feed"
            if root.has_children()
                || root.attributes().len() > 0
                || root.namespaces().next().is_some() =>
        {
            feed.title = field(root, "title");
            feed.link = Field::Text(atom_link(root, "alternate", 0)?);
            // Feed metadata also resolves the self link, even when the CLI
            // displays the URL it discovered instead.
            atom_link(root, "self", 1)?;
            // Atom copies the entire updated element, without unwrapping
            // an xml2js object containing attributes and text.
            feed.updated = if child(root, "updated").is_some_and(structured) {
                Field::Object
            } else {
                field(root, "updated")
            };
            (root, "entry")
        }
        "rss" | "rdf:RDF"
            if tag(root) == "rdf:RDF"
                || root
                    .attribute("version")
                    .is_some_and(|s| s.starts_with('2') || s.contains("0.9")) =>
        {
            let ch = child(root, "channel").ok_or_else(|| {
                let channel = if tag(root) == "rdf:RDF" {
                    "xmlObj.channel[0]"
                } else {
                    "xmlObj.rss.channel[0]"
                };
                parse_error(&format!(
                    "TypeError: undefined is not an object (evaluating '{channel}')"
                ))
            })?;
            feed.title = if child(ch, "title").is_some() {
                field(ch, "title")
            } else {
                field(ch, "dc:title")
            };
            feed.description = field(ch, "description");
            feed.language = field(ch, "language");
            feed.link = field(ch, "link");
            feed.updated = field(ch, "lastBuildDate");
            (if tag(root) == "rss" { ch } else { root }, "item")
        }
        _ => return Err(parse_error("Error: Feed not recognized as RSS 1 or 2.")),
    };
    if feed.title.is_empty() {
        feed.title = Field::Text("Untitled Feed".into())
    }
    for n in parent.children().filter(|&n| tag(n) == entry) {
        feed.items.push(article(n, entry == "entry")?)
    }
    Ok(feed)
}

pub(super) fn bad_xml() -> Error {
    invalid("Invalid RSS feed format\nSuggestion: The URL may not be an RSS feed")
}

// xml2js reports zero-based lines and counts UTF-16 units through the
// offending character. roxmltree points to the start of the token instead.
fn diagnostic(source: &str, error: roxmltree::Error) -> Error {
    use roxmltree::Error::*;
    let pos = error.pos();
    if matches!(error, UnclosedRootNode) {
        let line = source.matches('\n').count();
        let col = source
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .encode_utf16()
            .count();
        return parse_error(&format!(
            "Error: Unclosed root tag\nLine: {line}\nColumn: {col}\nChar: "
        ));
    }
    let line = pos.row.saturating_sub(1) as usize;
    let row = source.split('\n').nth(line).unwrap_or_default();
    let before = row
        .chars()
        .take(pos.col.saturating_sub(1) as usize)
        .map(char::len_utf8)
        .sum::<usize>();
    let token = &row[before..];
    let (message, end) = match error {
        UnexpectedCloseTag(..) => ("Unexpected close tag", '>'),
        UnknownEntityReference(..) => ("Invalid character entity", ';'),
        MalformedEntityReference(..) => {
            let Some(ch) = token
                .chars()
                .skip(1)
                .find(|c| !c.is_alphanumeric() && !"#._:-".contains(*c))
            else {
                return bad_xml();
            };
            if ch == ';' {
                ("Invalid character entity", ch)
            } else {
                ("Invalid character in entity name", ch)
            }
        }
        _ => return bad_xml(),
    };
    let Some(offset) = token.find(end) else {
        return bad_xml();
    };
    let col = row[..before + offset].encode_utf16().count() + end.len_utf16();
    parse_error(&format!(
        "Error: {message}\nLine: {line}\nColumn: {col}\nChar: {end}"
    ))
}

fn extensions(source: &str) -> Result<Feed> {
    // xml2js handles qualified names as literal strings. Add inert bindings
    // for undeclared publisher prefixes on a wrapper, including attributes.
    // Scan once instead of reparsing the entire feed for each missing prefix.
    let mut raw = source.trim_start();
    if raw.starts_with("<?xml ") {
        raw = raw.split_once("?>").ok_or_else(bad_xml)?.1;
    }
    let mut prefixes = std::collections::BTreeSet::new();
    for token in raw.split(|c: char| c == '<' || c.is_ascii_whitespace()) {
        let Some((name, _)) = token.split_once(':') else {
            continue;
        };
        if !matches!(name, "xml" | "xmlns")
            && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "._-".contains(c))
        {
            prefixes.insert(name);
            if prefixes.len() > 256 {
                return Err(bad_xml());
            }
        }
    }
    let mut wrapped = String::from("<wrapper");
    for name in prefixes {
        wrapped.push_str(&format!(" xmlns:{name}='urn:agentio:rss:{name}'"));
    }
    wrapped.push('>');
    wrapped.push_str(raw);
    wrapped.push_str("</wrapper>");
    let doc = Document::parse(&wrapped).map_err(|_| bad_xml())?;
    parse_root(
        doc.root_element()
            .first_element_child()
            .ok_or_else(bad_xml)?,
    )
}

pub(super) fn feed(xml: &str) -> Result<Feed> {
    let source = xml.trim_start_matches('\u{feff}');
    if source.trim_matches(js_space).is_empty() {
        return Err(parse_error("Error: Unable to parse XML."));
    }
    let normalized = entities::normalize(source)?;
    let source = normalized.as_ref();
    match Document::parse(source) {
        Ok(doc) => parse_root(doc.root_element()),
        Err(roxmltree::Error::UnknownNamespace(..)) => extensions(source),
        Err(error) => Err(diagnostic(source, error)),
    }
}

// Unlike description, content:encoded is copied verbatim by rss-parser.
// A publisher can supply child elements instead of escaped markup. The
// CLI prints that xml2js object directly with Node's two-level inspection.
fn encoded(node: Node<'_, '_>) -> String {
    let raw = direct(node);
    if !structured(node) || !raw.trim_matches(js_space).is_empty() {
        return raw;
    }
    inspect_object(node, 0)
}

const OBJECT: &str = "[Object: null prototype]";
fn inspect_group(entries: Vec<String>, depth: usize, array: bool) -> String {
    let (open, close) = if array {
        ("[", "]")
    } else {
        ("[Object: null prototype] {", "}")
    };
    crate::cli::inspect::group(entries, depth, open, close)
}

fn property(key: &str) -> String {
    if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        key.into()
    } else {
        quoted(key)
    }
}

fn inspect_object(node: Node<'_, '_>, depth: usize) -> String {
    let mut fields = Vec::new();
    let text = direct(node);
    if !text.trim_matches(js_space).is_empty() {
        fields.push(format!("_: {}", quoted(&text)));
    }
    if has_attributes(node) {
        let attrs = if depth == 2 {
            OBJECT.into()
        } else {
            inspect_group(
                attributes(node)
                    .map(|(key, value)| format!("{}: {}", property(key), quoted(value)))
                    .collect(),
                depth + 1,
                false,
            )
        };
        fields.push(format!("'$': {attrs}"));
    }
    for (key, children) in grouped(node) {
        let items = if depth == 2 {
            "[Array]".into()
        } else {
            let mut values = children
                .iter()
                .take(100)
                .map(|&child| {
                    if structured(child) {
                        inspect_object(child, depth + 2)
                    } else {
                        quoted(&direct(child))
                    }
                })
                .collect::<Vec<_>>();
            if children.len() > 100 {
                let more = children.len() - 100;
                values.push(format!(
                    "... {more} more item{}",
                    if more == 1 { "" } else { "s" }
                ));
            }
            inspect_group(values, depth + 1, true)
        };
        fields.push(format!("{}: {items}", property(key)));
    }
    inspect_group(fields, depth, false)
}
