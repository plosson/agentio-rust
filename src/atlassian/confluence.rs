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

fn is_break(tag: &str) -> bool {
    tag.strip_suffix('/')
        .unwrap_or(tag)
        .trim_end_matches(js_space)
        .eq_ignore_ascii_case("br")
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
        if is_break(tag) {
            out.push('\n');
        } else if tag.eq_ignore_ascii_case("/p") {
            // The reference converts breaks into whitespace before it
            // recognizes consecutive paragraphs. Only consume the gap if
            // the next tag actually starts another paragraph.
            let mut next = raw.trim_start_matches(js_space);
            while let Some((tag, tail)) = next.strip_prefix('<').and_then(|s| s.split_once('>'))
                && is_break(tag)
            {
                next = tail.trim_start_matches(js_space);
            }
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
    validate_html(html)?;
    required(page.get("version"), "response.version.number")?;
    check_interpolation(&page["_links"]["webui"])
}
fn validate_html(html: &Value) -> Result<()> {
    if js_truthy(html) && !html.is_string() {
        return Err(Error(
            "UNKNOWN_ERROR",
            r#"html.replace is not a function. (In 'html.replace(/<br\s*\/?>/gi, `
`)', 'html.replace' is undefined)"#
                .into(),
        ));
    }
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

fn description(value: &Value) -> Result<()> {
    if !js_truthy(value) {
        return Ok(());
    }
    match value {
        Value::String(s) => preview(s, 100),
        Value::Array(values) => {
            let shown = &values[..values.len().min(100)];
            for value in shown {
                check_interpolation(value)?;
            }
            println!(
                "    > {}{}",
                js_join(shown, ","),
                if values.len() > 100 { "..." } else { "" }
            );
        }
        _ => {
            check_interpolation(&value["length"])?;
            if provider_number(&value["length"]) > 100. {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    "space.description.slice is not a function. (In 'space.description.slice(0, 100)', 'space.description.slice' is undefined)".into(),
                ));
            }
            check_interpolation(value)?;
            println!("    > {}", js_label(value));
        }
    }
    Ok(())
}

// The API can encode the same revision as 6, 6.0 or 6e0. Never round a
// fractional revision or turn an absent version into a write to version 1.
fn next_version(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|n| n.fract() == 0. && (0.0..9_007_199_254_740_991.).contains(n))
                .map(|n| n as u64)
        })
        .and_then(|n| n.checked_add(1))
        .ok_or_else(|| config("Invalid page version"))
}

const SPACES: &str =
    r#"(await this.request("GET", this.baseV2, `/spaces?${params.toString()}`)).results"#;

// Bun includes the mapping expression in the error for a non-array results field.
fn list_error(op: &str, source: &str) -> Error {
    let callback = match op {
        "spaces" => {
            r#"(s) => ({
      id: s.id,
      key: s.key,
      name: s.name,
      type: s.type,
      status: s.status,
      homepageId: s.homepageId,
      description: s.description?.plain?.value
    })"#
        }
        "pages" => {
            r#"(p) => ({
      id: p.id,
      title: p.title,
      spaceId: p.spaceId,
      status: p.status,
      parentId: p.parentId,
      authorId: p.authorId,
      createdAt: p.createdAt,
      version: p.version.number,
      webUrl: p._links?.webui ? this.webUrl(p._links.webui) : void 0
    })"#
        }
        "comments" => {
            r#"(c) => ({
      id: c.id,
      pageId,
      authorId: c.authorId,
      body: c.body?.storage?.value ? this.stripHtml(c.body.storage.value) : "",
      createdAt: c.createdAt,
      version: c.version.number
    })"#
        }
        _ => {
            r#"(r) => ({
      id: r.content?.id ?? "",
      type: r.content?.type ?? "unknown",
      title: r.content?.title ?? r.title ?? "(untitled)",
      spaceKey: r.content?.space?.key,
      url: r.url ? this.webUrl(r.url) : void 0,
      excerpt: r.excerpt ? this.stripHtml(r.excerpt) : void 0,
      lastModified: r.lastModified
    })"#
        }
    };
    map_error(source, callback)
}

// List mapping completes before any output. A malformed second row must
// not produce a partial result or be mistaken for an empty collection.
fn results<'a>(op: &str, response: &'a Value) -> Result<&'a [Value]> {
    let (source, field) = match op {
        "spaces" => (SPACES, "s.id"),
        "pages" => (
            r#"(await this.request("GET", this.baseV2, path)).results"#,
            "p.id",
        ),
        "comments" => (
            r#"(await this.request("GET", this.baseV2, `/pages/${pageId}/footer-comments?body-format=storage`)).results"#,
            "c.id",
        ),
        _ => (
            r#"(await this.request("GET", this.baseV1, `/search?${params.toString()}`)).results"#,
            "r.content",
        ),
    };
    required(Some(response), source)?;
    let rows = required(response.get("results"), &format!("{source}.map"))?
        .as_array()
        .ok_or_else(|| list_error(op, source))?;
    for row in rows {
        required(Some(row), field)?;
        match op {
            "pages" => {
                required(row.get("version"), "p.version.number")?;
                check_interpolation(&row["_links"]["webui"])?;
            }
            "comments" => {
                validate_html(&row["body"]["storage"]["value"])?;
                required(row.get("version"), "c.version.number")?;
            }
            "search" => {
                check_interpolation(&row["url"])?;
                validate_html(&row["excerpt"])?;
            }
            _ => {}
        }
    }
    Ok(rows)
}

fn space(api: &Client, a: &Args) -> Result<Option<Value>> {
    if let Some(id) = a.get("space-id").filter(|s| !s.is_empty()) {
        return Ok(Some(id.into()));
    }
    let Some(key) = a.get("space").filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let id = if key.bytes().all(|b| b.is_ascii_digit()) {
        let v = api.get(&format!("/spaces/{}", enc(key)))?;
        required(Some(&v), "s.id")?["id"].clone()
    } else {
        let v = api.get(&query(
            "/spaces",
            &[("keys", key.to_owned()), ("limit", "1".into())],
        ))?;
        required(Some(&v), SPACES)?;
        let results = required(v.get("results"), &format!("{SPACES}[0]"))?;
        let row = &results[0];
        if !js_truthy(row) {
            return Err(Error("NOT_FOUND", format!("Space \"{key}\" not found")));
        }
        row["id"].clone()
    };
    Ok(js_truthy(&id).then_some(id))
}
pub(super) fn execute(ctx: &Context, api: &Client, legacy: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let site = text(ctx.credentials, "siteUrl");
    let site = site.strip_suffix('/').unwrap_or(site);
    let link = |s: &Value, prefix: &str| {
        if js_truthy(s) {
            println!("{prefix}Link: {site}/wiki{}", js_label(s))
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
                    let path = if let Some(id) = space(api, a)? {
                        check_interpolation(&id)?;
                        format!("/spaces/{}/pages", enc(&js_label(&id)))
                    } else {
                        "/pages".into()
                    };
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
            let rows = results(&op, &v)?;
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
            println!("{label} ({})\n", rows.len());
            for r in rows {
                match op.as_str() {
                    "spaces" => {
                        println!(
                            "{} - {}",
                            interpolate_field(r, "key")?,
                            interpolate_field(r, "name")?
                        );
                        println!("    ID: {}", interpolate_field(r, "id")?);
                        println!(
                            "    Type: {} | Status: {}",
                            interpolate_field(r, "type")?,
                            interpolate_field(r, "status")?
                        );
                        description(&r["description"]["plain"]["value"])?;
                    }
                    "pages" => {
                        println!(
                            "{} | {}",
                            interpolate_field(r, "id")?,
                            interpolate_field(r, "title")?
                        );
                        println!(
                            "    Space: {} | Status: {} | v{}",
                            interpolate_field(r, "spaceId")?,
                            interpolate_field(r, "status")?,
                            interpolate_field(&r["version"], "number")?
                        );
                        optional(r, "parentId", "    Parent")?;
                        println!("    Created: {}", interpolate_field(r, "createdAt")?);
                        link(&r["_links"]["webui"], "    ");
                    }
                    "comments" => {
                        println!(
                            "[{}] v{} {}",
                            interpolate_field(r, "id")?,
                            interpolate_field(&r["version"], "number")?,
                            interpolate_field(r, "createdAt")?
                        );
                        optional(r, "authorId", "    Author")?;
                        preview(&plain(text(&r["body"]["storage"], "value")), 200);
                    }
                    _ => {
                        let c = &r["content"];
                        let title = if c["title"].is_null() {
                            &r["title"]
                        } else {
                            &c["title"]
                        };
                        let field = |value: &Value, fallback: &str| -> Result<String> {
                            check_interpolation(value)?;
                            Ok(if value.is_null() {
                                fallback.into()
                            } else {
                                js_label(value)
                            })
                        };
                        println!(
                            "[{}] {} | {}",
                            field(&c["type"], "unknown")?,
                            field(&c["id"], "")?,
                            field(title, "(untitled)")?
                        );
                        optional(&c["space"], "key", "    Space")?;
                        optional(r, "lastModified", "    Modified")?;
                        link(&r["url"], "    ");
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
            println!("ID: {}", interpolate_field(&r, "id")?);
            println!("Title: {}", interpolate_field(&r, "title")?);
            println!("Space: {}", interpolate_field(&r, "spaceId")?);
            println!("Status: {}", interpolate_field(&r, "status")?);
            println!("Version: {}", interpolate_field(&r["version"], "number")?);
            optional(&r, "parentId", "Parent")?;
            optional(&r, "authorId", "Author")?;
            println!("Created: {}", interpolate_field(&r, "createdAt")?);
            link(&r["_links"]["webui"], "");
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
                println!("Comment added\nPage: {id}");
                println!("Comment ID: {}", interpolate_field(&r, "id")?);
            } else if op == "create" {
                let id = space(api, a)?
                    .ok_or_else(|| invalid("spaceId or spaceKey is required to create a page"))?;
                let mut payload = json!({"spaceId":id,"status":"current","title":a.get("title").ok_or_else(||invalid("--title is required"))?,"body":body});
                if let Some(parent) = a.get("parent") {
                    payload["parentId"] = parent.into()
                }
                let r = api.call("POST", "/pages", payload)?;
                required(Some(&r), "response.id")?;
                check_interpolation(&r["_links"]["webui"])?;
                println!("Page created");
                println!("ID: {}", interpolate_field(&r, "id")?);
                println!("Title: {}", interpolate_field(&r, "title")?);
                println!("Space: {}", interpolate_field(&r, "spaceId")?);
                link(&r["_links"]["webui"], "");
            } else {
                let path = page()?;
                let current = api.get(&format!("{path}?body-format=storage"))?;
                page_details(&current, "storage")?;
                let version = next_version(&current["version"]["number"])?;
                // Absent fields are omitted on the wire. An explicit null is
                // distinct from a missing field or an empty replacement title.
                let mut payload = json!({"id":a.arg(0)?});
                if let Some(status) = current.get("status") {
                    payload["status"] = status.clone();
                }
                if let Some(title) = a.get("title") {
                    payload["title"] = title.into();
                } else if let Some(title) = current.get("title") {
                    payload["title"] = title.clone();
                }
                payload["body"] = body;
                payload["version"] = json!({"number":version});
                let r = api.call("PUT", &path, payload)?;
                required(Some(&r), "response.id")?;
                required(r.get("version"), "response.version.number")?;
                println!("Page updated");
                println!("ID: {}", interpolate_field(&r, "id")?);
                println!("Title: {}", interpolate_field(&r, "title")?);
                println!("Version: {}", interpolate_field(&r["version"], "number")?);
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

#[test]
fn revision_checks_before_update() {
    for number in [json!(6), json!(6.0)] {
        assert_eq!(next_version(&number).unwrap(), 7);
    }
    for invalid in [
        Value::Null,
        json!("6"),
        json!(-1),
        json!(1.25),
        json!(u64::MAX),
    ] {
        assert!(next_version(&invalid).is_err());
    }
}
