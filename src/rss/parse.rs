use super::*;
use roxmltree::{Document, Node};

#[derive(Default)]
pub(super) struct Feed {
    pub title: String,
    pub description: String,
    pub link: String,
    pub language: String,
    pub updated: String,
    pub items: Vec<Article>,
}

#[derive(Default)]
pub(super) struct Article {
    pub id: String,
    pub title: String,
    pub author: String,
    pub link: String,
    pub date: String,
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
fn field(node: Node<'_, '_>, key: &str) -> String {
    child(node, key).map(direct).unwrap_or_default()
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

// xml2js builds markup for structured Atom XHTML when there is no direct text.
fn markup(node: Node<'_, '_>, name: &str, out: &mut String) {
    out.push('<');
    out.push_str(name);
    let mut attrs = node.attributes();
    for key in attribute_names(node) {
        let value = if key == "xmlns" {
            node.default_namespace()
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            node.lookup_namespace_uri(Some(prefix))
        } else {
            attrs.next().map(|attr| attr.value())
        };
        let value = value
            .unwrap_or_default()
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('\t', "&#x9;")
            .replace('\n', "&#xA;")
            .replace('\r', "&#xD;");
        out.push_str(&format!(" {key}=\"{value}\""));
    }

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
    let text = direct(node);
    let whitespace = text.trim_matches(js_space).is_empty();
    let keep_text = !whitespace || (!has_attributes(node) && groups.is_empty() && !text.is_empty());
    if !keep_text && groups.is_empty() {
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
    for key in order {
        for &child in &groups[key] {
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

fn snippet(s: &str) -> String {
    // Match the parser's block boundary substitution first. Each match consumes
    // both adjacent characters, even when the next character starts another tag.
    let mut spaced = String::new();
    let mut from = 0;
    for (pos, _) in s.match_indices('<') {
        if pos <= from || s.as_bytes()[pos - 1] == b'\n' {
            continue;
        }
        let tail = s[pos + 1..].strip_prefix('/').unwrap_or(&s[pos + 1..]);
        if ![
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
        let Some(end) = s[pos..].find('>').map(|n| pos + n + 1) else {
            break;
        };
        let Some(next) = s[end..].chars().next().filter(|c| *c != '\n') else {
            continue;
        };
        spaced.push_str(&s[from..pos]);
        spaced.push('\n');
        spaced.push(next);
        from = end + next.len_utf8();
    }
    spaced.push_str(&s[from..]);
    let mut plain = String::new();
    let mut rest = spaced.as_str();
    while let Some((before, after)) = rest.split_once('<') {
        let Some((_, tail)) = after.split_once('>') else {
            break;
        };
        plain.push_str(before);
        rest = tail
    }
    plain.push_str(rest);
    if plain.contains('&') {
        plain = scraper::Html::parse_fragment(&plain.replace('<', "&lt;"))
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

fn iso(raw: &str) -> Option<String> {
    date(raw).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}
fn article(n: Node<'_, '_>, atom: bool) -> Result<Article> {
    let mut item = Article {
        title: field(n, "title"),
        author: field(n, "dc:creator"),
        ..Default::default()
    };
    let body;
    if atom {
        item.link = atom_link(n, "alternate", 0)?;
        let mut raw = field(n, "published");
        if raw.is_empty() {
            raw = field(n, "updated")
        }
        if !raw.is_empty() {
            item.date = iso(&raw).ok_or_else(|| parse_error("RangeError: Invalid Date"))?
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
            item.date = iso(field(n, "dc:date").trim_matches(js_space)).unwrap_or_default()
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
        item.title = "Untitled".into()
    }
    item.description = snippet(&body);
    item.content = field(n, "content:encoded");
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
            feed.link = atom_link(root, "alternate", 0)?;
            // Feed metadata also resolves the self link, even when the CLI
            // displays the URL it discovered instead.
            atom_link(root, "self", 1)?;
            feed.updated = field(root, "updated");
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
        feed.title = "Untitled Feed".into()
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
