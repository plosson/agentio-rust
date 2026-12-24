use super::*;
fn user(v: &Value) -> Value {
    let mut u = json!({"id":v["id"],"name":v["name"]});
    let p = &v["profile"];
    for (field, key) in [
        ("real_name", "realName"),
        ("display_name", "displayName"),
        ("email", "email"),
        ("title", "title"),
    ] {
        if let Some(s) = p[field]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(v[field].as_str())
        {
            u[key] = s.into()
        }
    }
    for (field, key) in [
        ("is_admin", "isAdmin"),
        ("is_owner", "isOwner"),
        ("is_bot", "isBot"),
        ("deleted", "deleted"),
        ("is_restricted", "isRestricted"),
    ] {
        u[key] = (v[field] == true || field == "is_bot" && v["id"] == "USLACKBOT").into()
    }
    u
}
pub(super) fn iso(raw: &Value) -> Option<String> {
    chrono::DateTime::from_timestamp(raw.as_i64()?, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}
fn channel(v: &Value) -> Value {
    let mut c = json!({"id":v["id"],"name":v["name"],"isPrivate":v["is_private"]==true,"isArchived":v["is_archived"]==true,"isMember":v["is_member"]==true});
    for k in ["topic", "purpose"] {
        if let Some(s) = v[k]["value"].as_str().filter(|s| !s.is_empty()) {
            c[k] = s.into()
        }
    }
    if let Some(n) = v.get("num_members") {
        c["numMembers"] = n.clone()
    }
    if let Some(t) = iso(&v["created"]) {
        c["created"] = t.into()
    }
    c
}
impl Api<'_> {
    pub(super) fn users(&self) -> Result<Vec<Value>> {
        Ok(self
            .pages("users.list", "members", json!({}))?
            .iter()
            .map(user)
            .collect())
    }
    pub(super) fn member(&self, key: &str) -> Result<Value> {
        let key = key.trim_start_matches('@');
        let data = if ident(key, "UW") {
            self.call("users.info", json!({"user":key}))?
        } else if key.contains('@') {
            self.call("users.lookupByEmail", json!({"email":key}))?
        } else {
            let list = self.users()?;
            for k in ["name", "displayName"] {
                let hits = list
                    .iter()
                    .filter(|u| u["deleted"] != true && text(u, k).eq_ignore_ascii_case(key))
                    .collect::<Vec<_>>();
                if hits.len() > 1 {
                    return Err(invalid("Ambiguous Slack user"));
                }
                if let Some(u) = hits.first() {
                    return Ok((*u).clone());
                }
            }
            return Err(Error("NOT_FOUND", "Slack user not found".into()));
        };
        Ok(user(&data["user"]))
    }
    fn channels(&self, private: bool, archived: bool) -> Result<Vec<Value>> {
        Ok(self.pages("conversations.list","channels",json!({"types":if private{"private_channel"}else{"public_channel,private_channel"},"exclude_archived":!archived}))?.iter().map(channel).collect())
    }
    pub(super) fn channel(&self, key: &str) -> Result<Value> {
        let id = if ident(key, "CG") {
            key.to_string()
        } else {
            let c = self
                .channels(false, true)?
                .into_iter()
                .find(|c| c["name"] == key.trim_start_matches('#'))
                .ok_or_else(|| Error("NOT_FOUND", format!("Channel not found: {key}")))?;
            text(&c, "id").to_owned()
        };
        Ok(channel(
            &self.call("conversations.info", json!({"channel":id}))?["channel"],
        ))
    }
}
fn print_user(v: &Value) {
    let mut flags = vec![];
    if v["isOwner"] == true {
        flags.push("owner")
    } else if v["isAdmin"] == true {
        flags.push("admin")
    }
    for (k, label) in [
        ("isRestricted", "guest"),
        ("isBot", "bot"),
        ("deleted", "deactivated"),
    ] {
        if v[k] == true {
            flags.push(label)
        }
    }
    print!(
        "{}",
        v["realName"].as_str().unwrap_or_else(|| text(v, "name"))
    );
    if !flags.is_empty() {
        print!(" [{}]", flags.join(", "))
    }
    println!(
        "\n  ID: {}\n  Display name: {}",
        text(v, "id"),
        v["displayName"].as_str().unwrap_or("(none)")
    );
    opt(v, "email", "  Email");
    opt(v, "title", "  Title")
}
fn print_channel(c: &Value) {
    let mut flags = vec![if c["isPrivate"] == true {
        "private"
    } else {
        "public"
    }];
    if c["isArchived"] == true {
        flags.push("archived")
    }
    if c["isMember"] == true {
        flags.push("member")
    }
    println!(
        "#{} [{}]\n  ID: {}",
        text(c, "name"),
        flags.join(", "),
        text(c, "id")
    );
    if let Some(n) = c.get("numMembers") {
        println!("  Members: {n}")
    }
    opt(c, "topic", "  Topic");
    opt(c, "purpose", "  Purpose")
}
fn members(api: &Api, a: &Args, c: &Value, op: &str) -> Result<Value> {
    let ids = api.pages(
        "conversations.members",
        "members",
        json!({"channel":c["id"]}),
    )?;
    if op == "members" {
        let users = api
            .users()?
            .into_iter()
            .filter(|u| ids.contains(&u["id"]))
            .collect::<Vec<_>>();
        if !a.has("json") {
            println!("Members of #{} ({})\n", text(c, "name"), users.len());
            for u in &users {
                println!(
                    "{}  {}",
                    text(u, "id"),
                    u["realName"].as_str().unwrap_or_else(|| text(u, "name"))
                )
            }
        }
        return Ok(json!({"channel":c,"members":users}));
    }
    let mut selected = vec![];
    let mut skipped = vec![];
    let invite = op == "invite";
    for key in a.pos[1..].iter().flat_map(|v| v.split(',')) {
        let u = api.member(key.trim())?;
        if u["deleted"] == true || u["isBot"] == true {
            return Err(invalid("Expected an active Slack member"));
        }
        if ids.contains(&u["id"]) == invite {
            skipped.push(u)
        } else if !selected.contains(&u) {
            selected.push(u)
        }
    }
    if invite && !selected.is_empty() {
        api.call("conversations.invite",json!({"channel":c["id"],"users":selected.iter().map(|u|text(u,"id")).collect::<Vec<_>>().join(",")}))?;
    } else if !invite {
        for u in &selected {
            api.call(
                "conversations.kick",
                json!({"channel":c["id"],"user":u["id"]}),
            )?;
        }
    }
    if !a.has("json") {
        if selected.is_empty() {
            println!("Nothing was changed")
        } else {
            println!(
                "{} #{}: {}",
                if invite {
                    "Invited to"
                } else {
                    "Uninvited from"
                },
                text(c, "name"),
                selected
                    .iter()
                    .map(|u| text(u, "name"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
    Ok(json!({"channel":c,"changed":selected,"skipped":skipped}))
}
pub(super) fn run(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let json = a.has("json");
    let op = a.path[2].as_str();
    let data = match (a.path[1].as_str(), op) {
        ("users", "list") => {
            let users = api
                .users()?
                .into_iter()
                .filter(|u| {
                    (a.has("include-bots") || u["isBot"] != true)
                        && (a.has("include-deleted") || u["deleted"] != true)
                })
                .collect::<Vec<_>>();
            if !json {
                if users.is_empty() {
                    println!("No users found")
                } else {
                    println!("Users ({})\n", users.len());
                    for u in &users {
                        print_user(u)
                    }
                }
            }
            json!({"users":users})
        }
        ("users", "get") => {
            let u = api.member(a.arg(0)?)?;
            if !json {
                print_user(&u)
            }
            json!({"user":u})
        }
        (_, "list") => {
            let channels = api.channels(a.has("private-only"), a.has("include-archived"))?;
            if !json {
                if channels.is_empty() {
                    println!("No channels found")
                } else {
                    println!("Channels ({})\n", channels.len());
                    for c in &channels {
                        print_channel(c)
                    }
                }
            }
            json!({"channels":channels})
        }
        (_, "leave") => {
            let mut rows = vec![];
            let mut seen = std::collections::HashSet::new();
            let channels = a
                .pos
                .iter()
                .map(|key| api.channel(key))
                .collect::<Result<Vec<_>>>()?;
            for c in channels {
                if !seen.insert(c["id"].clone()) {
                    continue;
                }
                let changed = c["isMember"] == true;
                if changed {
                    api.call("conversations.leave", json!({"channel":c["id"]}))?;
                }
                if !json {
                    if changed {
                        println!("Left #{} ({})", text(&c, "name"), text(&c, "id"))
                    } else {
                        println!("Skipped #{}: not a member", text(&c, "name"))
                    }
                }
                rows.push(json!({"channel":c,"changed":changed}))
            }
            json!({"results":rows})
        }
        _ => {
            let name = a.arg(0)?;
            let mut c = if op == "create" {
                channel(
                    &api.call(
                        "conversations.create",
                        json!({"name":name.trim_start_matches('#'),"is_private":a.has("private")}),
                    )?["channel"],
                )
            } else {
                api.channel(name)?
            };
            match op {
                "invite" | "uninvite" | "members" => members(api, a, &c, op)?,
                "archive" | "unarchive" => {
                    let changed = (c["isArchived"] == true) != (op == "archive");
                    if changed {
                        api.call(&format!("conversations.{op}"), json!({"channel":c["id"]}))?;
                    }
                    if !json {
                        if changed {
                            println!(
                                "{} #{} ({})",
                                if op == "archive" {
                                    "Archived"
                                } else {
                                    "Unarchived"
                                },
                                text(&c, "name"),
                                text(&c, "id")
                            )
                        } else {
                            println!(
                                "#{} is {} archived; nothing was changed",
                                text(&c, "name"),
                                if op == "archive" { "already" } else { "not" }
                            )
                        }
                    }
                    json!({"channel":c,"changed":changed})
                }
                "create" | "set" | "get" => {
                    if op == "set" && !["name", "topic", "purpose"].iter().any(|k| a.has(k)) {
                        return Err(invalid("Choose --name, --topic or --purpose"));
                    }
                    for (k, method) in [
                        ("name", "rename"),
                        ("topic", "setTopic"),
                        ("purpose", "setPurpose"),
                    ] {
                        if let Some(v) = a.get(k)
                            && c[k] != v
                        {
                            api.call(
                                &format!("conversations.{method}"),
                                json!({"channel":c["id"],(k):v}),
                            )?;
                            c[k] = v.into()
                        }
                    }
                    if !json {
                        if op == "create" {
                            println!("Created")
                        } else if op == "set" {
                            println!("Updated")
                        }
                        print_channel(&c)
                    }
                    json!({"channel":c})
                }
                _ => return Err(invalid("Unknown channel command")),
            }
        }
    };
    if json {
        println!("{data:#}")
    }
    Ok(())
}
