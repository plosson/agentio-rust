use super::*;
use std::io::IsTerminal;
pub(super) fn file_id(raw: &str) -> Result<String> {
    if raw.len() >= 7 && ident(raw, "F") {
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
        .find(|s| s.len() >= 7 && ident(s, "F"))
        .map(String::from)
        .ok_or_else(|| invalid("Invalid file URL"))
}
fn channel_ids(api: &Api, key: &str) -> Result<(Value, Vec<String>)> {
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
    Ok((c, ids))
}
fn canvas_id(key: &str) -> Option<String> {
    let valid = |id: &str| id.len() >= 7 && ident(id, "F");
    if valid(key) {
        return Some(key.into());
    }
    let url = url::Url::parse(key).ok()?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|h| h == "slack.com" || h.ends_with(".slack.com"))
    {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|s| !s.is_empty());
    if !matches!(segments.next(), Some("docs" | "files")) {
        return None;
    }
    segments.find(|s| valid(s)).map(String::from)
}
fn resolve(api: &Api, key: &str) -> Result<String> {
    let key = key.trim();
    if let Some(id) = canvas_id(key) {
        return Ok(id);
    }
    if !key.starts_with('#') && !ident(key, "CG") {
        return Err(invalid(format!(
            r#""{key}" is not a canvas id, a canvas link or a #channel"#
        )));
    }
    let (channel, ids) = channel_ids(api, key)?;
    let name = text(&channel, "name");
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(Error("NOT_FOUND", format!("#{name} has no canvas"))),
        _ => Err(invalid(format!(
            "#{name} has {} canvases: {}",
            ids.len(),
            ids.join(", ")
        ))),
    }
}
fn info(api: &Api, id: &str) -> Result<Value> {
    let mut res = api.call("files.info", json!({"file":id}))?;
    if res["file"]["filetype"] != "quip" {
        return Err(Error("NOT_FOUND", format!("{id} is a file, not a canvas")));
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
        if let Some(s) = raw[k].as_str().filter(|s| !s.is_empty()) {
            v[field] = s.into()
        }
    }
    for k in ["created", "updated"] {
        if raw[k] != 0
            && let Some(s) = channels::iso(&raw[k])
        {
            v[k] = s.into()
        }
    }
    v
}
fn enrich(api: &Api, rows: &mut [Value]) -> Result<()> {
    use std::collections::{HashMap, HashSet};
    let owners: HashSet<String> = rows
        .iter()
        .filter_map(|v| v["owner"].as_str().map(String::from))
        .collect();
    let mut names = HashMap::new();
    let users = if owners.len() >= 3 {
        api.users()?
    } else {
        let mut users = vec![];
        for id in owners {
            match api.member(&id) {
                Ok(user) => users.push(user),
                Err(Error("NOT_FOUND", _)) => (),
                Err(e) => return Err(e),
            }
        }
        users
    };
    for u in &users {
        if let Some(name) = ["displayName", "realName", "name"]
            .into_iter()
            .map(|k| text(u, k))
            .find(|n| !n.is_empty())
        {
            names.insert(text(u, "id"), name);
        }
    }
    for row in rows.iter_mut() {
        if let Some(id) = row["owner"].as_str() {
            row["ownerName"] = json!(names.get(id).copied().unwrap_or(id));
        }
    }
    rows.sort_by(|a, b| text(b, "updated").cmp(text(a, "updated")));
    Ok(())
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
        let (channel, ids) = channel_ids(api, key)?;
        for id in ids {
            let raw = info(api, &id)?;
            if owner.is_null() || raw["user"] == owner {
                let mut row = canvas(&raw);
                row["channelId"] = channel["id"].clone();
                rows.push(row)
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
    enrich(api, &mut rows)?;
    if truncated {
        eprintln!(
            "Slack stopped listing at its page limit, so older canvases may be missing; --mine narrows the search"
        )
    }
    if a.has("json") {
        println!("{:#}", json!({"canvases":rows,"truncated":truncated}))
    } else if rows.is_empty() {
        println!("No canvases found")
    } else {
        println!("Canvases ({})\n", rows.len());
        for v in rows {
            let title = text(&v, "title");
            println!(
                "{}  {}",
                text(&v, "id"),
                if title.is_empty() {
                    "(untitled)"
                } else {
                    title
                }
            );
            let mut facts = vec![];
            if let Some(owner) = v["ownerName"].as_str() {
                facts.push(format!("owner: {owner}"))
            }
            if let Some(date) = v["updated"].as_str().and_then(|v| v.get(..16)) {
                facts.push(format!("edited: {} UTC", date.replace('T', " ")))
            }
            if let Some(id) = v["channelId"].as_str() {
                facts.push(format!("channel: {id}"))
            }
            if !facts.is_empty() {
                println!("  {}", facts.join(", "))
            }
            if let Some(url) = v["link"].as_str() {
                println!("  {url}")
            }
        }
    }
    Ok(())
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
            let (md, unconverted) = markdown::markdown(&html, text(&v, "title"))?;
            if a.has("json") {
                v["markdown"] = md.into();
                v["unconverted"] = json!(unconverted);
                println!("{v:#}")
            } else {
                println!("{md}");
                if !unconverted.is_empty() {
                    let n = unconverted.len();
                    eprintln!(
                        "{n} part{} can't be written back as Markdown: {}",
                        if n == 1 { "" } else { "s" },
                        unconverted.join(", ")
                    )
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

#[test]
fn canvas_links() {
    for input in [
        "FABC123",
        "https://example.slack.com/docs/T01/FABC123",
        "https://slack.com/files/FABC123/name",
    ] {
        assert_eq!(canvas_id(input).as_deref(), Some("FABC123"))
    }
    for input in [
        "F01",
        "http://slack.com/docs/FABC123",
        "https://example.com/docs/FABC123",
        "https://slack.com/archive/FABC123",
        "https://slack.com/files/name-FABC123",
    ] {
        assert_eq!(canvas_id(input), None)
    }
}
