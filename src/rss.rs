use crate::cli::*;
use roxmltree::{Document, Node};
use std::time::Duration;

fn fetch(url: &str) -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .build()
        .into();
    agent
        .get(url)
        .header("User-Agent", "agentio-rss/1.0")
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .ok()
}
fn advertised(html: &str, base: &str) -> Option<String> {
    for el in html
        .split("<link")
        .skip(1)
        .filter_map(|s| s.split_once('>').map(|v| v.0))
    {
        if !el.contains("alternate")
            || !(el.contains("application/rss+xml") || el.contains("application/atom+xml"))
        {
            continue;
        }
        let href = el.split_once("href=")?.1;
        let quote = href.chars().next()?;
        if !matches!(quote, '\'' | '"') {
            continue;
        }
        let link = href[1..].split_once(quote)?.0;
        return Some(if link.starts_with('/') {
            format!("{}{link}", crate::keys::origin(base).ok()?)
        } else if link.starts_with("http") {
            link.into()
        } else {
            format!("{base}/{link}")
        });
    }
    None
}
fn discover(input: &str) -> Result<(String, String)> {
    let base = input.trim().trim_end_matches('/');
    let base = if base.starts_with("http://") || base.starts_with("https://") {
        base.to_owned()
    } else {
        format!("https://{base}")
    };
    let mut urls = vec![base.clone()];
    urls.extend(
        [
            "feed",
            "feed.xml",
            "rss",
            "rss.xml",
            "atom.xml",
            "index.xml",
            "feed/atom",
            "feed/rss",
        ]
        .map(|p| format!("{base}/{p}")),
    );
    while !urls.is_empty() {
        let url = urls.remove(0);
        let Some(body) = fetch(&url) else { continue };
        if Document::parse(&body)
            .is_ok_and(|d| matches!(d.root_element().tag_name().name(), "rss" | "feed" | "RDF"))
        {
            return Ok((url, body));
        }
        if url == base
            && let Some(link) = advertised(&body, &base)
            && link != base
        {
            urls.insert(0, link);
        }
    }
    Err(Error(
        "NOT_FOUND",
        format!(
            "Could not find RSS feed for: {input}\nSuggestion: Try providing the direct feed URL instead"
        ),
    ))
}
fn text<'a>(node: Node<'a, '_>, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        node.children()
            .find(|c| c.tag_name().name() == *name)
            .and_then(|n| n.text().or_else(|| n.attribute("href")))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}
fn strip_tags(value: &str) -> String {
    let mut html = false;
    value
        .chars()
        .filter(|c| match c {
            '<' => {
                html = true;
                false
            }
            '>' => {
                html = false;
                false
            }
            _ => !html,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}
pub fn run(a: &Args, op: &str) -> Result<()> {
    let (url, body) = discover(a.arg(0)?)?;
    let doc = Document::parse(&body).map_err(|_| invalid("Invalid RSS feed format"))?;
    let root = doc.root_element();
    let feed = root
        .children()
        .find(|n| n.has_tag_name("channel"))
        .unwrap_or(root);
    let title = text(feed, &["title"]).unwrap_or("Untitled Feed");
    let mut items: Vec<_> = root
        .descendants()
        .filter(|n| matches!(n.tag_name().name(), "item" | "entry"))
        .collect();
    if op == "info" {
        println!("Title: {title}\nFeed URL: {url}");
        for (field, label) in [
            ("description", "Description"),
            ("link", "Site"),
            ("language", "Language"),
            ("lastBuildDate", "Last Updated"),
        ] {
            if let Some(v) = text(feed, &[field]) {
                println!("{label}: {v}");
            }
        }
        println!("Articles: {}", items.len());
        return Ok(());
    }
    let list = op == "articles";
    if list {
        if let Some(s) = a.get("since") {
            let since = s
                .parse::<chrono::NaiveDate>()
                .map_err(|_| invalid("Invalid date"))?;
            items.retain(|n| {
                text(*n, &["pubDate", "published", "updated"]).is_none_or(|s| {
                    chrono::DateTime::parse_from_rfc2822(s)
                        .or_else(|_| chrono::DateTime::parse_from_rfc3339(s))
                        .is_ok_and(|d| d.naive_utc().date() >= since)
                })
            });
        }
        items.truncate(
            a.get("limit")
                .unwrap_or("20")
                .parse()
                .map_err(|_| invalid("Invalid limit"))?,
        );
        if items.is_empty() {
            println!("No articles found");
            return Ok(());
        }
        println!("Articles from {title} ({})\n", items.len());
    } else {
        let id = a.arg(1)?;
        items.retain(|n| {
            text(*n, &["guid", "id", "link", "title"]) == Some(id)
                || text(*n, &["link"]) == Some(id)
        });
        items.truncate(1);
        if items.is_empty() {
            return Err(Error("NOT_FOUND", format!("Article not found: {id}")));
        }
    }
    for (i, n) in items.into_iter().enumerate() {
        let title = text(n, &["title"]).unwrap_or("Untitled");
        if list {
            println!("[{}] {title}", i + 1);
        } else {
            println!("Title: {title}");
        }
        let indent = if list { "    " } else { "" };
        for (label, v) in [
            (
                "Author",
                text(n, &["creator", "author"]).or_else(|| {
                    n.descendants()
                        .find(|n| n.has_tag_name("name"))
                        .and_then(|n| n.text())
                }),
            ),
            ("Date", text(n, &["pubDate", "published", "updated"])),
            ("Link", text(n, &["link"])),
        ] {
            if let Some(value) = v {
                println!("{indent}{label}: {value}");
            }
        }
        if list {
            if let Some(desc) = text(n, &["description", "summary", "content"]) {
                let d = strip_tags(desc);
                println!(
                    "    > {}{}",
                    d.chars().take(150).collect::<String>(),
                    if d.chars().count() > 150 { "..." } else { "" }
                );
            }
            println!();
        } else {
            let cats = n
                .children()
                .filter(|n| n.has_tag_name("category"))
                .filter_map(|n| n.text().or_else(|| n.attribute("term")))
                .collect::<Vec<_>>();
            if !cats.is_empty() {
                println!("Categories: {}", cats.join(", "));
            }
            println!(
                "---\n{}",
                text(n, &["encoded", "content", "description", "summary"])
                    .unwrap_or("No content available")
            );
        }
    }
    Ok(())
}
