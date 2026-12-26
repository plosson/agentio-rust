use crate::cli::*;
use chrono::{DateTime, Utc};
mod transport;
use transport::Client;

mod entities;
mod parse;
use parse::{Article, Feed, Field};

fn parse_error(detail: &str) -> Error {
    Error(
        "API_ERROR",
        format!("Failed to parse feed: {detail}\nSuggestion: Verify the feed URL is valid"),
    )
}

impl Client {
    fn discover(&self, input: &str) -> Result<String> {
        let mut base = input.trim_matches(js_space).to_owned();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            base.insert_str(0, "https://")
        }
        if base.ends_with('/') {
            base.pop();
        }
        if self.read(&base).is_ok() {
            return Ok(base);
        }
        if let Ok(html) = self.html(&base)
            && let Some(link) = advertised(&html, &base)
            && self.read(&link).is_ok()
        {
            return Ok(link);
        }
        for suffix in [
            "feed",
            "feed.xml",
            "rss",
            "rss.xml",
            "atom.xml",
            "index.xml",
            "feed/atom",
            "feed/rss",
        ] {
            let url = format!("{base}/{suffix}");
            if self.read(&url).is_ok() {
                return Ok(url);
            }
        }
        Err(Error(
            "NOT_FOUND",
            format!(
                "Could not find RSS feed for: {input}\nSuggestion: Try providing the direct feed URL instead"
            ),
        ))
    }

    fn get_info(&self, input: &str) -> Result<(String, Feed)> {
        let url = self.discover(input)?;
        let feed = self.read(&url)?;
        Ok((url, feed))
    }
}

fn advertised(html: &str, base: &str) -> Option<String> {
    // Inspect the original attributes so a relative href keeps its spelling.
    let lower = html.to_ascii_lowercase();
    for (offset, _) in lower.match_indices("<link") {
        let end = offset + lower[offset..].find('>')?;
        let tag = &lower[offset..end];
        if !tag.contains("rel=\"alternate\"") && !tag.contains("rel='alternate'") {
            continue;
        }
        let raw = &html[offset..end];
        if ![
            "application/rss+xml",
            "application/atom+xml",
            "application/feed+json",
        ]
        .iter()
        .any(|ty| raw.contains(ty))
        {
            continue;
        }
        let Some(link) = tag.match_indices("href=").find_map(|(pos, _)| {
            let href = &raw[pos + 5..];
            let quoted = href.strip_prefix(['\'', '"'])?;
            let (value, _) = quoted.split_once(['\'', '"'])?;
            (!value.is_empty()).then_some(value)
        }) else {
            continue;
        };
        return Some(if link.starts_with('/') {
            format!(
                "{}{link}",
                url::Url::parse(base).ok()?.origin().ascii_serialization()
            )
        } else if link.starts_with("http") {
            link.into()
        } else {
            format!("{base}/{link}")
        });
    }
    None
}

fn date(raw: &str) -> Option<DateTime<Utc>> {
    // Keep --since, Atom timestamps and Dublin Core dates on the same
    // calendar, including local time and named legacy offsets. Some RSS
    // publishers include an incorrect weekday before an RFC-style date.
    dates::date_millis(raw)
        .or_else(|| {
            let (weekday, date) = raw.trim_matches(js_space).split_once(", ")?;
            if !weekday.chars().all(|c| c.is_ascii_alphabetic()) {
                return None;
            }
            dates::date_millis(date)
        })
        .and_then(DateTime::from_timestamp_millis)
}

fn list(mut items: Vec<Article>, a: &Args, title: &Field) -> Result<()> {
    if let Some(raw) = a.get("since").filter(|s| !s.is_empty()) {
        let since = date(raw);
        items.retain(|item| {
            item.date.is_empty()
                || item
                    .date
                    .text()
                    .ok()
                    .and_then(date)
                    .zip(since)
                    .is_some_and(|(d, cutoff)| d >= cutoff)
        });
    }
    // Array.slice(0, parseInt(limit, 10)) counts negative ends from the tail.
    let end = decimal_prefix(a.get("limit").unwrap_or("20"))
        .parse::<f64>()
        .unwrap_or_default() as isize;
    items.truncate(if end < 0 {
        items.len().saturating_sub(end.unsigned_abs())
    } else {
        end as usize
    });
    if items.is_empty() {
        println!("No articles found");
        return Ok(());
    }
    println!("Articles from {} ({})\n", title.text()?, items.len());
    for (i, item) in items.iter().enumerate() {
        println!("[{}] {}", i + 1, item.title.text()?);
        item.metadata("    ")?;
        if !item.description.is_empty() {
            let mut units = item.description.encode_utf16();
            let excerpt = String::from_utf16_lossy(&units.by_ref().take(150).collect::<Vec<_>>());
            println!(
                "    > {excerpt}{}",
                if units.next().is_some() { "..." } else { "" }
            );
        }
        println!()
    }
    Ok(())
}

impl Article {
    fn metadata(&self, indent: &str) -> Result<()> {
        for (label, v) in [
            ("Author", &self.author),
            ("Date", &self.date),
            ("Link", &self.link),
        ] {
            if !v.is_empty() {
                println!("{indent}{label}: {}", v.text()?)
            }
        }
        Ok(())
    }
}

pub fn run(a: &Args, op: &str) -> Result<()> {
    let client = Client::new()?;
    let input = a.arg(0)?;
    let (url, feed) = client.get_info(input)?;
    match op {
        "info" => {
            println!("Title: {}\nFeed URL: {url}", feed.title.text()?);
            for (label, value) in [
                ("Description", feed.description),
                ("Site", feed.link),
                ("Language", feed.language),
                ("Last Updated", feed.updated),
            ] {
                if !value.is_empty() {
                    println!("{label}: {}", value.text()?)
                }
            }
            println!("Articles: {}", feed.items.len())
        }
        "articles" => {
            // The reference obtains feed metadata before independently listing articles.
            let (_, latest) = client.get_info(input)?;
            list(latest.items, a, &feed.title)?
        }
        "get" => {
            let id = a.arg(1)?;
            let item = feed.items.iter().find(|item| {
                    item.id.text().ok() == Some(id)
                        || (!item.link.is_empty() && item.link.text().ok() == Some(id))
                })
                .ok_or_else(||Error("NOT_FOUND",format!("Article not found: {id}\nSuggestion: Use \"agentio rss articles\" to list available articles")))?;
            println!("Title: {}", item.title.text()?);
            item.metadata("")?;
            if !item.categories.is_empty() {
                let labels = item
                    .categories
                    .iter()
                    .map(Option::as_deref)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| Error("UNKNOWN_ERROR", "No default value".into()))?;
                println!("Categories: {}", labels.join(", "))
            }
            println!(
                "---\n{}",
                if !item.content.is_empty() {
                    &item.content
                } else if !item.description.is_empty() {
                    &item.description
                } else {
                    "No content available"
                }
            )
        }
        _ => return Err(invalid("Unknown RSS command")),
    }
    Ok(())
}
