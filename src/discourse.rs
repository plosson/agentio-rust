use crate::services::fields::{
    Fields,
    Shape::{self, Keep, Object, Rows},
};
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
    key: String,
    username: String,
}
impl<'a> Client<'a> {
    fn new(c: &'a Value) -> Result<Self> {
        let base = crate::services::profile_base(c, "discourse")?;
        Ok(Self {
            agent: crate::services::http_agent(std::time::Duration::from_secs(30)),
            base,
            key: js_field(c, "apiKey"),
            username: js_field(c, "username"),
        })
    }
    fn get(&self, path: &str, collection: Collection) -> Result<Value> {
        let network = |reason: &str| {
            Error(
                "NETWORK_ERROR",
                format!("Failed to connect to Discourse: {reason}"),
            )
        };
        let url = format!("{}{path}", self.base);
        url::Url::parse(&url).map_err(|_| network("fetch() URL is invalid"))?;
        let key = crate::services::fetch_header(&self.key)
            .ok_or_else(|| network("Header 'Api-Key' has invalid value"))?;
        let username = crate::services::fetch_header(&self.username)
            .ok_or_else(|| network("Header 'Api-Username' has invalid value"))?;
        let mut res = crate::services::follow_redirects(
            "GET",
            &url,
            std::time::Duration::from_secs(30),
            crate::services::FETCH_REDIRECT_LIMIT,
            |_, url, authorized, remaining| {
                let mut req = self
                    .agent
                    .get(url)
                    .header("Content-Type", "application/json");
                if authorized {
                    req = req
                        .header_raw("Api-Key", &key)
                        .header_raw("Api-Username", &username);
                }
                req.config()
                    .timeout_global(Some(remaining))
                    .build()
                    .call()
                    .map_err(|e| {
                        network(
                            &crate::services::fetch_reason(url, e)
                                .unwrap_or_else(|| "Request failed".into()),
                        )
                    })
            },
        )?;
        let status = res.status().as_u16();
        let success = res.status().is_success();
        let limit = if success {
            64 * 1024 * 1024
        } else {
            1024 * 1024
        };
        let bytes = crate::services::response_bytes(res.body_mut(), limit, "Discourse")
            .map_err(|e| network(&e.1))?;
        let body = crate::services::fetch_text(&bytes);
        if !success {
            let raw = body.into_owned();
            let fallback = || format!("Discourse API error: {status}");
            let mut message = match Object(&[("errors", Keep)])
                .read(raw.trim_start_matches([' ', '\t', '\n', '\r']))
            {
                Ok(data) if data["errors"].is_array() => js_join(items(&data, "errors"), ", "),
                Ok(data) if data.is_null() || js_truthy(&data["errors"]) => raw,
                Err(_) if !raw.is_empty() => raw,
                _ => fallback(),
            };
            if !self.key.is_empty() {
                message = message.replace(&self.key, "[redacted]")
            }
            return Err(Error(crate::services::http_code(status), message));
        }
        let body = body.as_ref();
        // Bun's Response.json() rejects a null body on these statuses,
        // while a zero-length 200 response decodes to JSON null.
        if matches!(status, 204 | 205) {
            return Err(network("Unexpected end of JSON input"));
        }
        if body.is_empty() {
            return Ok(Value::Null);
        }
        collection
            .shape()
            .read(body.trim_start_matches([' ', '\t', '\n', '\r']))
            .map_err(|e| {
                let mut reason = crate::services::json_parse_error(body, &e);
                if !self.key.is_empty() {
                    reason = reason.replace(&self.key, "[redacted]")
                }
                network(&reason)
            })
    }
    fn categories(&self) -> Result<Vec<Value>> {
        let mut data = self.get("/categories.json", Collection::Categories)?;
        Collection::Categories.rows(&data)?;
        let Value::Array(categories) = data["category_list"]["categories"].take() else {
            unreachable!("validated category array")
        };
        Ok(categories)
    }
}

fn method_error(method: &str, args: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!("{method} is not a function. (In '{method}({args})', '{method}' is undefined)"),
    )
}

fn required<'a>(value: Option<&'a Value>, expression: &str) -> Result<&'a Value> {
    value
        .filter(|v| !v.is_null())
        .ok_or_else(|| js_missing_object(value, expression))
}

// Bun maps the entire collection before rendering. A null element or bad
// poster list fails the request even if earlier records were usable.
#[derive(Clone, Copy)]
enum Collection {
    Categories,
    Topics,
    Posts,
}
impl Collection {
    // Ignore unrelated plugin data and the server's full stream of post IDs.
    // The reference renders the supplied posts in order, without fetching
    // missing numbers. Poster rows are validated even though not printed.
    fn shape(self) -> Shape {
        const CATEGORY: Fields = &[
            ("id", Keep),
            ("name", Keep),
            ("slug", Keep),
            ("description", Keep),
            ("parent_category_id", Keep),
            ("topic_count", Keep),
            ("post_count", Keep),
        ];
        const POST: Fields = &[
            ("username", Keep),
            ("display_username", Keep),
            ("post_number", Keep),
            ("created_at", Keep),
            ("like_count", Keep),
            ("reply_count", Keep),
            ("cooked", Keep),
        ];
        const TOPIC: Fields = &[
            ("id", Keep),
            ("title", Keep),
            ("slug", Keep),
            ("category_id", Keep),
            ("posts_count", Keep),
            ("reply_count", Keep),
            ("views", Keep),
            ("like_count", Keep),
            ("created_at", Keep),
            ("last_posted_at", Keep),
            ("pinned", Keep),
            ("closed", Keep),
            ("archived", Keep),
            ("posters", Rows(&[])),
            ("post_stream", Object(&[("posts", Rows(POST))])),
        ];
        match self {
            Self::Categories => {
                Object(&[("category_list", Object(&[("categories", Rows(CATEGORY))]))])
            }
            Self::Topics => Object(&[("topic_list", Object(&[("topics", Rows(TOPIC))]))]),
            Self::Posts => Object(TOPIC),
        }
    }

    fn rows(self, data: &Value) -> Result<&[Value]> {
        let (root, parent, key, callback) = match self {
            Self::Categories => (
                r#"(await this.request("GET", "/categories.json"))"#,
                "category_list",
                "categories",
                "(cat) => this.parseCategory(cat)",
            ),
            Self::Topics => (
                "data",
                "topic_list",
                "topics",
                "(topic) => this.parseTopic(topic)",
            ),
            Self::Posts => ("data", "post_stream", "posts", "(p) => this.parsePost(p)"),
        };
        let first = if matches!(self, Self::Posts) {
            "data.id".into()
        } else {
            format!("{root}.{parent}")
        };
        let container = required(Some(data), &first)?.get(parent);
        let list = required(container, &format!("{root}.{parent}.{key}"))?.get(key);
        let expr = format!("{root}.{parent}.{key}.map");
        let rows = required(list, &expr)?
            .as_array()
            .ok_or_else(|| method_error(&expr, callback))?;
        for row in rows {
            required(Some(row), "raw.id")?;
            if matches!(self, Self::Topics) && !row["posters"].is_null() {
                let posters = row["posters"].as_array().ok_or_else(|| {
                    method_error("raw.posters?.map", "(p) => ({ userId: p.user_id })")
                })?;
                for poster in posters {
                    required(Some(poster), "p.user_id")?;
                }
            }
        }
        Ok(rows)
    }
}

pub fn setup(_: &Args) -> Result<profiles::SetupResult> {
    let mut questions = setup::Questions::default();
    let base = questions.ask(
        &json!({"label":"Forum URL","kind":"url","help":"For example https://meta.discourse.org"}),
    )?;
    eprintln!("Create an API key");
    eprintln!("  1. Go to your Discourse admin panel");
    eprintln!("     {base}/admin/api/keys");
    eprintln!("  2. Click \"New API Key\"");
    eprintln!("  3. Description: \"agentio CLI\"");
    eprintln!("  4. User Level: Choose your user or \"All Users\" for admin access");
    eprintln!("  5. Scope: \"Read\" (or \"Read, Write\" if you plan to create topics later)");
    eprintln!("  6. Click \"Save\" and copy the API key");
    let key = questions.ask(&json!({"label":"API key","kind":"secret"}))?;
    let user = questions
        .ask(&json!({"label":"Username","kind":"text","help":"The user the API key acts as"}))?;
    eprintln!("Validating credentials...");
    let c = json!({"baseUrl":base,"apiKey":key,"username":user});
    Client::new(&c)?.categories().map_err(|e|match e.0{
        "AUTH_FAILED"=>Error("AUTH_FAILED","Invalid API key or username. Please check your credentials.\nSuggestion: Make sure the API key is active and the username matches".into()),
        "NETWORK_ERROR"=>Error("NETWORK_ERROR",format!("Cannot connect to {base}\nSuggestion: Check the URL and your network connection")),
        _=>e,
    })?;
    eprintln!("Connected to {base}\nAuthenticated as {user}");
    Ok(profiles::SetupResult::new(
        &user,
        c,
        Some("Test with: agentio discourse list"),
    ))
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
        out.split(js_space)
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
fn field(row: &Value, key: &str) -> String {
    row[key]
        .as_f64()
        .map(decimal_string)
        .unwrap_or_else(|| js_field(row, key))
}

// Preserve the distinction between string and numeric IDs in the forum's
// category map. Missing IDs and explicit nulls are also distinct keys.
type Names<'a> = HashMap<JsKey<'a>, &'a Value>;
fn names(rows: &[Value]) -> Names<'_> {
    rows.iter()
        .map(|row| (JsKey(row.get("id")), &row["name"]))
        .collect()
}

fn find_category<'a>(categories: &'a [Value], filter: &str) -> Result<&'a Value> {
    let lower = filter.to_lowercase();
    for cat in categories {
        if cat["slug"] == filter {
            return Ok(cat);
        }
        let name = required(cat.get("name"), "c.name.toLowerCase")?
            .as_str()
            .ok_or_else(|| method_error("c.name.toLowerCase", ""))?;
        if name.to_lowercase() == lower {
            return Ok(cat);
        }
    }
    Err(Error(
        "NOT_FOUND",
        format!("Category \"{filter}\" not found"),
    ))
}

fn topic(t: &Value, categories: &Names<'_>, index: Option<usize>) -> Result<()> {
    let value = |key: &str| field(t, key);
    let flags = ["pinned", "closed", "archived"]
        .into_iter()
        .filter(|k| js_truthy(&t[*k]))
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if flags.is_empty() {
        String::new()
    } else {
        format!(" [{flags}]")
    };
    let pad = if let Some(i) = index {
        println!("[{}] {} | {}{suffix}", i + 1, value("id"), value("title"));
        "    "
    } else {
        println!(
            "ID: {}\nTitle: {}{suffix}\nSlug: {}",
            value("id"),
            value("title"),
            value("slug")
        );
        ""
    };
    if let Some(name) = categories
        .get(&JsKey(t.get("category_id")))
        .filter(|n| js_truthy(n))
    {
        println!("{pad}Category: {}", js_label(name))
    }
    println!(
        "{pad}Posts: {} | Replies: {} | Views: {} | Likes: {}\n{pad}Created: {}",
        value("posts_count"),
        value("reply_count"),
        value("views"),
        value("like_count"),
        value("created_at")
    );
    if index.is_none() || JsKey(t.get("last_posted_at")) != JsKey(t.get("created_at")) {
        println!("{pad}Last Post: {}", value("last_posted_at"))
    }
    if index.is_some() {
        println!();
        return Ok(());
    }
    println!("---");
    for p in items(&t["post_stream"], "posts") {
        let author = field(
            p,
            if js_truthy(&p["display_username"]) {
                "display_username"
            } else {
                "username"
            },
        );
        println!(
            "\n[Post #{}] by {author} ({})\nLikes: {} | Replies: {}",
            field(p, "post_number"),
            field(p, "created_at"),
            field(p, "like_count"),
            field(p, "reply_count")
        );
        let body = required(p.get("cooked"), "post.cooked.replace")?
            .as_str()
            .ok_or_else(|| method_error("post.cooked.replace", r#"/<[^>]*>/g, " ""#))?;
        println!("{}", strip(body, true));
    }
    Ok(())
}
pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(ctx.credentials)?;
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
                    field(cat, "id"),
                    field(cat, "name"),
                    if js_truthy(&cat["parent_category_id"]) {
                        " (subcategory)"
                    } else {
                        ""
                    },
                    field(cat, "slug"),
                    field(cat, "topic_count"),
                    field(cat, "post_count")
                );
                if js_truthy(&cat["description"]) && !cat["description"].is_string() {
                    return Err(method_error("cat.description.replace", r#"/<[^>]*>/g, """#));
                }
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
                let cat = find_category(&categories, filter)?;
                format!(
                    "/c/{}/{}/l/latest.json",
                    enc(&field(cat, "slug")),
                    enc(&field(cat, "id"))
                )
            } else {
                "/latest.json".into()
            };
            let page = decimal_prefix(a.get("page").unwrap_or("0"));
            if page != "NaN" && page != "0" && !page.starts_with('-') {
                path.push_str(&format!("?page={page}"));
            }
            let data = client.get(&path, Collection::Topics)?;
            if categories.is_empty() {
                categories = client.categories()?
            }
            let categories = names(&categories);
            let topics = Collection::Topics.rows(&data)?;
            if topics.is_empty() {
                println!("No topics found")
            } else {
                println!("Topics ({})\n", topics.len())
            }
            for (i, t) in topics.iter().enumerate() {
                topic(t, &categories, Some(i))?
            }
        }
        "get" => {
            let id = topic_id(a)?;
            let data = client.get(&format!("/t/{id}.json"), Collection::Posts)?;
            let categories = client.categories()?;
            Collection::Posts.rows(&data)?;
            topic(&data, &names(&categories), None)?
        }
        _ => return Err(invalid("Unknown forum operation")),
    }
    Ok(())
}

pub fn validate(_: &str, c: &Value) -> Result<String> {
    let client = Client::new(c)?;
    client.categories()?;
    Ok(client.base.into())
}
