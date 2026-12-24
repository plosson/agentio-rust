use super::*;
use std::io::IsTerminal;
pub(super) fn file_id(raw: &str) -> Result<String> {
    if ident(raw, "F") {
        return Ok(raw.into());
    }
    let url = url::Url::parse(raw).map_err(|_| invalid("Expected a Slack file ID or URL"))?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|s| s == "slack.com" || s.ends_with(".slack.com"))
    {
        return Err(invalid("Expected a Slack URL"));
    }
    url.path()
        .split(['/', '-'])
        .find(|s| ident(s, "F"))
        .map(String::from)
        .ok_or_else(|| invalid("Invalid file URL"))
}
fn channel_ids(api: &Api, key: &str) -> Result<Vec<String>> {
    let c = api.channel(key)?;
    let v = api.call("conversations.info", json!({"channel":c["id"]}))?;
    let p = &v["channel"]["properties"];
    let mut ids = vec![];
    if let Some(id) = p["canvas"]["file_id"].as_str() {
        ids.push(id.to_owned())
    }
    for t in items(p, "tabs") {
        if t["type"] == "canvas"
            && let Some(id) = t["data"]["file_id"].as_str()
            && !ids.iter().any(|s| s == id)
        {
            ids.push(id.to_owned())
        }
    }
    Ok(ids)
}
fn resolve(api: &Api, key: &str) -> Result<String> {
    if !key.starts_with('#') && !ident(key, "CG") {
        return file_id(key);
    }
    match channel_ids(api, key)?.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(Error("NOT_FOUND", "Channel has no canvas".into())),
        _ => Err(invalid("Multiple canvases, select a canvas ID")),
    }
}
fn info(api: &Api, id: &str) -> Result<Value> {
    let mut res = api.call("files.info", json!({"file":id}))?;
    if res["file"]["filetype"] != "quip" {
        return Err(Error("NOT_FOUND", "Not a canvas".into()));
    }
    Ok(res["file"].take())
}
fn canvas(raw: &Value) -> Value {
    let mut v =
        json!({"id":raw["id"],"title":raw["title"].as_str().unwrap_or_else(||text(raw,"name"))});
    for (k, field) in [
        ("user", "owner"),
        ("permalink", "link"),
        ("linked_channel_id", "channelId"),
    ] {
        if let Some(s) = raw[k].as_str() {
            v[field] = s.into()
        }
    }
    for k in ["created", "updated"] {
        if let Some(s) = channels::iso(&raw[k]) {
            v[k] = s.into()
        }
    }
    v
}
fn list(api: &Api, a: &Args) -> Result<()> {
    let owner = if a.has("mine") {
        api.call("auth.test", json!({}))?["user_id"].clone()
    } else {
        Value::Null
    };
    let mut rows = vec![];
    let mut truncated = false;
    if let Some(key) = a.get("channel") {
        for id in channel_ids(api, key)? {
            let raw = info(api, &id)?;
            if owner.is_null() || raw["user"] == owner {
                rows.push(canvas(&raw))
            }
        }
    } else {
        for page in 1..=100 {
            let res = api.call(
                "files.list",
                json!({"types":"canvas","count":100,"page":page,"user":owner}),
            )?;
            rows.extend(
                items(&res, "files")
                    .iter()
                    .filter(|v| v["filetype"] == "quip")
                    .map(canvas),
            );
            let pages = res["paging"]["pages"].as_u64().unwrap_or(1);
            truncated = pages > 100;
            if page >= pages {
                break;
            }
        }
    }
    if a.has("json") {
        println!("{:#}", json!({"canvases":rows,"truncated":truncated}))
    } else if rows.is_empty() {
        println!("No canvases found")
    } else {
        println!("Canvases ({})\n", rows.len());
        for v in rows {
            println!("{}  {}", text(&v, "id"), text(&v, "title"));
            if let Some(url) = v["link"].as_str() {
                println!("  {url}")
            }
        }
    }
    Ok(())
}
fn markdown(html: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut unsupported = vec![];
    for (i, piece) in html.split('<').enumerate() {
        if i == 0 {
            out.push_str(piece);
            continue;
        }
        let Some((tag, text)) = piece.split_once('>') else {
            continue;
        };
        let name = tag.split_whitespace().next().unwrap_or("");
        match name {
            "h1" => out.push_str("# "),
            "h2" => out.push_str("## "),
            "h3" => out.push_str("### "),
            "/p" | "/h1" | "/h2" | "/h3" | "/div" => out.push_str("\n\n"),
            "br" | "br/" | "/li" => out.push('\n'),
            "li" => out.push_str("- "),
            "em" | "/em" | "i" | "/i" => out.push('*'),
            "b" | "/b" | "strong" | "/strong" => out.push_str("**"),
            "code" | "/code" => out.push('`'),
            "blockquote" => out.push_str("> "),
            "table" | "img" | "video" | "iframe" => unsupported.push(name.to_string()),
            _ => (),
        }
        out.push_str(text)
    }
    (
        out.trim()
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&nbsp;", " ")
            .replace("&quot;", "\"")
            .replace("&amp;", "&"),
        unsupported,
    )
}
fn content(path: Option<&String>) -> Result<Value> {
    let raw = if path.is_none() && std::io::stdin().is_terminal() {
        String::new()
    } else {
        services::input(path.map_or("-", String::as_str))?
    };
    Ok(json!({"type":"markdown","markdown":raw}))
}
fn access(api: &Api, id: &str, a: &Args, grant: bool) -> Result<()> {
    let mut users = vec![];
    let mut channels = vec![];
    let level = a.get("level").unwrap_or("read");
    if !matches!(level, "read" | "write" | "owner") {
        return Err(invalid("Unknown canvas access level"));
    }
    for input in a.flags[if grant { "to" } else { "from" }]
        .iter()
        .flat_map(|x| x.split(','))
        .map(str::trim)
    {
        if input.starts_with('#') || ident(input, "CG") {
            channels.push(api.channel(input)?["id"].clone())
        } else if ident(input, "UW") {
            users.push(json!(input))
        } else {
            users.push(api.member(input)?["id"].clone())
        }
    }
    for (field, mut ids) in [("user_ids", users), ("channel_ids", channels)] {
        ids.sort_by_key(Value::to_string);
        ids.dedup();
        for chunk in ids.chunks(20) {
            let mut params = json!({"canvas_id":id,(field):chunk});
            if grant {
                params["access_level"] = level.into()
            }
            api.call(
                if grant {
                    "canvases.access.set"
                } else {
                    "canvases.access.delete"
                },
                params,
            )?;
        }
    }
    Ok(())
}
pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    if op == "list" {
        return list(api, a);
    }
    let mut id = if op == "create" {
        String::new()
    } else {
        resolve(api, a.arg(0)?)?
    };
    let mut original = None;
    let verb = match op {
        "get" => {
            let raw = info(api, &id)?;
            let mut v = canvas(&raw);
            let url = text(&raw, "url_private_download");
            if !url.starts_with("https://files.slack.com/") {
                return Err(config("Invalid Slack canvas download URL"));
            }
            let html =
                String::from_utf8(api.download(url)?).map_err(|_| config("Invalid canvas HTML"))?;
            let (md, unconverted) = markdown(&html);
            if a.has("json") {
                v["markdown"] = md.into();
                v["unconverted"] = json!(unconverted);
                println!("{v:#}")
            } else {
                println!("{md}");
                if !unconverted.is_empty() {
                    eprintln!("Unconverted: {}", unconverted.join(", "))
                }
            }
            return Ok(());
        }
        "create" => {
            let (method, mut body, index) = if let Some(key) = a.get("channel") {
                if a.pos.len() > 1 {
                    return Err(invalid("A channel canvas takes no title"));
                }
                (
                    "conversations.canvases.create",
                    json!({"channel_id":api.channel(key)?["id"]}),
                    0,
                )
            } else {
                ("canvases.create", json!({"title":a.arg(0)?}), 1)
            };
            let md = content(a.pos.get(index))?;
            if md["markdown"] != "" {
                body["document_content"] = md
            }
            id = text(&api.call(method, body)?, "canvas_id").to_owned();
            "Created"
        }
        "set" | "rename" => {
            let change = if op == "set" {
                let md = content(a.pos.get(1))?;
                if text(&md, "markdown").trim().is_empty() && !a.has("force") {
                    return Err(invalid("Pass --force to clear the canvas"));
                }
                json!({"operation":"replace","document_content":md})
            } else {
                json!({"operation":"rename","title_content":{"type":"markdown","markdown":a.arg(1)?}})
            };
            api.call("canvases.edit", json!({"canvas_id":id,"changes":[change]}))?;
            if op == "set" { "Updated" } else { "Renamed" }
        }
        "share" | "unshare" => {
            access(api, &id, a, op == "share")?;
            if op == "share" { "Shared" } else { "Unshared" }
        }
        "delete" => {
            if !a.has("yes") {
                return Err(invalid("Deleting a canvas needs confirmation. Pass --yes"));
            }
            original = Some(info(api, &id)?);
            api.call("canvases.delete", json!({"canvas_id":id}))?;
            "Deleted"
        }
        _ => return Err(invalid("Unknown canvas operation")),
    };
    let v = canvas(&match original {
        Some(v) => v,
        None => info(api, &id)?,
    });
    if a.has("json") {
        println!("{:#}", json!({"canvas":v}))
    } else {
        println!("{verb} {id} \"{}\"", text(&v, "title"));
        if let Some(url) = v["link"].as_str() {
            println!("  {url}")
        }
    }
    Ok(())
}
