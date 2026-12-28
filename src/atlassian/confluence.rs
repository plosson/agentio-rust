use super::*;

pub(super) fn prepare(a: &mut Args) -> Result<()> {
    match a.path[1..].join(" ").as_str() {
        "get" => {
            let fmt = a.get("format").unwrap_or("storage");
            if !matches!(fmt, "storage" | "atlas_doc_format" | "view") {
                return Err(invalid(format!(
                    "Invalid format \"{fmt}\". Use storage, atlas_doc_format, or view."
                )));
            }
        }
        "create" | "update" => {
            if a.path[1] == "create"
                && ["space", "space-id"]
                    .iter()
                    .all(|k| a.get(k).is_none_or(str::is_empty))
            {
                return Err(invalid("--space or --space-id is required"));
            }
            if a.get("content").is_none_or(str::is_empty) {
                let body = piped("Page body is required. Use --content or pipe via stdin.")?;
                a.flags.insert("content".into(), vec![body]);
            }
        }
        _ => (),
    }
    Ok(())
}

fn storage(s: &str) -> Value {
    let mut value = String::from("<p>");
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' => value.push_str("&amp;"),
            '<' => value.push_str("&lt;"),
            '>' => value.push_str("&gt;"),
            '\n' if chars.peek() == Some(&'\n') => {
                while chars.next_if_eq(&'\n').is_some() {}
                value.push_str("</p><p>");
            }
            '\n' => value.push_str("<br/>"),
            _ => value.push(c),
        }
    }
    value.push_str("</p>");
    json!({"representation":"storage","value":value})
}

fn plain(mut raw: &str) -> String {
    let mut out = String::new();
    while let Some((before, rest)) = raw.split_once('<') {
        out.push_str(before);
        let Some((tag, after)) = rest.split_once('>') else {
            out.push('<');
            out.push_str(rest);
            raw = "";
            break;
        };
        raw = after;
        if tag
            .strip_suffix('/')
            .unwrap_or(tag)
            .trim_end_matches(js_space)
            .eq_ignore_ascii_case("br")
        {
            out.push('\n');
        } else if tag.eq_ignore_ascii_case("/p") {
            let next = raw.trim_start_matches(js_space);
            if next.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("<p"))
                && let Some((_, tail)) = next.split_once('>')
            {
                raw = tail;
                out.push_str("\n\n")
            }
        } else if tag.is_empty() {
            out.push_str("<>")
        }
    }
    out.push_str(raw);
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let mut breaks = 0;
    decoded
        .trim_matches(js_space)
        .chars()
        .filter(|c| {
            if *c == '\n' {
                breaks += 1
            } else {
                breaks = 0
            }
            breaks <= 2
        })
        .collect()
}
// Updating a page uses the same page read as "get". Decode the current
// representation before constructing a PUT, even when replacing its body.
fn page_details(page: &Value, fmt: &str) -> Result<()> {
    required(Some(page), "response.body")?;
    let selected = &page["body"][fmt]["value"];
    let html = if !js_truthy(selected) {
        &page["body"]["storage"]["value"]
    } else if fmt == "atlas_doc_format" {
        &Value::Null
    } else {
        selected
    };
    if js_truthy(html) && !html.is_string() {
        return Err(Error(
            "UNKNOWN_ERROR",
            r#"html.replace is not a function. (In 'html.replace(/<br\s*\/?>/gi, `
`)', 'html.replace' is undefined)"#
                .into(),
        ));
    }
    required(page.get("version"), "response.version.number")?;
    Ok(())
}
fn body(page: &Value, fmt: &str) -> String {
    let selected = &page["body"][fmt]["value"];
    if !js_truthy(selected) {
        return plain(text(&page["body"]["storage"], "value"));
    }
    if fmt == "atlas_doc_format" {
        // JSON.parse first coerces its argument to a string. Only a
        // missing or falsy ADF value selects the storage representation.
        // A failed conversion or parse prints the original console value.
        return can_interpolate(selected)
            .then(|| js_label(selected))
            .and_then(|raw| adf::parse(&raw))
            .unwrap_or_else(|| inspect::console(selected));
    }
    plain(selected.as_str().unwrap_or_default())
}
fn preview(s: &str, n: usize) {
    // Bun slices snippets by UTF-16 code unit. A split surrogate becomes U+FFFD.
    let mut units = s.encode_utf16();
    let snippet = String::from_utf16_lossy(&units.by_ref().take(n).collect::<Vec<_>>());
    println!(
        "    > {snippet}{}",
        if units.next().is_some() { "..." } else { "" }
    );
}
fn space(api: &Client, a: &Args) -> Result<Option<String>> {
    if let Some(id) = a.get("space-id").filter(|s| !s.is_empty()) {
        return Ok(Some(id.into()));
    }
    let Some(key) = a.get("space").filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let v = if key.bytes().all(|b| b.is_ascii_digit()) {
        api.get(&format!("/spaces/{}", enc(key)))?
    } else {
        api.get(&query(
            "/spaces",
            &[("keys", key.to_owned()), ("limit", "1".into())],
        ))?["results"][0]
            .clone()
    };
    v["id"]
        .as_str()
        .map(|s| Some(s.to_owned()))
        .ok_or_else(|| Error("NOT_FOUND", format!("Space \"{key}\" not found")))
}
pub(super) fn execute(ctx: &Context, api: &Client, legacy: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let site = text(ctx.credentials, "siteUrl").trim_end_matches('/');
    let link = |s: &str, prefix: &str| {
        if !s.is_empty() {
            println!("{prefix}Link: {site}/wiki{s}")
        }
    };
    let limit = decimal_prefix(
        a.get("limit")
            .unwrap_or(if op == "spaces" { "50" } else { "25" }),
    );
    let page = || a.arg(0).map(|id| format!("/pages/{}", enc(id)));
    match op.as_str() {
        "spaces" | "pages" | "comments" | "search" => {
            let mut params = vec![("limit", limit.to_owned())];
            let (label, url) = match op.as_str() {
                "spaces" => {
                    if let Some(t) = a.get("type").filter(|s| !s.is_empty()) {
                        params.push(("type", t.into()))
                    }
                    ("Spaces", query("/spaces", &params))
                }
                "pages" => {
                    if let Some(p) = a.get("parent").filter(|s| !s.is_empty()) {
                        params.push(("parent-id", p.into()))
                    }
                    let path = space(api, a)?
                        .map(|s| format!("/spaces/{}/pages", enc(&s)))
                        .unwrap_or_else(|| "/pages".into());
                    ("Pages", query(&path, &params))
                }
                "comments" => (
                    "Comments",
                    format!("{}/footer-comments?body-format=storage", page()?),
                ),
                _ => {
                    let cql = filter(
                        a,
                        "cql",
                        &[
                            ("space", "space.key ="),
                            ("type", "type ="),
                            ("text", "text ~"),
                        ],
                        "type = \"page\" ORDER BY lastmodified DESC",
                    );
                    params.insert(0, ("cql", cql));
                    ("Results", query("/search", &params))
                }
            };
            let v = if op == "search" { legacy } else { api }.get(&url)?;
            if op == "spaces" && v.is_null() {
                return Err(Error("UNKNOWN_ERROR",r#"null is not an object (evaluating '(await this.request("GET", this.baseV2, `/spaces?${params.toString()}`)).results')"#.into()));
            }
            let rows = items(&v, "results");
            if rows.is_empty() {
                println!(
                    "No {}{}",
                    label.to_lowercase(),
                    if matches!(op.as_str(), "comments" | "search") {
                        ""
                    } else {
                        " found"
                    }
                );
                return Ok(());
            }
            // Bun maps the entire response before printing the first row.
            if matches!(op.as_str(), "pages" | "comments") {
                let (id, version) = if op == "pages" {
                    ("p.id", "p.version.number")
                } else {
                    ("c.id", "c.version.number")
                };
                for row in rows {
                    required(Some(row), id)?;
                    required(row.get("version"), version)?;
                }
            }
            println!("{label} ({})\n", rows.len());
            for r in rows {
                match op.as_str() {
                    "spaces" => {
                        println!(
                            "{} - {}\n    ID: {}\n    Type: {} | Status: {}",
                            js_field(r, "key"),
                            js_field(r, "name"),
                            js_field(r, "id"),
                            js_field(r, "type"),
                            js_field(r, "status")
                        );
                        if let Some(d) = r
                            .pointer("/description/plain/value")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            preview(d, 100)
                        }
                    }
                    "pages" => {
                        println!(
                            "{} | {}\n    Space: {} | Status: {} | v{}",
                            js_field(r, "id"),
                            js_field(r, "title"),
                            js_field(r, "spaceId"),
                            js_field(r, "status"),
                            js_field(&r["version"], "number")
                        );
                        opt(r, "parentId", "    Parent");
                        println!("    Created: {}", js_field(r, "createdAt"));
                        link(text(&r["_links"], "webui"), "    ")
                    }
                    "comments" => {
                        println!(
                            "[{}] v{} {}",
                            js_field(r, "id"),
                            js_field(&r["version"], "number"),
                            js_field(r, "createdAt")
                        );
                        opt(r, "authorId", "    Author");
                        preview(&plain(text(&r["body"]["storage"], "value")), 200)
                    }
                    _ => {
                        let c = &r["content"];
                        println!(
                            "[{}] {} | {}",
                            c["type"].as_str().unwrap_or("unknown"),
                            text(c, "id"),
                            c["title"]
                                .as_str()
                                .or(r["title"].as_str())
                                .unwrap_or("(untitled)")
                        );
                        opt(&c["space"], "key", "    Space");
                        opt(r, "lastModified", "    Modified");
                        link(text(r, "url"), "    ");
                        let excerpt = plain(text(r, "excerpt"));
                        if !excerpt.is_empty() {
                            preview(&excerpt, 150)
                        }
                    }
                }
                println!()
            }
        }
        "get" => {
            let fmt = a.get("format").unwrap_or("storage");
            let r = api.get(&format!("{}?body-format={fmt}", page()?))?;
            page_details(&r, fmt)?;
            println!(
                "ID: {}\nTitle: {}\nSpace: {}\nStatus: {}\nVersion: {}",
                js_field(&r, "id"),
                js_field(&r, "title"),
                js_field(&r, "spaceId"),
                js_field(&r, "status"),
                js_field(&r["version"], "number")
            );
            opt(&r, "parentId", "Parent");
            opt(&r, "authorId", "Author");
            println!("Created: {}", js_field(&r, "createdAt"));
            link(text(&r["_links"], "webui"), "");
            let body = body(&r, fmt);
            if !body.is_empty() {
                println!("---\n{body}")
            }
        }
        "create" | "update" | "comment" => {
            ctx.writable(match op.as_str() {
                "comment" => "add comment",
                "create" => "create page",
                _ => "update page",
            })?;
            let body = storage(if op == "comment" {
                a.arg(1)?
            } else {
                a.get("content").ok_or_else(|| {
                    invalid("Page body is required. Use --content or pipe via stdin.")
                })?
            });
            if op == "comment" {
                let id = a.arg(0)?;
                let r = api.call("POST", "/footer-comments", json!({"pageId":id,"body":body}))?;
                required(
                    Some(&r),
                    r#"(await this.request("POST", this.baseV2, "/footer-comments", {
        pageId,
        body: {
          representation: "storage",
          value: storage
        }
      })).id"#,
                )?;
                println!(
                    "Comment added\nPage: {id}\nComment ID: {}",
                    js_field(&r, "id")
                );
            } else if op == "create" {
                let id =
                    space(api, a)?.ok_or_else(|| invalid("--space or --space-id is required"))?;
                let mut payload = json!({"spaceId":id,"status":"current","title":a.get("title").ok_or_else(||invalid("--title is required"))?,"body":body});
                if let Some(parent) = a.get("parent") {
                    payload["parentId"] = parent.into()
                }
                let r = api.call("POST", "/pages", payload)?;
                required(Some(&r), "response.id")?;
                println!(
                    "Page created\nID: {}\nTitle: {}\nSpace: {}",
                    js_field(&r, "id"),
                    js_field(&r, "title"),
                    js_field(&r, "spaceId")
                );
                link(text(&r["_links"], "webui"), "");
            } else {
                let path = page()?;
                let current = api.get(&format!("{path}?body-format=storage"))?;
                page_details(&current, "storage")?;
                let version = current["version"]["number"]
                    .as_u64()
                    .and_then(|n| n.checked_add(1))
                    .ok_or_else(|| config("Invalid page version"))?;
                let payload = json!({
                    "id":a.arg(0)?, "status":current["status"],
                    "title":a.get("title").unwrap_or(text(&current,"title")),
                    "body":body, "version":{"number":version}
                });
                let r = api.call("PUT", &path, payload)?;
                required(Some(&r), "response.id")?;
                required(r.get("version"), "response.version.number")?;
                println!(
                    "Page updated\nID: {}\nTitle: {}\nVersion: {}",
                    js_field(&r, "id"),
                    js_field(&r, "title"),
                    js_field(&r["version"], "number")
                );
            }
        }
        _ => return Err(invalid("Unknown Confluence command")),
    }
    Ok(())
}
#[test]
fn paragraphs() {
    let s = "Example <tag> &\nsecond\n\nnext";
    assert_eq!(plain(text(&storage(s), "value")), s);
}
