use super::*;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};

// The reference SAX reader accepts the HTML 4 named characters plus apos.
// entities.txt stores the names and decimal code points from sax.ENTITIES.
static NAMES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    include_str!("entities.txt")
        .split_whitespace()
        .map(|pair| pair.split_once('=').unwrap())
        .collect()
});

pub(super) const PREFIX_LIMIT: usize = 256;

pub(super) struct Normalized<'a> {
    pub xml: Cow<'a, str>,
    pub prefixes: BTreeSet<&'a str>,
}

// Rewrite only fixed character references. Never expand publisher-defined
// entities, resolve an external DTD, or interpret the contents of CDATA.
pub(super) fn normalize(source: &str) -> Result<Normalized<'_>> {
    let mut prefixes = BTreeSet::new();
    let mut output = String::new();
    let mut copied = 0;
    let mut cursor = 0;
    let mut in_tag = false;
    let mut quote = None;
    let mut depth = 0usize;
    let mut before_root = true;
    while let Some(next) = source[cursor..].find([':', '&', '<', '>', '"', '\'', '\r', '\n', '\t'])
    {
        let start = cursor + next;
        let token = &source[start..];
        cursor = start + 1;
        // SAX keeps literal CR in text and all whitespace in attribute
        // values. Numeric references survive XML whitespace normalization.
        // Leave tag separators and whitespace outside the root untouched.
        let byte = token.as_bytes()[0];
        match byte {
            b':' => {
                // Capture qualified names while we know the XML context.
                // Colons in article prose, CDATA and attribute values are data.
                if in_tag && quote.is_none() && prefixes.len() <= PREFIX_LIMIT {
                    let name = source[..start]
                        .rsplit(|c: char| c.is_whitespace() || matches!(c, '<' | '/' | ':'))
                        .next()
                        .unwrap();
                    if !matches!(name, "xml" | "xmlns")
                        && name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                        && name
                            .chars()
                            .all(|c| c.is_alphanumeric() || "._-".contains(c))
                    {
                        prefixes.insert(name);
                    }
                }
                continue;
            }
            b'\r' | b'\n' | b'\t' => {
                if quote.is_some() || (!in_tag && depth > 0 && byte == b'\r') {
                    output.push_str(&source[copied..start]);
                    output.push_str(match byte {
                        b'\r' => "&#13;",
                        b'\n' => "&#10;",
                        _ => "&#9;",
                    });
                    copied = cursor;
                }
                continue;
            }
            b'"' | b'\'' => {
                if in_tag && quote.is_none() {
                    quote = Some(byte);
                } else if quote == Some(byte) {
                    quote = None;
                }
                continue;
            }
            b'>' => {
                if in_tag && quote.is_none() {
                    in_tag = false;
                    if source[..start].ends_with('/') {
                        depth = depth.saturating_sub(1);
                    }
                }
                continue;
            }
            _ => (),
        }
        if let Some(after) = token.strip_prefix('&') {
            let len = after.bytes().take_while(u8::is_ascii_alphanumeric).count();
            if len == 0 || len > 8 || after.as_bytes().get(len) != Some(&b';') {
                continue;
            }
            let name = &after[..len];
            if matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
                continue;
            }
            if let Some(code) = NAMES
                .get(name)
                .or_else(|| NAMES.get(name.to_ascii_lowercase().as_str()))
            {
                output.push_str(&source[copied..start]);
                output.push_str("&#");
                output.push_str(code);
                output.push(';');
                cursor += len + 1;
                copied = cursor;
            }
        } else if token.starts_with("<!DOCTYPE") {
            let end = token.find('>').ok_or_else(parse::bad_xml)?;
            if token[..end].contains('[') {
                return Err(parse::bad_xml());
            }
            output.push_str(&source[copied..start]);
            cursor = start + end + 1;
            copied = cursor;
        } else {
            let end = if token.starts_with("<![CDATA[") {
                "]]>"
            } else if token.starts_with("<!--") {
                "-->"
            } else if token.starts_with("<?") {
                "?>"
            } else {
                in_tag = true;
                before_root = false;
                if token.starts_with("</") {
                    depth = depth.saturating_sub(1);
                } else {
                    depth += 1;
                }
                continue;
            };
            let Some(offset) = token.find(end) else { break };
            cursor = start + offset + end.len();
            // xml2js accepts a declaration after whitespace, comments or a
            // stylesheet. Mask only the declaration so earlier markup and
            // source positions survive both the direct and wrapped parses.
            if before_root
                && token
                    .strip_prefix("<?xml")
                    .is_some_and(|s| s.starts_with(char::is_whitespace))
            {
                output.push_str(&source[copied..start]);
                output.extend(
                    source[start..cursor]
                        .encode_utf16()
                        .map(|unit| if unit == 10 { '\n' } else { ' ' }),
                );
                copied = cursor;
                continue;
            }
            // SAX preserves literal line endings. XML readers normalize
            // CR and CRLF, so quote a CR-bearing CDATA section as text
            // without interpreting any of its original entity references.
            if let Some(data) = token[..offset].strip_prefix("<![CDATA[")
                && data.contains('\r')
            {
                output.push_str(&source[copied..start]);
                for c in data.chars() {
                    match c {
                        '&' => output.push_str("&amp;"),
                        '<' => output.push_str("&lt;"),
                        '\r' => output.push_str("&#13;"),
                        _ => output.push(c),
                    }
                }
                copied = cursor;
            }
        }
    }
    let xml = if copied == 0 {
        Cow::Borrowed(source)
    } else {
        output.push_str(&source[copied..]);
        Cow::Owned(output)
    };
    Ok(Normalized { xml, prefixes })
}

#[test]
fn literal_sections_and_dtd() {
    let source = r#"<?observe &copy;?><rss><!-- &copy; --><![CDATA[&copy;]]>&copy;</rss>"#;
    assert_eq!(
        normalize(source).unwrap().xml,
        r#"<?observe &copy;?><rss><!-- &copy; --><![CDATA[&copy;]]>&#169;</rss>"#
    );
    assert!(
        normalize(r#"<!DOCTYPE rss [<!ENTITY example "custom">]><rss>&example;</rss>"#).is_err()
    );
    let xml = r#"<!DOCTYPE rss SYSTEM "https://example.invalid/rss.dtd"><rss version="2.0"><channel><title>ok</title></channel></rss>"#;
    assert_eq!(parse::feed(xml).unwrap().title.text().unwrap(), "ok");
}

#[test]
fn literal_line_endings() {
    let source = "<?xml version='1.0'?>\r\n<!-- x -->\r\n<feed\r\n lang='en'>\r\n\
                  <entry><title>A\r\nB</title><content type='html'>\r\n\
                  <![CDATA[C <br> &copy;\rD]]>&amp;E</content></entry>\r\n</feed>\r\n";
    let feed = parse::feed(source).unwrap();
    let item = &feed.items[0];
    assert_eq!(item.title.text().unwrap(), "A\r\nB");
    assert_eq!(item.content, "\r\nC <br> &copy;\rD&E");
    let input = "<x a='a > b\tc\r\nd' b=\"two's\"/>\r\n";
    let normalized = normalize(input).unwrap();
    let doc = roxmltree::Document::parse(&normalized.xml).unwrap();
    assert_eq!(doc.root_element().attribute("a"), Some("a > b\tc\r\nd"));
}

#[test]
fn declaration_after_publisher_metadata() {
    let prefix = "\n<!-- 🗞 --><?xml-stylesheet href='feed.xsl'?>";
    let declaration = "<?xml\n version='1.0'?>";
    let body = "<feed><title><![CDATA[<?xml version='1.0'?>]]></title></feed>";
    let source = format!("{prefix}{declaration}{body}");
    let normalized = normalize(&source).unwrap();
    assert!(normalized.xml.starts_with(prefix));
    assert!(normalized.xml.ends_with(body));
    assert_eq!(normalized.xml.lines().count(), source.lines().count());
    assert_eq!(normalized.xml.find("<feed>"), source.find("<feed>"));
}

#[test]
fn publisher_names() {
    let source = r#"<?xml
version="1.0"?><rss xmlns:media="urn:media">
<!-- ignored:name --><?note ignored:name?>
<dc:title media:caption="example: word" xml:lang="en">text: value</dc:title>
<content:encoded><![CDATA[<fake:tag/>]]></content:encoded></rss>"#;
    let normalized = normalize(source).unwrap();
    assert_eq!(
        normalized.prefixes,
        BTreeSet::from(["content", "dc", "media"])
    );
    assert_eq!(normalized.xml.find("<rss"), source.find("<rss"));
    assert_eq!(normalized.xml.lines().count(), source.lines().count());
}
