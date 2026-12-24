use crate::{
    cli::*,
    google::{enc, items, text},
    plugins::Context,
    profiles,
};
use serde_json::{Value, json};
use std::collections::HashMap;

struct Client<'a> {
    agent: ureq::Agent,
    base: &'a str,
    key: &'a str,
    username: &'a str,
}
impl<'a> Client<'a> {
    fn new(c: &'a Value) -> Self {
        let base = text(c, "baseUrl");
        Self {
            agent: ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(std::time::Duration::from_secs(30)))
                .http_status_as_error(false)
                .build()
                .into(),
            base: base.strip_suffix('/').unwrap_or(base),
            key: text(c, "apiKey"),
            username: text(c, "username"),
        }
    }
    fn get(&self, path: &str) -> Result<Value> {
        let mut res = self
            .agent
            .get(format!("{}{path}", self.base))
            .header("Api-Key", self.key)
            .header("Api-Username", self.username)
            .header("Content-Type", "application/json")
            .call()
            .map_err(|_| {
                Error(
                    "NETWORK_ERROR",
                    "Failed to connect to Discourse: Request failed".into(),
                )
            })?;
        let status = res.status().as_u16();
        if !res.status().is_success() {
            let raw = res
                .body_mut()
                .with_config()
                .limit(1024 * 1024)
                .read_to_string()
                .unwrap_or_default();
            let fallback = || format!("Discourse API error: {status}");
            let mut message = match serde_json::from_str::<Value>(&raw) {
                Ok(data) => data["errors"]
                    .as_array()
                    .map(|errors| {
                        errors
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_else(fallback),
                Err(_) if !raw.is_empty() => raw,
                _ => fallback(),
            };
            if !self.key.is_empty() {
                message = message.replace(self.key, "[redacted]")
            }
            let code = match status {
                401 => "AUTH_FAILED",
                403 => "PERMISSION_DENIED",
                404 => "NOT_FOUND",
                429 => "RATE_LIMITED",
                _ => "API_ERROR",
            };
            return Err(Error(code, message));
        }
        res.body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_json()
            .map_err(|_| {
                Error(
                    "NETWORK_ERROR",
                    "Failed to connect to Discourse: Invalid JSON response".into(),
                )
            })
    }
    fn categories(&self) -> Result<Vec<Value>> {
        let mut data = self.get("/categories.json")?;
        match data
            .pointer_mut("/category_list/categories")
            .map(Value::take)
        {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err(Error("API_ERROR", "Invalid Discourse category list".into())),
        }
    }
}

pub fn setup(store: &mut dyn profiles::Target, a: &Args) -> Result<()> {
    eprintln!("For example https://meta.discourse.org");
    let base = server_answer("Forum URL", &prompt("? Forum URL", false)?)?;
    eprintln!("Create an API key");
    eprintln!("  1. Go to your Discourse admin panel");
    eprintln!("     {base}/admin/api/keys");
    eprintln!("  2. Click \"New API Key\"");
    eprintln!("  3. Description: \"agentio CLI\"");
    eprintln!("  4. User Level: Choose your user or \"All Users\" for admin access");
    eprintln!("  5. Scope: \"Read\" (or \"Read, Write\" if you plan to create topics later)");
    eprintln!("  6. Click \"Save\" and copy the API key");
    let key = prompt("? API key", true)?;
    if key.is_empty() {
        return Err(invalid("API key is required"));
    }
    eprintln!("The user the API key acts as");
    let user = prompt("? Username", false)?;
    if user.is_empty() {
        return Err(invalid("Username is required"));
    }
    eprintln!("Validating credentials...");
    let c = json!({"baseUrl":base,"apiKey":key,"username":user});
    Client::new(&c).categories().map_err(|e|match e.0{
        "AUTH_FAILED"=>Error("AUTH_FAILED","Invalid API key or username. Please check your credentials.\nSuggestion: Make sure the API key is active and the username matches".into()),
        "NETWORK_ERROR"=>Error("NETWORK_ERROR",format!("Cannot connect to {base}\nSuggestion: Check the URL and your network connection")),
        _=>e,
    })?;
    eprintln!("Connected to {base}\nAuthenticated as {user}");
    profiles::add(
        store,
        a,
        "discourse",
        &user,
        c,
        Some("Test with: agentio discourse list"),
    )?;
    Ok(())
}
fn strip(mut s: &str, space: bool) -> String {
    let mut out = String::new();
    while let Some((before, rest)) = s.split_once('<') {
        let Some((_, tail)) = rest.split_once('>') else {
            break;
        };
        out.push_str(before);
        if space {
            out.push(' ')
        }
        s = tail;
    }
    out.push_str(s);
    if space {
        out.split(|c: char| c.is_whitespace() || c == '\u{feff}')
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        out
    }
}
pub fn topic_id(a: &Args) -> Result<String> {
    let id = decimal_prefix(a.arg(0)?);
    if id == "NaN" {
        return Err(invalid("Topic ID must be a number"));
    }
    Ok(id)
}
fn names(rows: &[Value]) -> HashMap<i64, &str> {
    rows.iter()
        .filter_map(|row| Some((row["id"].as_i64()?, text(row, "name"))))
        .collect()
}
fn topic(t: &Value, categories: &HashMap<i64, &str>, index: Option<usize>) {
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
    if let Some(name) = t["category_id"]
        .as_i64()
        .and_then(|id| categories.get(&id))
        .filter(|n| !n.is_empty())
    {
        println!("{pad}Category: {name}")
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
    let client = Client::new(ctx.credentials);
    let a = ctx.args;
    match ctx.op().as_str() {
        "categories" => {
            let categories = client.categories()?;
            if categories.is_empty() {
                println!("No categories found")
            } else {
                println!("Categories ({})\n", categories.len())
            }
            for cat in &categories {
                println!(
                    "[{}] {}{}\n    Slug: {}\n    Topics: {} | Posts: {}",
                    cat["id"],
                    text(cat, "name"),
                    if cat["parent_category_id"].as_i64().is_some_and(|n| n != 0) {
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
                        String::from_utf16_lossy(
                            &desc.encode_utf16().take(100).collect::<Vec<_>>()
                        ),
                        if raw.encode_utf16().count() > 100 {
                            "..."
                        } else {
                            ""
                        }
                    )
                }
                println!()
            }
        }
        "list" => {
            let mut categories = Vec::new();
            let mut path = if let Some(filter) = a.get("category").filter(|s| !s.is_empty()) {
                categories = client.categories()?;
                let lower = filter.to_lowercase();
                let cat = categories
                    .iter()
                    .find(|cat| cat["slug"] == filter || text(cat, "name").to_lowercase() == lower)
                    .ok_or_else(|| {
                        Error("NOT_FOUND", format!("Category \"{filter}\" not found"))
                    })?;
                format!("/c/{}/{}/l/latest.json", enc(text(cat, "slug")), cat["id"])
            } else {
                "/latest.json".into()
            };
            let page = decimal_prefix(a.get("page").unwrap_or("0"));
            if page != "NaN" && page != "0" && !page.starts_with('-') {
                path.push_str(&format!("?page={page}"));
            }
            let data = client.get(&path)?;
            if categories.is_empty() {
                categories = client.categories()?
            }
            let categories = names(&categories);
            let topics = items(&data["topic_list"], "topics");
            if topics.is_empty() {
                println!("No topics found")
            } else {
                println!("Topics ({})\n", topics.len())
            }
            for (i, t) in topics.iter().enumerate() {
                topic(t, &categories, Some(i))
            }
        }
        "get" => {
            let id = topic_id(a)?;
            let data = client.get(&format!("/t/{id}.json"))?;
            topic(&data, &names(&client.categories()?), None)
        }
        _ => return Err(invalid("Unknown forum operation")),
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let client = Client::new(c);
    client.categories()?;
    Ok(client.base.into())
}
