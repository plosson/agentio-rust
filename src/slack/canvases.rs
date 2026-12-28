use super::*;
use std::io::IsTerminal;
pub(super) fn file_id(raw: &str) -> Result<String> {
    if raw.len() >= 7 && ident(raw, "F") {
        return Ok(raw.into());
    }
    let url = url::Url::parse(raw).map_err(|_| invalid(format!("\"{raw}\" is neither a Slack file id (F…) nor a link to a Slack file\nSuggestion: File ids are in: agentio slack messages --json (files[].id)")))?;
    if url.scheme() != "https"
        || !url
            .host_str()
            .is_some_and(|s| s == "slack.com" || s.ends_with(".slack.com"))
    {
        return Err(invalid(format!(
            "{} is not a Slack address\nSuggestion: Give a file id (F…) or a slack.com file link",
            url.host_str().unwrap_or_default()
        )));
    }
    url.path()
        .split(['/', '-'])
        .find(|s| s.len() >= 7 && ident(s, "F"))
        .map(String::from)
        .ok_or_else(|| {
            invalid(format!(
                "No file id in {raw}\nSuggestion: Give a file id (F…) or a slack.com file link"
            ))
        })
}
fn channel_ids(api: &Api, key: &str) -> Result<(Value, Vec<String>)> {
    let c = api.channel(key)?;
    let v = api.call("conversations.info", json!({"channel":c["id"]}))?;
    let p = &v["channel"]["properties"];
    let tabs = decode::List::Tabs.read(&p["tabs"])?;
    let candidates = std::iter::once(&p["canvas"]["file_id"]).chain(
        tabs.iter()
            .filter(|tab| tab["type"] == "canvas")
            .map(|tab| &tab["data"]["file_id"]),
    );
    let mut seen = std::collections::HashSet::new();
    let ids = candidates
        .filter(|id| js_truthy(id))
        .map(js_label)
        .filter(|id| seen.insert(id.clone()))
        .collect();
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
    let key = key.trim_matches(js_space);
    if let Some(id) = canvas_id(key) {
        return Ok(id);
    }
    if !key.starts_with('#') && !ident(key, "CG") {
        return Err(invalid(format!(
            "\"{key}\" is not a canvas id, a canvas link or a #channel\nSuggestion: Canvas ids start with F; see: agentio slack canvases list"
        )));
    }
    let (channel, ids) = channel_ids(api, key)?;
    let name = text(&channel, "name");
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(Error(
            "NOT_FOUND",
            format!(
                "#{name} has no canvas\nSuggestion: Create one with: agentio slack canvases create --channel {name}"
            ),
        )),
        _ => Err(invalid(format!(
            "#{name} has {} canvases: {}\nSuggestion: Give one by id, or see them with: agentio slack canvases list --channel {name}",
            ids.len(),
            ids.join(", ")
        ))),
    }
}
fn info(api: &Api, id: &str, with_body: bool) -> Result<Value> {
    let mut res = api.call_selected(
        "files.info",
        json!({"file":id}),
        Some(decode::canvas_info(with_body)),
    )?;
    if res["file"]["filetype"] != "quip" {
        return Err(Error("NOT_FOUND", format!("{id} is a file, not a canvas")));
    }
    Ok(res["file"].take())
}
fn canvas(raw: &Value) -> Result<Value> {
    let field = |key: &str| raw.get(key).filter(|v| !v.is_null());
    let blank = json!("");
    let id = field("id").unwrap_or(&blank);
    let title = field("title").or_else(|| field("name")).unwrap_or(&blank);
    let mut v = json!({"id":id,"title":title});
    if js_truthy(&raw["user"]) {
        v["owner"] = raw["user"].clone()
    }
    for k in ["created", "updated"] {
        if let Some(s) = decode::optional_date(&raw[k])? {
            v[k] = s.into()
        }
    }
    for (field, key) in [("permalink", "link"), ("linked_channel_id", "channelId")] {
        if js_truthy(&raw[field]) {
            v[key] = raw[field].clone()
        }
    }
    Ok(v)
}
fn print_link(canvas: &Value) -> Result<()> {
    if js_truthy(&canvas["link"]) {
        println!("  {}", interpolate_field(canvas, "link")?);
    }
    Ok(())
}
fn enrich(api: &Api, rows: &mut [Value]) -> Result<()> {
    use std::collections::{HashMap, HashSet};
    let mut seen = HashSet::new();
    let owners: Vec<String> = rows
        .iter()
        .filter_map(|v| v["owner"].as_str().map(String::from))
        .filter(|id| seen.insert(id.clone()))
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
        api.auth_test(decode::OWNER)?
            .get("user_id")
            .filter(|id| js_truthy(id))
            .cloned()
            .unwrap_or_default()
    } else {
        Value::Null
    };
    let mut rows = vec![];
    let mut truncated = false;
    if let Some(key) = a.get("channel").filter(|s| !s.is_empty()) {
        let (channel, ids) = channel_ids(api, key)?;
        for id in ids {
            let raw = info(api, &id, false)?;
            let mut row = canvas(&raw)?;
            if owner.is_null() || row["owner"] == owner {
                row["channelId"] = channel["id"].clone();
                rows.push(row)
            }
        }
    } else {
        for page in 1..=decode::MAX_PAGES {
            let res = api.call(
                "files.list",
                json!({"types":"canvas","count":100,"page":page,"user":owner}),
            )?;
            for file in decode::List::Canvases.read(&res["files"])? {
                if file["filetype"] == "quip" {
                    rows.push(canvas(file)?);
                }
            }
            let (pages, capped) = decode::page_count(&res);
            truncated = capped;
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
            let id = interpolate_field(&v, "id")?;
            if js_truthy(&v["title"]) {
                println!("{id}  {}", interpolate_field(&v, "title")?);
            } else {
                println!("{id}  (untitled)");
            }
            let mut facts = vec![];
            if let Some(owner) = v["ownerName"].as_str() {
                facts.push(format!("owner: {owner}"))
            }
            if let Some(date) = v["updated"].as_str().and_then(|v| v.get(..16)) {
                facts.push(format!("edited: {} UTC", date.replace('T', " ")))
            }
            if js_truthy(&v["channelId"]) {
                facts.push(format!("channel: {}", interpolate_field(&v, "channelId")?))
            }
            if !facts.is_empty() {
                println!("  {}", facts.join(", "))
            }
            print_link(&v)?;
        }
    }
    Ok(())
}
pub(super) fn prepare(a: &mut Args) -> Result<()> {
    let Some(op) = a.path.get(2).map(String::as_str) else {
        return Ok(());
    };
    match op {
        "create" | "set" => {
            let channel = a.get("channel").is_some_and(|s| !s.is_empty());
            if op == "create" {
                if channel && a.pos.len() > 1 {
                    return Err(invalid(
                        "A channel canvas takes no title\nSuggestion: agentio slack canvases create --channel <channel> [file]",
                    ));
                }
                if !channel
                    && a.pos
                        .first()
                        .is_none_or(|s| s.trim_matches(js_space).is_empty())
                {
                    return Err(invalid(
                        "A title is required\nSuggestion: agentio slack canvases create \"<title>\" [file]",
                    ));
                }
            }
            let markdown = if let Some(file) = a.pos.get(if channel { 0 } else { 1 }) {
                std::fs::read(file).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).map_err(|_| {
                    invalid(format!(
                        "Cannot read {file}\nSuggestion: Check that the file exists and is readable"
                    ))
                })?
            } else if std::io::stdin().is_terminal() {
                if op == "set" {
                    return Err(invalid(
                        "No Markdown was given\nSuggestion: Give a Markdown file, or pipe Markdown on stdin",
                    ));
                }
                String::new()
            } else {
                read_stdin_raw()?.unwrap_or_default()
            };
            if op == "set" && markdown.trim_matches(js_space).is_empty() && !a.has("force") {
                return Err(invalid(
                    "The Markdown is empty, which would clear the canvas\nSuggestion: Pass --force to clear it",
                ));
            }
            a.flags.insert("markdown".into(), vec![markdown]);
        }
        "rename" if a.arg(1)?.trim_matches(js_space).is_empty() => {
            return Err(invalid("The title cannot be empty"));
        }
        "share" => {
            if let Some(level) = a.get("level")
                && !matches!(level, "read" | "write" | "owner")
            {
                return Err(invalid(format!(
                    "Unknown --level: {}\nSuggestion: Use one of: read, write, owner",
                    if level.is_empty() { "(empty)" } else { level }
                )));
            }
        }
        "delete" if !a.has("yes") && !std::io::stdin().is_terminal() => {
            return Err(invalid(
                "Deleting a canvas needs confirmation\nSuggestion: Pass --yes to delete without a question",
            ));
        }
        _ => (),
    }
    Ok(())
}

fn access(api: &Api, id: &str, a: &Args, grant: bool) -> Result<String> {
    let mut users = Vec::<String>::new();
    let mut channels = Vec::<String>::new();
    let level = a.get("level").unwrap_or("read");
    let inputs = a
        .flags
        .get(if grant { "to" } else { "from" })
        .into_iter()
        .flatten();
    for key in inputs
        .flat_map(|v| v.split(','))
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty())
    {
        let (group, target) = if key.starts_with('#') || ident(key, "CG") {
            (&mut channels, text(&api.channel(key)?, "id").to_owned())
        } else if ident(key, "UW") {
            (&mut users, key.to_owned())
        } else if key.contains('@') {
            (&mut users, text(&api.member(key)?, "id").to_owned())
        } else {
            return Err(invalid(format!(
                "\"{key}\" is neither a user (U…, or an email address) nor a channel (#name, C…)"
            )));
        };
        if !group.contains(&target) {
            group.push(target)
        }
    }
    if users.is_empty() && channels.is_empty() {
        return Err(invalid("No users or channels were given"));
    }
    let mut changed = vec![];
    let (method, action) = if grant {
        ("canvases.access.set", "shared with")
    } else {
        ("canvases.access.delete", "unshared from")
    };
    for (field, ids) in [("user_ids", users), ("channel_ids", channels)] {
        for batch in ids.chunks(20) {
            let mut params = json!({"canvas_id":id,(field):batch});
            if grant {
                params["access_level"] = level.into()
            }
            if let Err(Error(code, msg)) = api.call(method, params) {
                if changed.is_empty() {
                    return Err(Error(code, msg));
                }
                let (message, hint) = msg.split_at(msg.find("\nSuggestion: ").unwrap_or(msg.len()));
                return Err(Error(
                    code,
                    format!("{message}. Already {action}: {}{hint}", changed.join(", ")),
                ));
            }
            changed.extend_from_slice(batch);
        }
    }
    let names = changed.join(", ");
    Ok(if grant {
        format!("Shared ({level}) with {names}:")
    } else {
        format!("Unshared from {names}:")
    })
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
            let raw = info(api, &id, true)?;
            let mut v = canvas(&raw)?;
            let url = text(&raw, "url_private_download");
            let html = api.canvas_html(url)?;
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
            let (method, mut body) = if let Some(key) = a.get("channel").filter(|s| !s.is_empty()) {
                (
                    "conversations.canvases.create",
                    json!({"channel_id":api.channel(key)?["id"]}),
                )
            } else {
                (
                    "canvases.create",
                    json!({"title":a.arg(0)?.trim_matches(js_space)}),
                )
            };
            if let Some(md) = a.get("markdown").filter(|m| !m.is_empty()) {
                body["document_content"] = json!({"type":"markdown","markdown":md})
            }
            id = text(&api.call(method, body)?, "canvas_id").to_owned();
            "Created".to_owned()
        }
        "set" | "rename" => {
            let change = if op == "set" {
                json!({"operation":"replace","document_content":{"type":"markdown","markdown":a.get("markdown").ok_or_else(||invalid("No Markdown was given"))?}})
            } else {
                json!({"operation":"rename","title_content":{"type":"markdown","markdown":a.arg(1)?.trim_matches(js_space)}})
            };
            api.call("canvases.edit", json!({"canvas_id":id,"changes":[change]}))?;
            if op == "set" {
                "Updated".into()
            } else {
                "Renamed".into()
            }
        }
        "share" | "unshare" => access(api, &id, a, op == "share")?,
        "delete" => {
            let target = canvas(&info(api, &id, false)?)?;
            if !a.has("yes") {
                let key = if js_truthy(&target["title"]) {
                    "title"
                } else {
                    "id"
                };
                let name = interpolate_field(&target, key)?;
                if !crate::cli::confirm(&format!(
                    "Delete canvas \"{name}\"? This cannot be undone"
                ))? {
                    eprintln!("Cancelled");
                    return Ok(());
                }
            }
            original = Some(target);
            api.call("canvases.delete", json!({"canvas_id":id}))?;
            "Deleted".into()
        }
        _ => return Err(invalid("Unknown canvas operation")),
    };
    let v = match original {
        Some(v) => v,
        None => canvas(&info(api, &id, false)?)?,
    };
    if a.has("json") {
        println!("{:#}", json!({"canvas":v}))
    } else {
        let id = interpolate_field(&v, "id")?;
        if js_truthy(&v["title"]) {
            println!("{verb} {id} \"{}\"", interpolate_field(&v, "title")?)
        } else {
            println!("{verb} {id}")
        }
        print_link(&v)?;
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
