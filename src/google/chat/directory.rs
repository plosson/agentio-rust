use super::*;
use crate::plugin_cache;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

// Only full directory refreshes and non-404 DM failures read the
// error body. A broken body must not change a status-based fallback.
enum FailureBody {
    Skip,
    Read,
    DirectMessage,
}

fn fetch_json(
    api: &Client,
    route: &str,
    failure: FailureBody,
    fields: services::fields::Fields,
) -> std::result::Result<Value, (u16, Error)> {
    let mut reply = fetch(api, route).map_err(|e| (0, e))?;
    let status = reply.status().as_u16();
    if !reply.status().is_success() {
        if matches!(failure, FailureBody::Skip)
            || (status == 404 && matches!(failure, FailureBody::DirectMessage))
        {
            return Err((
                status,
                Error(services::http_code(status), status.to_string()),
            ));
        }
        let bytes = services::response_bytes(reply.body_mut(), 1024 * 1024, "Google")
            .map_err(|e| (0, e))?;
        let detail = crate::oauth::redact(api_text(&bytes).into_owned(), api.token.as_deref());
        return Err((
            status,
            Error(services::http_code(status), format!("{status} {detail}")),
        ));
    }
    read_api_json(
        reply.body_mut(),
        32 * 1024 * 1024,
        api.token().map_err(|e| (0, e))?,
        fields,
    )
    .map_err(|e| (status, e))
}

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
    let email = p["emailAddresses"][0].get("value");
    let display = p["names"][0]
        .get("displayName")
        .filter(|v| js_truthy(v))
        .or_else(|| email.filter(|v| js_truthy(v)))?;
    let mut u = json!({"displayName":display});
    if let Some(email) = email {
        u["email"] = email.clone();
    }
    Some(u)
}

// The reference iterates data.people ?? []. A null row or a malformed
// resource name invalidates the whole sync, including earlier pages.
fn ingest_page(users: &mut Value, data: &Value, incremental: bool) -> Result<()> {
    if data.is_null() {
        return Err(js_missing_object(Some(data), "data.people"));
    }
    let people = match &data["people"] {
        // A string iterates as characters, none of which has a resource name.
        Value::Null | Value::String(_) => return Ok(()),
        Value::Array(rows) => rows,
        other => return Err(js_not_iterable(other)),
    };
    for person in people {
        if person.is_null() {
            return Err(js_missing_object(Some(person), "person.resourceName"));
        }
        let name = &person["resourceName"];
        if !js_truthy(name) {
            continue;
        }
        let raw = name.as_str().ok_or_else(|| malformed(
            r#"resourceName.replace is not a function. (In 'resourceName.replace(/^people\//, "")', 'resourceName.replace' is undefined)"#
        ))?;
        let id = raw.strip_prefix("people/").unwrap_or(raw);
        if id.is_empty() {
            continue;
        }
        let key = format!("users/{id}");
        if incremental && js_truthy(&person["metadata"]["deleted"]) {
            if let Some(map) = users.as_object_mut() {
                map.remove(&key);
            }
        } else if let Some(info) = user(person) {
            users[key] = info;
        }
    }
    Ok(())
}

fn sync(people: &Client, previous: &Value) -> Result<Value> {
    let token = previous.get("syncToken").filter(|v| js_truthy(v));
    let mut next = token.cloned();
    let mut users = if token.is_some() {
        previous["users"].clone()
    } else {
        json!({})
    };
    let mut page = None;
    let mut progress = services::PageProgress::default();
    loop {
        let mut params = vec![
            ("readMask", "names,emailAddresses".into()),
            ("sources", "DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE".into()),
            ("pageSize", "1000".into()),
            ("requestSyncToken", "true".into()),
        ];
        if let Some(t) = token {
            params.push(("syncToken", js_label(t)));
        }
        if let Some(value) = page {
            params.push(("pageToken", value));
        }
        let failure = if token.is_some() {
            FailureBody::Skip
        } else {
            FailureBody::Read
        };
        let response = fetch_json(
            people,
            &query("/people:listDirectoryPeople", &params),
            failure,
            fields::DIRECTORY,
        )
        .map_err(|(status, e)| {
            if status >= 300 {
                Error(
                    "UNKNOWN_ERROR",
                    format!("listDirectoryPeople failed: {}", e.1),
                )
            } else {
                e
            }
        })?;
        ingest_page(&mut users, &response, token.is_some())?;
        if js_truthy(&response["nextSyncToken"]) {
            next = Some(response["nextSyncToken"].clone());
        }
        if !js_truthy(&response["nextPageToken"]) {
            break;
        }
        let value = js_label(&response["nextPageToken"]);
        if !progress.advances(&params, &value, &response["people"]) {
            return Err(config("Repeated page token"));
        }
        page = Some(value);
    }
    let mut data =
        json!({"fetchedAt":chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis,true)});
    if let Some(t) = next {
        data["syncToken"] = t;
    }
    data["users"] = users;
    Ok(data)
}
fn directory(ctx: &Context, people: &Client, force: bool) -> Result<Value> {
    let path = path(ctx)?;
    let old = if force { Value::Null } else { cached(&path) };
    // Chat constructs a JS Date, so numeric cache timestamps are epoch milliseconds.
    let fetched = match &old["fetchedAt"] {
        Value::Number(n) => n.as_f64().filter(|v| v.abs() <= 8.64e15).map(|v| v as i64),
        _ => dates::date_millis(&js_field(&old, "fetchedAt")),
    };
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(1)).timestamp_millis();
    if fetched.is_some_and(|then| then > cutoff) {
        return Ok(old);
    }
    // Discard the whole incremental result on a rejected token. Never expose a partial page.
    let data = match sync(people, &old) {
        Err(_) if js_truthy(&old["syncToken"]) => sync(people, &Value::Null)?,
        other => other?,
    };
    plugin_cache::write(&path, &data)?;
    Ok(data)
}
// Keep each response in its input slot. Duplicate memberships use the
// last successful lookup in membership order, regardless of completion order.
fn lookup_people<'a>(
    names: &[&'a str],
    fetch: impl Fn(&str) -> Option<Value> + Sync,
) -> HashMap<&'a str, Value> {
    if names.len() < 2 {
        return names
            .iter()
            .filter_map(|&name| Some((name, fetch(name)?)))
            .collect();
    }
    let mut results = vec![None; names.len()];
    let queue = Mutex::new(names.iter().copied().zip(results.iter_mut()));
    std::thread::scope(|scope| {
        for _ in 0..names.len().min(8) {
            scope.spawn(|| {
                loop {
                    let Some((name, slot)) = queue.lock().unwrap().next() else {
                        break;
                    };
                    *slot = fetch(name);
                }
            });
        }
    });
    names
        .iter()
        .copied()
        .zip(results)
        .filter_map(|(name, result)| Some((name, result?)))
        .collect()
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
        .map(|m| &m["sender"]["name"])
        .filter(|name| js_truthy(name))
        .filter(|name| {
            name.as_str()
                .is_none_or(|id| !users[id].is_object() && seen.insert(id))
        })
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return;
    }
    let mut data = directory(ctx, people, false)
        .unwrap_or_else(|_| path(ctx).map(|p| cached(&p)).unwrap_or_default());
    let mut missing = Vec::new();
    // A non-string name triggers directory refresh but cannot be used
    // to construct a People resource path.
    for name in ids.into_iter().filter_map(Value::as_str) {
        if data["users"][name].is_object() {
            users[name] = data["users"][name].take();
        } else {
            missing.push(name);
        }
    }
    let found = lookup_people(&missing, |name| {
        let id = name.strip_prefix("users/").unwrap_or(name);
        let p = fetch_json(
            people,
            &format!("/people/{}?personFields=names,emailAddresses", enc(id)),
            FailureBody::Skip,
            fields::PERSON,
        )
        .ok()?;
        if !js_truthy(&p["names"][0]["displayName"]) {
            return None;
        }
        user(&p)
    });
    for (name, entry) in found {
        users[name] = entry;
    }
}
fn person(
    ctx: &Context,
    api: &Client,
    id: &str,
    fallback: &OnceLock<Option<Value>>,
) -> Option<Value> {
    let id = id.strip_prefix("users/").unwrap_or(id);
    let name = format!("users/{id}");
    let fields = "names,emailAddresses,phoneNumbers,organizations,photos,locations";
    let url = format!("/people/{}?personFields={fields}", enc(id));
    let result = match fetch_json(api, &url, FailureBody::Skip, fields::PERSON) {
        Ok(v) if !v.is_null() => Some(v),
        Err((status, _)) if status >= 300 => None,
        // A transport failure or undecodable success is not a directory miss.
        _ => return None,
    };
    // People maps these optional arrays before consulting the directory.
    // A malformed list fails the profile lookup even if it includes a name.
    if let Some(v) = &result {
        for key in ["phoneNumbers", "organizations", "locations"] {
            if !v[key].is_null() && v[key].as_array()?.iter().any(Value::is_null) {
                return None;
            }
        }
    }
    if result.as_ref().is_none_or(|v| user(v).is_none())
        && let Some(data) = fallback.get_or_init(|| directory(ctx, api, false).ok())
        && data["users"][&name].is_object()
    {
        let mut p = data["users"][&name].clone();
        p["name"] = name.into();
        return Some(p);
    }
    let v = result?;
    Some(
        json!({"name":name,"displayName":v["names"][0]["displayName"],"email":v["emailAddresses"][0]["value"],"photoUrl":v["photos"][0]["url"],"phoneNumbers":v["phoneNumbers"],"organizations":v["organizations"],"locations":v["locations"]}),
    )
}
fn organization(o: &Value) -> String {
    ["title", "department", "name"]
        .iter()
        .filter(|&&k| js_truthy(&o[k]))
        .map(|k| js_field(o, k))
        .collect::<Vec<_>>()
        .join(" · ")
}
fn print_person(p: &Value) {
    for (key, label) in [("name", "ID"), ("displayName", "Name"), ("email", "Email")] {
        optional_field(p, key, label);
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
            .filter(|x| js_truthy(&x["value"]))
            .map(|x| js_field(x, "value"))
            .collect::<Vec<_>>();
        if !values.is_empty() {
            println!("{label}: {}", values.join(", "));
        }
    }
    optional_field(p, "photoUrl", "Photo");
}
fn members(ctx: &Context, api: &Client, people: &Client) -> Result<()> {
    let sid = space(api, ctx.args.get("space").unwrap_or_default())?;
    let (rows, _) = pages(
        api,
        &format!("/spaces/{}/members", enc(&sid)),
        Page::Members,
        vec![],
    )?;
    if rows.iter().any(Value::is_null) {
        let error = malformed("null is not an object (evaluating 'm.member')");
        return Err(api_error((0, error), "list members", SPACE_HINT));
    }
    let mut names = Vec::new();
    for row in &rows {
        let name = &row["member"]["name"];
        if js_truthy(name) {
            let name = name.as_str().ok_or_else(|| {
                let err = response::invalid_method("n.startsWith", r#""users/""#);
                api_error((0, err), "list members", SPACE_HINT)
            })?;
            if name.starts_with("users/") {
                names.push(name);
            }
        }
    }
    let fallback = OnceLock::new();
    let profiles = lookup_people(&names, |name| person(ctx, people, name, &fallback));
    if rows.is_empty() {
        println!("No members found");
    } else {
        println!("Members ({})\n", rows.len());
    }
    for (i, r) in rows.iter().enumerate() {
        let member = &r["member"];
        let name = text(member, "name");
        let profile = profiles.get(name);
        let label = if name.is_empty() {
            "(unknown)".to_owned()
        } else {
            field_or(profile.unwrap_or(member), "displayName", name)
        };
        let p = profile.unwrap_or(&Value::Null);
        print!("[{}] {label}", i + 1);
        if js_truthy(&p["email"]) {
            print!(" <{}>", js_field(p, "email"));
        }
        if r["role"] == "ROLE_MANAGER" {
            print!(" [MANAGER]");
        }
        if member["type"] == "BOT" {
            print!(" [BOT]");
        }
        if r["state"] != "JOINED" {
            let state = field_or(r, "state", "MEMBERSHIP_STATE_UNSPECIFIED");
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
pub(super) fn lower_display(r: &Value) -> Result<String> {
    if !js_truthy(&r["displayName"]) {
        return Ok("unnamed".into());
    }
    r["displayName"]
        .as_str()
        .map(str::to_lowercase)
        .ok_or_else(|| malformed(&response::invalid_method("s.displayName.toLowerCase", "").1))
}
pub(super) fn space_id(r: &Value, method: &str) -> Result<String> {
    if !js_truthy(&r["name"]) {
        return Ok(String::new());
    }
    r["name"]
        .as_str()
        .map(|name| name.replacen("spaces/", "", 1))
        .ok_or_else(|| malformed(&response::invalid_method(method, r#""spaces/", """#).1))
}
fn direct(ctx: &Context, api: &Client, people: &Client, input: &str) -> Result<Value> {
    let mut dir = directory(ctx, people, false);
    let name = if input.starts_with("users/") {
        input.to_string()
    } else if !input.is_empty() && input.bytes().all(|c| c.is_ascii_digit()) {
        format!("users/{input}")
    } else if input.contains('@') {
        // A best-effort warmup may fail. Email resolution requires a
        // fresh directory and tries once more before surfacing the error.
        if dir.is_err() {
            path(ctx)?;
            dir = directory(ctx, people, false);
        }
        let data = dir.as_ref().map_err(|e| Error("API_ERROR", format!(
            "Failed to refresh workspace directory: {}\nSuggestion: Check OAuth scope and network connectivity",e.1
        )))?;
        let target = input.to_lowercase();
        let mut found = None;
        for (key, entry) in data["users"].as_object().into_iter().flatten() {
            match &entry["email"] {
                Value::Null => (),
                Value::String(email) if email.to_lowercase() == target => {
                    found = Some(key.clone());
                    break;
                }
                Value::String(_) => (),
                _ => {
                    return Err(malformed(
                        "entry.email?.toLowerCase is not a function. (In 'entry.email?.toLowerCase()', 'entry.email?.toLowerCase' is undefined)",
                    ));
                }
            }
        }
        found.ok_or_else(|| Error("NOT_FOUND",format!("Email not found in workspace directory: {input}\nSuggestion: Run \"agentio gchat directory refresh\" if the user was added recently")))?
    } else {
        return Err(invalid(format!(
            "Cannot resolve \"{input}\" to a user\nSuggestion: Provide an email address, numeric user ID, or users/<id> resource name"
        )));
    };
    let route = query("/spaces:findDirectMessage", &[("name", name.clone())]);
    let room = fetch_json(api, &route, FailureBody::DirectMessage, fields::DM).map_err(|(status, e)| match status {
        404 => Error("NOT_FOUND",format!("No direct message space exists with {input}\nSuggestion: Open the chat once in Google Chat to create the DM space")),
        300.. => Error(e.0,format!("findDirectMessage failed: {}\nSuggestion: Check that the OAuth scope includes chat.spaces.readonly",e.1)),
        _ => e,
    })?;
    if room.is_null() {
        return Err(js_missing_object(Some(&room), "data.displayName"));
    }
    // A numeric ID is already resolved. A stale label remains useful even
    // if refreshing the workspace directory failed.
    let display = nonempty(&room, "displayName")
        .map(str::to_owned)
        .or_else(|| {
            let data = dir.unwrap_or_else(|_| path(ctx).map(|p| cached(&p)).unwrap_or_default());
            nonempty(&data["users"][name], "displayName").map(str::to_owned)
        });
    Ok(json!({"name":text(&room,"name"),"displayName":display,"type":"DM"}))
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
            let p = person(ctx, people, raw, &OnceLock::new()).ok_or_else(|| {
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
                let (rows, _) = pages(api, "/spaces", Page::Spaces, vec![])?;
                if let Some(filter) = a
                    .get("filter")
                    .filter(|s| !s.is_empty())
                    .map(str::to_lowercase)
                {
                    let mut matches = Vec::new();
                    for row in rows {
                        if lower_display(&row)?.contains(&filter) {
                            matches.push(row);
                        }
                    }
                    matches
                } else {
                    rows
                }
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
                let desc = if js_truthy(&r["spaceDetails"]["description"]) {
                    format!("  - {}", js_field(&r["spaceDetails"], "description"))
                } else {
                    String::new()
                };
                println!(
                    "[{kind}] {}  {}{desc}",
                    space_id(&r, "space.name.replace")?,
                    field_or(&r, "displayName", "Unnamed")
                );
            }
        }
        _ => return Err(invalid("Unknown directory command")),
    }
    Ok(())
}
