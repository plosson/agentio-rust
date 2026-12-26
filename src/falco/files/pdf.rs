//! Falco looks for embedded bytes before it parses a UBL document. A
//! missing namespace declaration must not prevent saving the original PDF.
use super::*;
use base64::{
    Engine, alphabet,
    engine::general_purpose::{GeneralPurpose, NO_PAD},
};
use std::io::{BufRead, BufReader, Cursor};

pub(super) struct Pdf {
    pub bytes: Box<dyn Read>,
    pub embedded: bool,
    pub name: Option<String>,
}

const BLOCK: usize = 16 * 1024;
const TAG: &str = "EmbeddedDocumentBinaryObject";

// Match the reference's optional alphabetic namespace and word boundary.
fn attributes(tag: &str) -> Option<&str> {
    let local = match tag.split_once(':') {
        Some((ns, tail)) if !ns.is_empty() && ns.bytes().all(|b| b.is_ascii_alphabetic()) => tail,
        _ => tag,
    };
    let (name, attrs) = local.split_at_checked(TAG.len())?;
    (name.eq_ignore_ascii_case(TAG)
        && !attrs.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(attrs)
}

fn attribute<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    // Keep entity spellings intact in the filename notice.
    attrs
        .to_ascii_lowercase()
        .match_indices(key)
        .find_map(|(i, _)| {
            let rest = attrs[i + key.len()..]
                .trim_start_matches(js_space)
                .strip_prefix('=')?
                .trim_start_matches(js_space);
            let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            Some(rest[1..].split_once(quote)?.0)
        })
        .filter(|s| !s.is_empty())
}

// Buffer.from(..., "base64") accepts either alphabet, ignores separators
// and stops at padding. Decode complete groups as the XML arrives.
#[derive(Default)]
struct Attachment {
    group: Vec<u8>,
    padded: bool,
    present: bool,
    leading: Vec<u8>,
}

impl Attachment {
    fn push(&mut self, data: &[u8], out: &mut impl Write) -> Result<()> {
        for &b in data {
            if self.padded {
                break;
            }
            // The first nonblank body wins, even when it decodes to
            // zero bytes. JS whitespace includes NBSP and the UTF-8 BOM.
            if !self.present {
                if !b.is_ascii() {
                    self.leading.push(b);
                    match std::str::from_utf8(&self.leading) {
                        Err(e) if e.error_len().is_none() => continue,
                        Ok(s) => self.present = !s.trim_matches(js_space).is_empty(),
                        Err(_) => self.present = true,
                    }
                    self.leading.clear();
                    continue;
                }
                if js_space(b as char) {
                    continue;
                }
                self.present = true;
            }
            match b {
                b'=' => self.padded = true,
                b'-' => self.group.push(b'+'),
                b'_' => self.group.push(b'/'),
                b'+' | b'/' | b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' => self.group.push(b),
                _ => continue,
            }
            if self.group.len() == BLOCK {
                self.flush(out)?;
            }
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut impl Write) -> Result<()> {
        const ENGINE: GeneralPurpose = GeneralPurpose::new(
            &alphabet::STANDARD,
            NO_PAD.with_decode_allow_trailing_bits(true),
        );
        if self.group.len() % 4 == 1 {
            self.group.pop();
        }
        let mut bytes = [0u8; BLOCK / 4 * 3];
        let n = ENGINE
            .decode_slice(&self.group, &mut bytes)
            .map_err(|_| invalid("Invalid embedded PDF"))?;
        out.write_all(&bytes[..n])?;
        self.group.clear();
        Ok(())
    }
}

fn embedded(mut input: impl BufRead) -> Result<Option<Pdf>> {
    let mut tag = Vec::new();
    while input.skip_until(b'<')? > 0 {
        tag.clear();
        input.read_until(b'>', &mut tag)?;
        let text = String::from_utf8_lossy(&tag);
        let Some(attrs) = attributes(&text) else {
            continue;
        };
        let accept = attribute(attrs, "mimecode")
            .is_none_or(|mime| mime.to_ascii_lowercase().starts_with("application/pdf"));
        let name = attribute(attrs, "filename").map(str::to_owned);
        let mut data = tempfile::spooled_tempfile(1024 * 1024);
        let mut decoder = Attachment::default();
        loop {
            let buf = input.fill_buf()?;
            if buf.is_empty() {
                return Ok(None);
            }
            let n = buf.iter().position(|b| *b == b'<').unwrap_or(buf.len());
            if n > 0 {
                if accept {
                    decoder.push(&buf[..n], &mut data)?;
                }
                input.consume(n);
                continue;
            }
            tag.clear();
            input.read_until(b'>', &mut tag)?;
            if tag.starts_with(b"</")
                && attributes(&String::from_utf8_lossy(&tag[2..])) == Some(">")
            {
                if accept && (decoder.present || !decoder.leading.is_empty()) {
                    decoder.flush(&mut data)?;
                    data.rewind()?;
                    return Ok(Some(Pdf {
                        bytes: Box::new(data),
                        embedded: true,
                        name,
                    }));
                }
                break;
            }
            if accept {
                decoder.push(&tag, &mut data)?;
            }
        }
    }
    Ok(None)
}

pub(super) fn read(mut source: impl Read + Seek) -> Result<Pdf> {
    if let Some(pdf) = embedded(BufReader::new(&mut source))? {
        return Ok(pdf);
    }
    // The fallback renderer needs random access to the full invoice tree.
    source.rewind()?;
    let mut data = zeroize::Zeroizing::new(Vec::new());
    source.read_to_end(&mut data)?;
    let xml = services::fetch_text(&data);
    let doc = roxmltree::Document::parse(&xml).map_err(|_| invalid("Invalid UBL XML"))?;
    let bytes = super::super::ubl::render(doc.root_element())?;
    Ok(Pdf {
        bytes: Box::new(Cursor::new(bytes)),
        embedded: false,
        name: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_reads_keep_the_first_pdf_and_raw_filename() {
        let xml = format!(
            r#"<Invoice><{TAG} mimeCode="text/plain">YQ==</{TAG}>
            <{TAG}> {} </{TAG}>
            <cbc:{TAG} FileName='A&amp;B.pdf' MIMEcode="application/pdf">JVBE
            Ri3__w==</cbc:{TAG}><{TAG}>Yg==</{TAG}></Invoice>"#,
            "\u{feff}\u{a0}"
        );
        for capacity in 1..=64 {
            let input = BufReader::with_capacity(capacity, xml.as_bytes());
            let mut pdf = embedded(input).unwrap().unwrap();
            let mut out = Vec::new();
            pdf.bytes.read_to_end(&mut out).unwrap();
            assert_eq!(out, b"%PDF-\xff\xff");
            assert_eq!(pdf.name.as_deref(), Some("A&amp;B.pdf"));
        }
    }

    #[test]
    fn decoder_keeps_partial_groups_across_blocks() {
        for size in [
            BLOCK / 4 * 3 - 1,
            BLOCK / 4 * 3,
            BLOCK / 4 * 3 + 1,
            BLOCK / 4 * 3 + 2,
        ] {
            let original: Vec<u8> = (0..size).map(|i| i as u8).collect();
            let encoded = base64::engine::general_purpose::STANDARD.encode(&original);
            let mut decoder = Attachment::default();
            let mut decoded = Vec::new();
            for chunk in encoded.as_bytes().chunks(73) {
                decoder.push(chunk, &mut decoded).unwrap();
            }
            decoder.flush(&mut decoded).unwrap();
            assert_eq!(original, decoded);
        }
    }

    #[test]
    fn no_matching_attachment_uses_invoice_renderer() {
        let xml =
            format!("<Invoice><ID>123</ID><{TAG} mimeCode='image/png'>YQ==</{TAG}></Invoice>");
        let mut pdf = read(Cursor::new(xml)).unwrap();
        assert!(!pdf.embedded);
        let mut prefix = [0; 5];
        pdf.bytes.read_exact(&mut prefix).unwrap();
        assert_eq!(&prefix, b"%PDF-");
        let truncated = format!("<Invoice><{TAG}>YWJj");
        assert!(read(Cursor::new(truncated)).is_err());
    }
}
