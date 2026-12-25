use super::*;
use crate::plugin_cache;
use std::collections::HashSet;

fn path(ctx: &Context) -> Result<std::path::PathBuf> {
    let email = nonempty(ctx.credentials, "email")
        .ok_or_else(|| config("Directory cache requires an OAuth profile with an email"))?
        .to_lowercase();
    let home = crate::config_dir().ok_or_else(|| config("Missing home"))?;
    plugin_cache::path(&home, "gchat", &email, "directory")
}
fn cached(path: &Path) -> Value {
    plugin_cache::read(path)
        .filter(|v| v["users"].is_object())
        .unwrap_or_default()
}
fn user(p: &Value) -> Option<Value> {
    let email = nonempty(&p["emailAddresses"][0], "value");
    let display = nonempty(&p["names"][0], "displayName").or(email)?;
    let mut u = json!({"displayName":display});
    if let Some(email) = email {
        u["email"] = email.into();
    }
    Some(u)
}
fn sync(people: &Client, previous: &Value) -> Result<Value> {
    let token = nonempty(previous, "syncToken");
    let mut next = token.map(str::to_owned);
    let mut users = if token.is_some() {
        previous["users"].clone()
    } else {
        json!({})
    };
    let mut page = String::new();
    let mut seen = HashSet::new();
    loop {
        let mut params = vec![
            ("readMask", "names,emailAddresses".into()),
            ("sources", "DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE".into()),
            ("pageSize", "1000".into()),
            ("requestSyncToken", "true".into()),
        ];
        if let Some(t) = token {
            params.push(("syncToken", t.into()));
        }
        if !page.is_empty() {
            params.push(("pageToken", page));
        }
        let response = people.request(
            "GET",
            &query("/people:listDirectoryPeople", &params),
            Value::Null,
        )?;
        for p in items(&response, "people") {
            let raw = text(p, "resourceName");
            let id = raw.strip_prefix("people/").unwrap_or(raw);
            if id.is_empty() {
                continue;
            }
            let key = format!("users/{id}");
            if token.is_some() && p["metadata"]["deleted"] == true {
                if let Some(map) = users.as_object_mut() {
                    map.remove(&key);
                }
            } else if let Some(info) = user(p) {
                users[key] = info;
            }
        }
        if let Some(t) = nonempty(&response, "nextSyncToken") {
            next = Some(t.to_owned());
        }
        page = text(&response, "nextPageToken").to_owned();
        if page.is_empty() {
            break;
        }
        if !seen.insert(page.clone()) {
            return Err(config("Repeated page token"));
        }
    }
    let mut data =
        json!({"fetchedAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true)});
    if let Some(t) = next {
        data["syncToken"] = t.into();
    }
    data["users"] = users;
    Ok(data)
}
fn directory(ctx: &Context, people: &Client, force: bool) -> Result<Value> {
    let path = path(ctx)?;
    let old = if force { Value::Null } else { cached(&path) };
    if let Ok(then) = chrono::DateTime::parse_from_rfc3339(text(&old, "fetchedAt"))
        && chrono::Utc::now().signed_duration_since(then) < chrono::Duration::days(1)
    {
        return Ok(old);
    }
    // Discard the whole incremental result on a rejected token. Never expose a partial page.
    let data = match sync(people, &old) {
        Err(_) if nonempty(&old, "syncToken").is_some() => sync(people, &Value::Null)?,
        other => other?,
    };
    plugin_cache::write(&path, &data)?;
    Ok(data)
}
pub(super) fn resolve(
    ctx: &Context,
    people: &Client,
    rows: &[Value],
    export: bool,
    users: &mut Value,
) {
    // Keep successful lookups for the command, including People results that
    // are absent from the workspace directory. Retry misses on later pages.
    let mut seen = HashSet::new();
    let ids = rows
        .iter()
        .filter(|m| !export || has_attachments(m))
        .filter_map(|m| nonempty(&m["sender"], "name"))
        .filter(|&name| !users[name].is_object() && seen.insert(name))
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return;
    }
    let mut data = directory(ctx, people, false)
        .unwrap_or_else(|_| path(ctx).map(|p| cached(&p)).unwrap_or_default());
    for name in ids {
        if data["users"][name].is_object() {
            users[name] = data["users"][name].take();
            continue;
        }
        let id = name.strip_prefix("users/").unwrap_or(name);
        if let Ok(p) = people.request(
            "GET",
            &format!("/people/{}?personFields=names,emailAddresses", enc(id)),
            Value::Null,
        ) && nonempty(&p["names"][0], "displayName").is_some()
            && let Some(u) = user(&p)
        {
            users[name] = u;
        }
    }
}
fn person(ctx: &Context, api: &Client, id: &str) -> Option<Value> {
    let id = id.strip_prefix("users/").unwrap_or(id);
    let name = format!("users/{id}");
    let result=api.request("GET",&format!("/people/{}?personFields=names,emailAddresses,phoneNumbers,organizations,photos,locations",enc(id)),Value::Null);
    if result.as_ref().map_or(true, |v| user(v).is_none())
        && let Ok(data) = directory(ctx, api, false)
        && data["users"][&name].is_object()
    {
        let mut p = data["users"][&name].clone();
        p["name"] = name.into();
        return Some(p);
    }
    let v = result.ok()?;
    Some(
        json!({"name":name,"displayName":v["names"][0]["displayName"],"email":v["emailAddresses"][0]["value"],"photoUrl":v["photos"][0]["url"],"phoneNumbers":v["phoneNumbers"],"organizations":v["organizations"],"locations":v["locations"]}),
    )
}
fn organization(o: &Value) -> String {
    ["title", "department", "name"]
        .iter()
        .filter_map(|k| nonempty(o, k))
        .collect::<Vec<_>>()
        .join(" · ")
}
fn print_person(p: &Value) {
    for (key, label) in [("name", "ID"), ("displayName", "Name"), ("email", "Email")] {
        opt(p, key, label);
    }
    for (k, label) in [("phoneNumbers", "Phone"), ("locations", "Location")] {
        if k == "locations" && !items(p, "organizations").is_empty() {
            println!("Organizations:");
            for org in items(p, "organizations") {
                let line = organization(org);
                if !line.is_empty() {
                    println!("  - {line}");
                }
            }
        }
        let values = items(p, k)
            .iter()
            .filter_map(|x| nonempty(x, "value"))
            .collect::<Vec<_>>();
        if !values.is_empty() {
            println!("{label}: {}", values.join(", "));
        }
    }
    opt(p, "photoUrl", "Photo");
}
fn members(ctx: &Context, api: &Client, people: &Client) -> Result<()> {
    let sid = space(api, ctx.args.get("space").unwrap_or_default())?;
    let (rows, _) = pages(
        api,
        &format!("/spaces/{}/members", enc(&sid)),
        "memberships",
        vec![],
        usize::MAX,
        100,
    )?;
    if rows.is_empty() {
        println!("No members found");
    } else {
        println!("Members ({})\n", rows.len());
    }
    for (i, r) in rows.iter().enumerate() {
        let member = &r["member"];
        let name = text(member, "name");
        let p = if name.starts_with("users/") {
            person(ctx, people, name)
        } else {
            None
        }
        .unwrap_or_default();
        let label = nonempty(&p, "displayName")
            .or_else(|| nonempty(member, "displayName"))
            .or_else(|| nonempty(member, "name"))
            .unwrap_or("(unknown)");
        print!("[{}] {label}", i + 1);
        if let Some(email) = nonempty(&p, "email") {
            print!(" <{email}>");
        }
        if r["role"] == "ROLE_MANAGER" {
            print!(" [MANAGER]");
        }
        if member["type"] == "BOT" {
            print!(" [BOT]");
        }
        let state = nonempty(r, "state").unwrap_or("MEMBERSHIP_STATE_UNSPECIFIED");
        if state != "JOINED" {
            print!(" [{state}]");
        }
        println!();
        if !name.is_empty() {
            println!("    User ID: {name}");
        }
        let org = organization(&p["organizations"][0]);
        if !org.is_empty() {
            println!("    {org}");
        }
    }
    Ok(())
}
pub(super) fn display(r: &Value) -> &str {
    nonempty(r, "displayName").unwrap_or("Unnamed")
}
fn direct(ctx: &Context, api: &Client, people: &Client, input: &str) -> Result<Value> {
    let dir = directory(ctx, people, false);
    let name = if input.starts_with("users/") {
        input.to_string()
    } else if !input.is_empty() && input.bytes().all(|c| c.is_ascii_digit()) {
        format!("users/{input}")
    } else if input.contains('@') {
        let data = dir.as_ref().map_err(|e| Error(e.0, e.1.clone()))?;
        data["users"].as_object().and_then(|o|o.iter().find(|(_,v)|text(v,"email").eq_ignore_ascii_case(input)).map(|(k,_)|k.clone()))
            .ok_or_else(||Error("NOT_FOUND",format!("Email not found in workspace directory: {input}\nSuggestion: Run \"agentio gchat directory refresh\" if the user was added recently")))?
    } else {
        return Err(invalid(format!(
            "Cannot resolve \"{input}\" to a user\nSuggestion: Provide an email address, numeric user ID, or users/<id> resource name"
        )));
    };
    let route = query("/spaces:findDirectMessage", &[("name", name.clone())]);
    let mut room=api.request("GET",&route,Value::Null).map_err(|e|if e.0=="NOT_FOUND"{
        Error("NOT_FOUND",format!("No direct message space exists with {input}\nSuggestion: Open the chat once in Google Chat to create the DM space"))
    }else{e})?;
    if nonempty(&room, "displayName").is_none()
        && let Ok(data) = dir
    {
        room["displayName"] = data["users"][name]["displayName"].clone();
    }
    room["type"] = "DM".into();
    room["spaceDetails"] = Value::Null;
    Ok(room)
}
pub(super) fn run(ctx: &Context, api: &Client, people: &Client) -> Result<()> {
    let a = ctx.args;
    match ctx.op().as_str() {
        "directory refresh" => {
            let data = directory(ctx, people, true)?;
            println!(
                "Refreshed: {} users\nPath: {}\nFetched at: {}",
                data["users"].as_object().unwrap().len(),
                path(ctx)?.display(),
                text(&data, "fetchedAt")
            );
        }
        "user" => {
            let raw = a.arg(0)?;
            let p = person(ctx, people, raw).ok_or_else(|| {
                Error(
                    "NOT_FOUND",
                    format!("User not found: \"{raw}\"\nSuggestion: Check the user ID is valid"),
                )
            })?;
            print_person(&p);
        }
        "members" => return members(ctx, api, people),
        "spaces" => {
            let rows = if let Some(input) = a.get("with").filter(|s| !s.is_empty()) {
                vec![direct(ctx, api, people, input)?]
            } else {
                let (mut rows, _) = pages(api, "/spaces", "spaces", vec![], usize::MAX, 100)?;
                if let Some(filter) = a.get("filter") {
                    rows.retain(|v| display(v).to_lowercase().contains(&filter.to_lowercase()));
                }
                rows
            };
            if rows.is_empty() {
                println!("No spaces found");
            } else {
                println!("Spaces ({})\n", rows.len());
            }
            for r in rows {
                let kind = if matches!(text(&r, "spaceType"), "DIRECT_MESSAGE" | "GROUP_CHAT")
                    || r["type"] == "DM"
                {
                    "DM"
                } else {
                    "ROOM"
                };
                let desc = nonempty(&r["spaceDetails"], "description")
                    .map(|s| format!("  - {s}"))
                    .unwrap_or_default();
                println!(
                    "[{kind}] {}  {}{desc}",
                    text(&r, "name").trim_start_matches("spaces/"),
                    display(&r)
                );
            }
        }
        _ => return Err(invalid("Unknown directory command")),
    }
    Ok(())
}
