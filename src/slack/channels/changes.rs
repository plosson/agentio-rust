use super::*;
use std::collections::{HashMap, HashSet};

fn annotate(Error(code, msg): Error, context: String) -> Error {
    let (main, hint) = msg.split_at(msg.find("\nSuggestion: ").unwrap_or(msg.len()));
    Error(code, format!("{main} ({context}){hint}"))
}
fn keys<'a>(values: &'a [String], label: &str) -> Result<Vec<&'a str>> {
    let mut seen = HashSet::new();
    let keys = values
        .iter()
        .map(|s| s.trim_matches(js_space))
        .filter(|s| seen.insert(*s))
        .collect::<Vec<_>>();
    if keys.is_empty() || keys.contains(&"") {
        return Err(invalid(format!("Give at least one {label}")));
    }
    Ok(keys)
}

pub(super) fn resolve(api: &Api, a: &Args, op: &str) -> Result<Value> {
    let key = a.arg(0)?;
    if !matches!(op, "create" | "set") {
        return api.channel(key);
    }
    let create = op == "create";
    let name = if create {
        Some(channel_name(key)?)
    } else {
        None
    };
    for k in ["topic", "purpose"] {
        if let Some(value) = a.get(k) {
            let n = value.encode_utf16().count();
            if n > 250 {
                return Err(invalid(format!(
                    "The {k} has at most 250 characters, not {n}"
                )));
            }
        }
    }
    let mut c = if let Some(name) = name {
        channel_response(&api.call(
            "conversations.create",
            json!({"name":name,"is_private":a.has("private")}),
        )?)?
    } else {
        let rename = a.get("name").map(channel_name).transpose()?;
        if rename.is_none() && !a.has("topic") && !a.has("purpose") {
            return Err(invalid(
                "Nothing to change\nSuggestion: Give at least one of --name, --topic or --purpose",
            ));
        }
        let mut current = api.channel(key)?;
        if let Some(name) = rename
            && current["name"] != name
        {
            current = channel_response(&api.call(
                "conversations.rename",
                json!({"channel":current["id"],"name":name}),
            )?)?
        }
        current
    };
    for (field, method) in [
        ("topic", "conversations.setTopic"),
        ("purpose", "conversations.setPurpose"),
    ] {
        if let Some(value) = a.get(field)
            && c[field] != value
        {
            if let Err(e) = api.call(method, json!({"channel":c["id"],(field):value})) {
                if !create {
                    return Err(e);
                }
                let id = text(&c, "id");
                let flags = ["topic", "purpose"]
                    .iter()
                    .filter(|k| a.has(k))
                    .map(|k| format!(" --{k} …"))
                    .collect::<String>();
                return Err(Error(
                    e.0,
                    format!(
                        "Channel #{} ({id}) was created, but {}\nSuggestion: Retry with: agentio slack channels set {id}{flags}",
                        text(&c, "name"),
                        e.1.split("\nSuggestion: ").next().unwrap()
                    ),
                ));
            }
            if value.is_empty() {
                c.as_object_mut().unwrap().shift_remove(field);
            } else {
                c[field] = value.into()
            }
        }
    }
    Ok(c)
}
pub(super) fn leave(api: &Api, a: &Args) -> Result<Value> {
    let mut channels = serde_json::Map::new();
    for key in keys(&a.pos, "channel id or name")? {
        let c = api.channel(key)?;
        channels.insert(text(&c, "id").to_owned(), c);
    }
    let mut results = vec![];
    let mut left = vec![];
    for (id, mut c) in channels {
        let changed = c["isMember"] == true;
        if changed {
            if let Err(e) = api.call("conversations.leave", json!({"channel":id})) {
                if left.is_empty() {
                    return Err(e);
                }
                return Err(annotate(
                    e,
                    format!(
                        "leaving #{}; already left: {}",
                        text(&c, "name"),
                        left.join(", ")
                    ),
                ));
            }
            left.push(format!("#{}", text(&c, "name")));
            c["isMember"] = false.into()
        }
        results.push(json!({"channel":c,"changed":changed}))
    }
    if !a.has("json") {
        for r in &results {
            let c = &r["channel"];
            if r["changed"] == true {
                println!("Left #{} ({})", text(c, "name"), text(c, "id"))
            } else {
                println!("Skipped #{}: not a member", text(c, "name"))
            }
        }
    }
    Ok(json!({"results":results}))
}

fn who(u: &Value) -> &str {
    u["email"].as_str().unwrap_or_else(|| text(u, "id"))
}
fn people(api: &Api, keys: Vec<&str>) -> Result<Vec<Value>> {
    let mut directory = HashMap::new();
    if keys.len() >= 3 {
        for u in api.users()? {
            if let Some(email) = u.get("email") {
                directory.insert(
                    decode::lowercase(email, "user.email.toLowerCase")?,
                    u.clone(),
                );
            }
            directory.insert(text(&u, "id").to_owned(), u);
        }
    }
    let mut unique = serde_json::Map::new();
    for key in keys {
        let index = if ident(key, "UW") {
            key.to_owned()
        } else {
            key.to_lowercase()
        };
        let u = if let Some(u) = directory.get(&index) {
            u.clone()
        } else {
            api.member(key).map_err(|e| {
                if e.0 == "NOT_FOUND" {
                    Error(e.0, format!("{}: {key}. Nothing was changed", e.1))
                } else {
                    e
                }
            })?
        };
        unique.insert(text(&u, "id").into(), u);
    }
    Ok(unique.into_iter().map(|(_, u)| u).collect())
}

pub(super) fn members(api: &Api, a: &Args, op: &str) -> Result<Value> {
    let targets = if op == "members" {
        vec![]
    } else {
        keys(&a.pos[1..], "user id or email address")?
    };
    if let Some(key) = targets.iter().find(|key| !is_user(key)) {
        return Err(invalid(format!(
            "\"{key}\" is neither a Slack user id (U…) nor an email address. Nothing was changed"
        )));
    }
    let c = api.channel(a.arg(0)?)?;
    let name = text(&c, "name");
    if op != "members" && c["isArchived"] == true {
        return Err(invalid(format!("#{name} is archived")));
    }
    let people = people(api, targets)?;
    let ids = api.pages(
        "conversations.members",
        "members",
        json!({"channel":c["id"]}),
    )?;
    if op == "members" {
        let directory = api
            .users()?
            .into_iter()
            .map(|u| (text(&u, "id").to_owned(), u))
            .collect::<HashMap<_, _>>();
        let users = ids
            .iter()
            .map(|id| {
                directory
                    .get(id.as_str().unwrap_or_default())
                    .cloned()
                    .unwrap_or_else(|| user(&json!({"id":id,"name":id})))
            })
            .collect::<Vec<_>>();
        if !a.has("json") {
            println!("Members of #{name} ({})\n", users.len());
            for u in &users {
                let email = u["email"]
                    .as_str()
                    .map(|s| format!(" <{s}>"))
                    .unwrap_or_default();
                println!(
                    "{}  {}{email}{}",
                    text(u, "id"),
                    u["realName"].as_str().unwrap_or_else(|| text(u, "name")),
                    user_flags(u)
                );
            }
        }
        return Ok(json!({"channel":c,"members":users}));
    }
    let invite = op == "invite";
    let (changed, skipped): (Vec<_>, Vec<_>) = people
        .into_iter()
        .partition(|u| ids.contains(&u["id"]) != invite);
    if invite && !changed.is_empty() {
        api.call("conversations.invite",json!({"channel":c["id"],"users":changed.iter().map(|u|text(u,"id")).collect::<Vec<_>>().join(",")}))?;
    } else if !invite {
        for (i, u) in changed.iter().enumerate() {
            if let Err(e) = api.call(
                "conversations.kick",
                json!({"channel":c["id"],"user":u["id"]}),
            ) {
                if i == 0 {
                    return Err(e);
                }
                return Err(annotate(
                    e,
                    format!(
                        "removing {}; already removed: {}",
                        who(u),
                        changed[..i].iter().map(who).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
        }
    }
    if !a.has("json") {
        if !changed.is_empty() {
            println!(
                "{} #{name}: {}",
                if invite {
                    "Invited to"
                } else {
                    "Uninvited from"
                },
                changed.iter().map(who).collect::<Vec<_>>().join(", ")
            )
        }
        for u in &skipped {
            println!(
                "Skipped {}: {}",
                who(u),
                if invite {
                    "already a member"
                } else {
                    "not a member"
                }
            )
        }
        if changed.is_empty() {
            println!("Nothing was changed")
        }
    }
    Ok(json!({"channel":c,"changed":changed,"skipped":skipped}))
}
