//! Naming rules shared by Slack, Google Chat and Gmail downloads.
use crate::cli::js_space;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

pub(crate) fn safe(raw: &str, sender: bool) -> String {
    let cleaned = raw
        .nfc()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect::<String>();
    let cleaned = cleaned
        .split(js_space)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let name = cleaned.trim_start_matches('.').trim_end_matches([' ', '.']);
    if name.is_empty() {
        return if sender { "unknown" } else { "attachment" }.into();
    }
    let limit = if sender { 60 } else { 120 };
    let mut name = if name.encode_utf16().count() > limit {
        let ext = name
            .rfind('.')
            .map(|i| &name[i..])
            .filter(|s| s.encode_utf16().count() <= 10)
            .unwrap_or("");
        let mut budget = limit - ext.encode_utf16().count();
        let stem = name
            .chars()
            .take_while(|c| {
                if let Some(left) = budget.checked_sub(c.len_utf16()) {
                    budget = left;
                    true
                } else {
                    false
                }
            })
            .collect::<String>();
        format!("{}{ext}", stem.trim_end_matches(js_space))
    } else {
        name.to_owned()
    };
    if sender {
        name = name.replace(' ', "-")
    }
    name
}

pub(crate) fn unique(base: &str, used: &mut HashSet<String>) -> String {
    let mut name = base.to_owned();
    let mut n = 2;
    while !used.insert(name.to_lowercase()) {
        name = match base.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({n}).{ext}"),
            _ => format!("{base} ({n})"),
        };
        n += 1;
    }
    name
}
