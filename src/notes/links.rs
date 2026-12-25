use super::markdown::escape;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

// Marked uses encodeURI, leaving existing percent escapes intact.
pub(super) fn href(s: &str) -> String {
    const ESC: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'<')
        .add(b'>')
        .add(b'[')
        .add(b']')
        .add(b'\\')
        .add(b'^')
        .add(b'`')
        .add(b'{')
        .add(b'|')
        .add(b'}');
    utf8_percent_encode(s, ESC).to_string()
}

fn url_len(s: &str) -> Option<usize> {
    let prefix = ["https://", "http://", "ftp://", "www."]
        .into_iter()
        .find(|p| {
            (*p != "www." || s.starts_with("www."))
                && s.get(..p.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(p))
        })?;
    let host = &s[prefix.len()..];
    if !host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let mut end = prefix.len();
    let mut open = 0;
    for (i, c) in host.char_indices() {
        match c {
            '<' => break,
            '(' => open += 1,
            ')' if open > 0 => open -= 1,
            ')' | '?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '\'' | '"' | '~' => continue,
            _ => {}
        }
        if open == 0 {
            end = prefix.len() + i + c.len_utf8();
        }
    }
    Some(end)
}

fn email_range(s: &str) -> Option<std::ops::Range<usize>> {
    let (left, right) = s.split_once('@')?;
    let start = left
        .trim_end_matches(|c: char| c.is_ascii_alphanumeric() || "._+-".contains(c))
        .len();
    if start == left.len() {
        return None;
    }
    let mut domain_len = 0;
    for part in right.split('.') {
        let n = part
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || b"-_".contains(c))
            .count();
        if n == 0 || !part.as_bytes()[n - 1].is_ascii_alphanumeric() {
            break;
        }
        domain_len += n + 1;
        if n < part.len() {
            break;
        }
    }
    let end = left.len() + domain_len;
    (domain_len > 1 && s[left.len() + 1..end].contains('.')).then_some(start..end)
}

pub(super) fn autolink(text: &str, raw: bool) -> String {
    let plain = |s: &str| if raw { s.to_owned() } else { escape(s) };
    let mut out = String::new();
    for token in text.split_inclusive(crate::cli::js_space) {
        let word = token.trim_end_matches(crate::cli::js_space);
        let (range, prefix) = if let Some((i, len)) = word
            .char_indices()
            .find_map(|(i, _)| url_len(&word[i..]).map(|len| (i, len)))
        {
            let prefix = if word[i..].starts_with("www.") {
                "http://"
            } else {
                ""
            };
            (i..i + len, prefix)
        } else if let Some(range) = email_range(word) {
            (range, "mailto:")
        } else {
            out.push_str(&plain(token));
            continue;
        };
        let label = &word[range.clone()];
        out.push_str(&plain(&token[..range.start]));
        out.push_str(&format!(
            "<a href=\"{prefix}{}\">{}</a>",
            href(label),
            escape(label)
        ));
        out.push_str(&plain(&token[range.end..]));
    }
    out
}
