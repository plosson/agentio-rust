use super::*;
use std::{borrow::Cow, collections::HashMap, sync::LazyLock};

// The reference SAX reader accepts the HTML 4 named characters plus apos.
// entities.txt stores the names and decimal code points from sax.ENTITIES.
static NAMES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    include_str!("entities.txt")
        .split_whitespace()
        .map(|pair| pair.split_once('=').unwrap())
        .collect()
});

// Rewrite only fixed character references. Never expand publisher-defined
// entities, resolve an external DTD, or interpret the contents of CDATA.
pub(super) fn normalize(source: &str) -> Result<Cow<'_, str>> {
    let mut output = String::new();
    let mut copied = 0;
    let mut cursor = 0;
    while let Some(next) = source[cursor..].find(['&', '<']) {
        let start = cursor + next;
        let token = &source[start..];
        cursor = start + 1;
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
                continue;
            };
            let Some(offset) = token.find(end) else { break };
            cursor = start + offset + end.len();
        }
    }
    if copied == 0 {
        return Ok(Cow::Borrowed(source));
    }
    output.push_str(&source[copied..]);
    Ok(Cow::Owned(output))
}

#[test]
fn literal_sections_and_dtd() {
    let source = r#"<?observe &copy;?><rss><!-- &copy; --><![CDATA[&copy;]]>&copy;</rss>"#;
    assert_eq!(
        normalize(source).unwrap(),
        r#"<?observe &copy;?><rss><!-- &copy; --><![CDATA[&copy;]]>&#169;</rss>"#
    );
    assert!(
        normalize(r#"<!DOCTYPE rss [<!ENTITY example "custom">]><rss>&example;</rss>"#).is_err()
    );
    let xml = r#"<!DOCTYPE rss SYSTEM "https://example.invalid/rss.dtd"><rss version="2.0"><channel><title>ok</title></channel></rss>"#;
    assert_eq!(parse::feed(xml).unwrap().title.text().unwrap(), "ok");
}
