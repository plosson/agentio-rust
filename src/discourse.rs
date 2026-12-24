use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles,
};
use serde_json::{Value, json};
fn get(c: &Value, path: &str) -> Result<Value> {
    let base = text(c, "baseUrl").trim_end_matches('/');
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(std::time::Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut response = agent
        .get(format!("{base}{path}"))
        .header("Api-Key", text(c, "apiKey"))
        .header("Api-Username", text(c, "username"))
        .header("Content-Type", "application/json")
        .call()
        .map_err(|_| Error("NETWORK_ERROR", "Cannot reach forum".into()))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(Error(
            match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            },
            format!("Discourse returned HTTP {status}"),
        ));
    }
    response
        .body_mut()
        .read_json()
        .map_err(|_| config("Invalid Discourse response"))
}
pub fn setup(store: &mut dyn crate::profiles::Target, a: &Args) -> Result<()> {
    let ask = |label: &str| -> Result<String> {
        let value = crate::cli::prompt(label, label == "API key")?;
        if value.trim().is_empty() {
            return Err(invalid(format!("Missing {label}")));
        }
        Ok(value.trim().into())
    };
    let url = ask("Forum URL")?;
    let key = ask("API key")?;
    let user = ask("Username")?;
    let c = json!({"baseUrl":url.trim_end_matches('/'),"apiKey":key,"username":user});
    get(&c, "/categories.json")?;

    profiles::add(
        store,
        a,
        "discourse",
        &user,
        c,
        Some(r#"Test with: agentio discourse list"#),
    )?;
    Ok(())
}
fn strip(s: &str, space: bool) -> String {
    let mut tag = false;
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                if space {
                    out.push(' ')
                }
            }
            _ if !tag => out.push(c),
            _ => (),
        }
    }
    if space {
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        out
    }
}
fn topic(t: &Value, categories: &[Value], index: Option<usize>) {
    let flags = ["pinned", "closed", "archived"]
        .into_iter()
        .filter(|k| t[*k] == true)
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if flags.is_empty() {
        String::new()
    } else {
        format!(" [{flags}]")
    };
    let pad = if let Some(i) = index {
        println!("[{}] {} | {}{suffix}", i + 1, t["id"], text(t, "title"));
        "    "
    } else {
        println!(
            "ID: {}\nTitle: {}{suffix}\nSlug: {}",
            t["id"],
            text(t, "title"),
            text(t, "slug")
        );
        ""
    };
    if let Some(c) = categories.iter().find(|c| c["id"] == t["category_id"]) {
        println!("{pad}Category: {}", text(c, "name"))
    }
    println!(
        "{pad}Posts: {} | Replies: {} | Views: {} | Likes: {}\n{pad}Created: {}",
        t["posts_count"],
        t["reply_count"],
        t["views"],
        t["like_count"],
        text(t, "created_at")
    );
    if index.is_none() || t["last_posted_at"] != t["created_at"] {
        println!("{pad}Last Post: {}", text(t, "last_posted_at"))
    }
    if index.is_some() {
        println!();
        return;
    }
    println!("---");
    for p in items(&t["post_stream"], "posts") {
        let author = p["display_username"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| text(p, "username"));
        println!(
            "\n[Post #{}] by {author} ({})\nLikes: {} | Replies: {}\n{}",
            p["post_number"],
            text(p, "created_at"),
            p["like_count"],
            p["reply_count"],
            strip(text(p, "cooked"), true)
        );
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    let c = ctx.credentials;
    let a = ctx.args;
    let v = get(c, "/categories.json")?;
    let categories = items(&v["category_list"], "categories");
    match ctx.op().as_str() {
        "categories" => {
            if categories.is_empty() {
                println!("No categories found")
            } else {
                println!("Categories ({})\n", categories.len())
            }
            for cat in categories {
                println!(
                    "[{}] {}{}\n    Slug: {}\n    Topics: {} | Posts: {}",
                    cat["id"],
                    text(cat, "name"),
                    if cat["parent_category_id"].as_i64().is_some_and(|n| n > 0) {
                        " (subcategory)"
                    } else {
                        ""
                    },
                    text(cat, "slug"),
                    cat["topic_count"],
                    cat["post_count"]
                );
                let raw = text(cat, "description");
                let desc = strip(raw, false);
                if !desc.is_empty() {
                    println!(
                        "    > {}{}",
                        desc.chars().take(100).collect::<String>(),
                        if raw.chars().count() > 100 { "..." } else { "" }
                    )
                }
                println!()
            }
        }
        "list" => {
            let mut path = if let Some(filter) = a.get("category") {
                let cat = categories
                    .iter()
                    .find(|cat| {
                        cat["slug"] == filter || text(cat, "name").eq_ignore_ascii_case(filter)
                    })
                    .ok_or_else(|| {
                        Error("NOT_FOUND", format!("Category \"{filter}\" not found"))
                    })?;
                format!("/c/{}/{}/l/latest.json", enc(text(cat, "slug")), cat["id"])
            } else {
                "/latest.json".into()
            };
            if let Some(n) = a.get("page") {
                let page = n.parse::<u32>().map_err(|_| invalid("Invalid page"))?;
                if page > 0 {
                    path.push_str(&format!("?page={page}"))
                }
            }
            let data = get(c, &path)?;
            let topics = items(&data["topic_list"], "topics");
            if topics.is_empty() {
                println!("No topics found")
            } else {
                println!("Topics ({})\n", topics.len())
            }
            for (i, t) in topics.iter().enumerate() {
                topic(t, categories, Some(i))
            }
        }
        "get" => {
            let id = a
                .arg(0)?
                .parse::<u64>()
                .map_err(|_| invalid("Expected topic ID"))?;
            topic(&get(c, &format!("/t/{id}.json"))?, categories, None)
        }
        _ => return Err(invalid("Unknown forum operation")),
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    get(c, "/categories.json")?;
    Ok(text(c, "baseUrl").into())
}
