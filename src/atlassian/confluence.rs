use super::*;

fn storage(s: &str) -> Value {
    let mut value = String::new();
    for block in s.split("\n\n") {
        if block.is_empty() && !value.is_empty() {
            continue;
        }
        value.push_str("<p>");
        value.push_str(
            &block
                .trim_start_matches('\n')
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\n', "<br/>"),
        );
        value.push_str("</p>");
    }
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
        match tag.to_ascii_lowercase().trim_end_matches('/').trim() {
            "br" => out.push('\n'),
            "/p" if raw.trim_start().starts_with("<p") => {
                raw = raw.trim_start();
                out.push_str("\n\n")
            }
            _ => (),
        }
    }
    out.push_str(raw);
    out.trim()
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_owned()
}
fn preview(s: &str, n: usize) {
    let mut chars = s.chars();
    let snippet: String = chars.by_ref().take(n).collect();
    println!(
        "    > {snippet}{}",
        if chars.next().is_some() { "..." } else { "" }
    );
}
fn space(api: &Client, a: &Args) -> Result<Option<String>> {
    if let Some(id) = a.get("space-id") {
        return Ok(Some(id.into()));
    }
    let Some(key) = a.get("space") else {
        return Ok(None);
    };
    let v = if key.bytes().all(|b| b.is_ascii_digit()) {
        api.get(&format!("/spaces/{}", enc(key)))?
    } else {
        api.get(&format!("/spaces?keys={}&limit=1", enc(key)))?["results"][0].clone()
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
    let limit = a
        .get("limit")
        .unwrap_or(if op == "spaces" { "50" } else { "25" });
    let page = || a.arg(0).map(|id| format!("/pages/{}", enc(id)));
    match op.as_str() {
        "spaces" | "pages" | "comments" | "search" => {
            let mut params = vec![("limit", limit.to_owned())];
            let (label, url) = match op.as_str() {
                "spaces" => {
                    if let Some(t) = a.get("type") {
                        params.push(("type", t.into()))
                    }
                    ("Spaces", query("/spaces", &params))
                }
                "pages" => {
                    if let Some(p) = a.get("parent") {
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
            let rows = items(&v, "results");
            if rows.is_empty() {
                println!(
                    "No {}{}",
                    label.to_lowercase(),
                    if op == "comments" { "" } else { " found" }
                );
                return Ok(());
            }
            println!("{label} ({})\n", rows.len());
            for r in rows {
                match op.as_str() {
                    "spaces" => {
                        println!(
                            "{} - {}\n    ID: {}\n    Type: {} | Status: {}",
                            text(r, "key"),
                            text(r, "name"),
                            text(r, "id"),
                            text(r, "type"),
                            text(r, "status")
                        );
                        if let Some(d) = r
                            .pointer("/description/plain/value")
                            .and_then(Value::as_str)
                        {
                            preview(d, 100)
                        }
                    }
                    "pages" => {
                        println!(
                            "{} | {}\n    Space: {} | Status: {} | v{}",
                            text(r, "id"),
                            text(r, "title"),
                            text(r, "spaceId"),
                            text(r, "status"),
                            r["version"]["number"]
                        );
                        opt(r, "parentId", "    Parent");
                        opt(r, "createdAt", "    Created");
                        link(text(&r["_links"], "webui"), "    ")
                    }
                    "comments" => {
                        println!(
                            "[{}] v{} {}",
                            text(r, "id"),
                            r["version"]["number"],
                            text(r, "createdAt")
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
                        if let Some(s) = r["excerpt"].as_str() {
                            preview(&plain(s), 150)
                        }
                    }
                }
                println!()
            }
        }
        "get" => {
            let fmt = a.get("format").unwrap_or("storage");
            if !matches!(fmt, "storage" | "atlas_doc_format" | "view") {
                return Err(invalid(format!(
                    "Invalid format \"{fmt}\". Use storage, atlas_doc_format, or view."
                )));
            }
            let r = api.get(&format!("{}?body-format={fmt}", page()?))?;
            println!(
                "ID: {}\nTitle: {}\nSpace: {}\nStatus: {}\nVersion: {}",
                text(&r, "id"),
                text(&r, "title"),
                text(&r, "spaceId"),
                text(&r, "status"),
                r["version"]["number"]
            );
            opt(&r, "parentId", "Parent");
            opt(&r, "authorId", "Author");
            opt(&r, "createdAt", "Created");
            link(text(&r["_links"], "webui"), "");
            let raw = text(&r["body"][fmt], "value");
            let body = if fmt == "atlas_doc_format" {
                serde_json::from_str(raw)
                    .map(|v| adf(&v))
                    .unwrap_or_else(|_| raw.into())
            } else {
                plain(raw)
            };
            if !body.is_empty() {
                println!("---\n{body}")
            }
        }
        "create" | "update" | "comment" => {
            ctx.writable(&op)?;
            let body = storage(&content(if op == "comment" {
                a.pos.get(1).map(String::as_str)
            } else {
                a.get("content")
            })?);
            if op == "comment" {
                let id = a.arg(0)?;
                let r = api.call("POST", "/footer-comments", json!({"pageId":id,"body":body}))?;
                println!("Comment added\nPage: {id}\nComment ID: {}", text(&r, "id"));
            } else if op == "create" {
                let id =
                    space(api, a)?.ok_or_else(|| invalid("--space or --space-id is required"))?;
                let mut payload = json!({"spaceId":id,"status":"current","title":a.get("title").ok_or_else(||invalid("--title is required"))?,"body":body});
                if let Some(parent) = a.get("parent") {
                    payload["parentId"] = parent.into()
                }
                let r = api.call("POST", "/pages", payload)?;
                println!(
                    "Page created\nID: {}\nTitle: {}\nSpace: {}",
                    text(&r, "id"),
                    text(&r, "title"),
                    text(&r, "spaceId")
                );
                link(text(&r["_links"], "webui"), "");
            } else {
                let path = page()?;
                let current = api.get(&format!("{path}?body-format=storage"))?;
                let version = current["version"]["number"]
                    .as_u64()
                    .and_then(|n| n.checked_add(1))
                    .ok_or_else(|| config("Invalid page version"))?;
                let r=api.call("PUT",&path,json!({"id":a.arg(0)?,"status":current["status"],"title":a.get("title").unwrap_or(text(&current,"title")),"body":body,"version":{"number":version}}))?;
                println!(
                    "Page updated\nID: {}\nTitle: {}\nVersion: {}",
                    text(&r, "id"),
                    text(&r, "title"),
                    r["version"]["number"]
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
