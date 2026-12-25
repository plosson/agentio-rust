use super::*;

pub(super) fn display(s: &str) -> &str {
    if let Some((tag, body)) = s.strip_prefix('<').and_then(|s| s.split_once('>'))
        && let Some(id) = tag.strip_prefix("untrusted-document-")
        && !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && let Some(inner) = body.strip_suffix(&format!("</{tag}>"))
    {
        return inner;
    }
    s
}
pub(super) fn list_item(row: &Value) -> String {
    let field = |k| text(row, k).trim_matches(js_space);
    let mut details = Vec::<String>::new();
    match text(row, "rel") {
        "mine" => details.push("mine".into()),
        "shared" => details.push(
            format!("shared {}", field("shared_with_you"))
                .trim_matches(js_space)
                .into(),
        ),
        _ => (),
    }
    let kind = if field("type_title").is_empty() {
        field("kind").split(',').next().unwrap_or_default()
    } else {
        field("type_title")
    };
    if !kind.is_empty() {
        details.push(display(kind).into())
    }
    if let Some(date) =
        dates::absolute_time(field("updated_at")).and_then(chrono::DateTime::from_timestamp_millis)
    {
        details.push(date.format("updated %Y-%m-%d %H:%M UTC").to_string())
    }
    if row["pinned"] == true {
        details.push("pinned".into())
    }
    if row["soft_deleted"] == true {
        details.push("deleted".into())
    }
    let line = details.join(" · ");
    let title = row
        .get("title")
        .filter(|v| !v.is_null())
        .map(js_label)
        .unwrap_or_default();
    [
        display(&title),
        &line,
        display(field("description")),
        field("slug"),
        field("url"),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n  ")
}
