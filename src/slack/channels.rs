use super::*;
fn identity(v: &Value) -> Value {
    let mut fields = json!({});
    for key in ["id", "name"] {
        if let Some(value) = v.get(key) {
            fields[key] = value.clone();
        }
    }
    fields
}
fn user(v: &Value) -> Value {
    let mut u = identity(v);
    let p = &v["profile"];
    for (field, key) in [
        ("real_name", "realName"),
        ("display_name", "displayName"),
        ("email", "email"),
        ("title", "title"),
    ] {
        let value = if field == "real_name" && !js_truthy(&p[field]) {
            &v[field]
        } else {
            &p[field]
        };
        if js_truthy(value) {
            u[key] = value.clone()
        }
    }
    for (field, key) in [
        ("is_admin", "isAdmin"),
        ("is_owner", "isOwner"),
        ("is_bot", "isBot"),
        ("deleted", "deleted"),
        ("is_restricted", "isRestricted"),
    ] {
        u[key] = (js_truthy(&v[field]) || field == "is_bot" && v["id"] == "USLACKBOT").into()
    }
    u
}
fn channel_response(data: &Value) -> Result<Value> {
    channel(decode::required(data.get("channel"), "raw.id")?)
}
fn channel(v: &Value) -> Result<Value> {
    let mut c = identity(v);
    for (raw, key) in [
        ("is_private", "isPrivate"),
        ("is_archived", "isArchived"),
        ("is_member", "isMember"),
    ] {
        c[key] = js_truthy(&v[raw]).into();
    }
    for k in ["topic", "purpose"] {
        let value = &v[k]["value"];
        if js_truthy(value) {
            c[k] = value.clone();
        }
    }
    if let Some(n) = v.get("num_members") {
        c["numMembers"] = n.clone()
    }
    if let Some(t) = decode::optional_date(&v["created"])? {
        c["created"] = t.into()
    }
    Ok(c)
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
        let key = key.trim_matches(js_space);
        if key.is_empty() {
            return Err(invalid(
                "A user id or email address is required\nSuggestion: See: agentio slack users list",
            ));
        }
        let data = if ident(key, "UW") {
            self.call("users.info", json!({"user":key}))?
        } else if is_user(key) {
            self.call("users.lookupByEmail", json!({"email":key}))?
        } else {
            return Err(invalid(format!(
                "\"{key}\" is neither a Slack user id (U…) nor an email address"
            )));
        };
        Ok(user(decode::required(data.get("user"), "raw.profile")?))
    }
    fn channels(&self, private: bool, archived: bool) -> Result<Vec<Value>> {
        self.list_channels(
            if private {
                "private_channel"
            } else {
                "public_channel,private_channel"
            },
            archived,
        )
    }
    pub(super) fn list_channels(&self, types: &str, archived: bool) -> Result<Vec<Value>> {
        self.collect_pages(
            "conversations.list",
            json!({"types":types,"exclude_archived":!archived}),
            |data, rows| {
                for raw in decode::List::Channels.read(&data["channels"])? {
                    rows.push(channel(raw)?);
                }
                Ok(())
            },
        )
    }
    pub(super) fn channel(&self, key: &str) -> Result<Value> {
        let key = key.trim_matches(js_space);
        if key.is_empty() {
            return Err(invalid(
                "A channel id or name is required\nSuggestion: See: agentio slack channels list",
            ));
        }
        if ident(key, "CG") {
            return channel_response(&self.call(
                "conversations.info",
                json!({"channel":key,"include_num_members":true}),
            )?);
        }
        let name = channel_name(key)?;
        self.channels(false,true)?.into_iter().find(|c|c["name"]==name)
            .ok_or_else(||Error("NOT_FOUND",format!("No channel named #{name} is visible to you\nSuggestion: Private channels are visible only to their members; see: agentio slack channels list")))
    }
}
pub(super) fn is_user(key: &str) -> bool {
    ident(key, "UW")
        || key.split_once('@').is_some_and(|(a, b)| {
            !a.is_empty() && !b.is_empty() && !b.contains('@') && !key.contains(js_space)
        })
}
fn channel_name(input: &str) -> Result<&str> {
    let s = input.trim_matches(js_space);
    let name = s.strip_prefix('#').unwrap_or(s);
    if name.is_empty() {
        return Err(invalid("A channel name is required"));
    }
    let n = name.encode_utf16().count();
    if n > 80 {
        return Err(invalid(format!(
            "A channel name has at most 80 characters, not {n}"
        )));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid(format!(
            "\"{name}\" is not a valid channel name\nSuggestion: Use only lowercase letters, digits, hyphens and underscores, such as team-design"
        )));
    }
    Ok(name)
}
fn user_flags(v: &Value) -> String {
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
    if flags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", flags.join(", "))
    }
}
fn print_user(v: &Value) {
    let name = v
        .get("realName")
        .map(js_label)
        .unwrap_or_else(|| js_field(v, "name"));
    println!(
        "{}{}\n  ID: {}\n  Display name: {}",
        name,
        user_flags(v),
        js_field(v, "id"),
        v.get("displayName")
            .map(js_label)
            .unwrap_or_else(|| "(none)".into())
    );
    for (field, label) in [("email", "Email"), ("title", "Title")] {
        if let Some(value) = v.get(field) {
            println!("  {label}: {}", js_label(value))
        }
    }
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
        js_field(c, "name"),
        flags.join(", "),
        js_field(c, "id")
    );
    if let Some(n) = c.get("numMembers") {
        println!("  Members: {}", js_label(n))
    }
    for (field, label) in [("topic", "Topic"), ("purpose", "Purpose")] {
        if let Some(value) = c.get(field) {
            println!("  {label}: {}", js_label(value))
        }
    }
}
mod changes;
use changes::*;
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
        (_, "leave") => leave(api, a)?,
        (_, "invite" | "uninvite" | "members") => members(api, a, op)?,
        _ => {
            let mut c = resolve(api, a, op)?;
            match op {
                "archive" | "unarchive" => {
                    let changed = (c["isArchived"] == true) != (op == "archive");
                    if changed {
                        api.call(&format!("conversations.{op}"), json!({"channel":c["id"]}))?;
                        c["isArchived"] = (op == "archive").into();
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
