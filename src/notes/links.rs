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
    // A bare link consumes a parenthesized run through its first close.
    // Further trailing parentheses belong to the surrounding prose.
    let mut open = false;
    for (i, c) in host.char_indices() {
        match c {
            '<' => break,
            '(' => open = true,
            ')' if open => open = false,
            ')' | '?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '\'' | '"' | '~' => continue,
            _ => {}
        }
        if !open {
            end = prefix.len() + i + c.len_utf8();
        }
    }
    // Marked leaves trailing HTML entities outside the link, even when
    // punctuation such as a full stop follows the semicolon.
    while s[end..].starts_with(';') {
        let start = s[..end]
            .trim_end_matches(|c: char| c.is_ascii_alphanumeric())
            .len();
        if start == end || !s[..start].ends_with('&') {
            break;
        }
        end = s[..start - 1]
            .trim_end_matches(['?', '!', '.', ',', ':', ';', '*', '_', '\'', '"', '~'])
            .len();
    }
    Some(end)
}

// Returns the domain length using Marked's GFM email rule. The last label
// must end in an alphanumeric character not followed by '-' or '_'.
fn domain_len(domain: &str) -> Option<usize> {
    let mut dot = false;
    let mut label = 0;
    let mut end = None;
    for (i, b) in domain.bytes().enumerate() {
        if b == b'.' && label > 0 {
            dot = true;
            label = 0;
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            label += 1;
            if dot
                && b.is_ascii_alphanumeric()
                && !matches!(domain.as_bytes().get(i + 1), Some(b'-' | b'_'))
            {
                end = Some(i + 1);
            }
        } else {
            break;
        }
    }
    end
}

fn next_link(word: &str) -> Option<(std::ops::Range<usize>, &'static str)> {
    let mut local = 0;
    for (i, ch) in word.char_indices() {
        if ch == '@'
            && local < i
            && let Some(n) = domain_len(&word[i + 1..])
        {
            return Some((local..i + 1 + n, "mailto:"));
        }
        if !ch.is_ascii_alphanumeric() && !"._+-".contains(ch) {
            local = i + ch.len_utf8();
        }
        if matches!(ch, 'h' | 'H' | 'f' | 'F' | 'w')
            && let Some(n) = url_len(&word[i..])
        {
            let prefix = if word[i..].starts_with("www.") {
                "http://"
            } else {
                ""
            };
            return Some((i..i + n, prefix));
        }
    }
    None
}

pub(super) fn autolink(text: &str, raw: bool) -> String {
    let plain = |s: &str| if raw { s.to_owned() } else { escape(s) };
    let mut out = String::new();
    for token in text.split_inclusive(crate::cli::js_space) {
        let mut tail = token;
        while let Some((range, prefix)) = next_link(tail.trim_end_matches(crate::cli::js_space)) {
            let label = &tail[range.clone()];
            out.push_str(&plain(&tail[..range.start]));
            out.push_str(&format!(
                "<a href=\"{prefix}{}\">{}</a>",
                href(label),
                escape(label)
            ));
            tail = &tail[range.end..];
        }
        out.push_str(&plain(tail));
    }
    out
}
