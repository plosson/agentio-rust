// Marked resolves an outer run before tokenizing its contents. CommonMark
// instead pairs the nearest matching delimiters from the inside out.
fn run(s: &str, marker: char) -> usize {
    s.len() - s.trim_start_matches(marker).len()
}

// Return the byte length of the matched span and its outer delimiter width.
fn pair(s: &str, marker: char) -> Option<(usize, usize)> {
    let left = run(s, marker);
    let mut pos = left;
    if s[pos..].starts_with(char::is_whitespace) {
        return None;
    }
    let mut needed = left;
    let mut deferred = 0;
    while let Some(offset) = s[pos..].find(marker) {
        pos += offset;
        let right = run(&s[pos..], marker);
        let end = pos + right;
        let can_close = !s[..pos].ends_with(char::is_whitespace);
        let can_open = end < s.len() && !s[end..].starts_with(char::is_whitespace);
        if can_open && !can_close {
            needed += right;
        } else if can_close {
            // Tildes count as ordinary text in GFM emphasis. A run
            // between words can face either way, subject to the rule of three.
            if can_open && marker == '_' {
                pos = end;
                continue;
            }
            if can_open && left % 3 != 0 && (left + right) % 3 == 0 {
                deferred += right;
            } else if right >= needed {
                let used = right.min(needed + deferred);
                let width = if left.min(used) % 2 == 0 { 2 } else { 1 };
                return Some((pos + used, width));
            } else {
                needed -= right;
            }
        }
        pos = end;
    }
    None
}

fn strike(s: &str) -> Option<(usize, usize)> {
    let n = run(s, '~');
    if !(1..=2).contains(&n) || s[n..].starts_with(' ') {
        return None;
    }
    let close = n + s[n..].find('~')?;
    (run(&s[close..], '~') == n && !s[..close].ends_with(' ')).then_some((close + n, n))
}

fn write(mut s: &str, marker: char, caption: bool, out: &mut String) {
    while !s.is_empty() {
        let span = if s.starts_with(marker) {
            pair(s, marker)
                .map(|(end, width)| (end, width, if width == 1 { "em" } else { "strong" }))
        } else {
            strike(s).map(|(end, width)| (end, width, "del"))
        };
        if let Some((end, width, tag)) = span {
            let inner = &s[width..end - width];
            if caption {
                // Marked uses the token's text, including any nested markers.
                out.push_str(inner);
            } else {
                out.push_str(&format!("<{tag}>"));
                write(inner, marker, false, out);
                out.push_str(&format!("</{tag}>"));
            }
            s = &s[end..];
        } else {
            let ch = s.chars().next().unwrap();
            out.push(ch);
            s = &s[ch.len_utf8()..];
        }
    }
}

// Limit rescanning and recursion on unusually long runs. Only plain words
// and delimiter runs can take this path. Links, HTML and escapes remain
// with the main inline parser.
pub(super) fn overlapping(s: &str, width: usize, caption: bool) -> Option<String> {
    let marker = s.chars().next()?;
    if s.len() > 4096 || !matches!(marker, '*' | '_') || !s.ends_with(marker) {
        return None;
    }
    if s.matches([marker, '~']).take(65).count() > 64 {
        return None;
    }
    if !s
        .chars()
        .all(|c| c == marker || c == '~' || c == ' ' || c.is_alphanumeric())
    {
        return None;
    }
    if pair(s, marker) == Some((s.len(), width)) {
        // Keep CommonMark events when both parsers agree on this layer.
        // For alt text only the outer delimiter is removed.
        return caption.then(|| s[width..s.len() - width].to_owned());
    }
    let mut out = String::new();
    write(s, marker, caption, &mut out);
    Some(out)
}
