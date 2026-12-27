use super::*;
use crate::plugin_cache;

fn referenced(m: &Value, ids: &mut HashSet<String>) -> Result<()> {
    if js_truthy(&m["user"]) {
        ids.insert(js_field(m, "user"));
    }
    let mut tail = match &m["text"] {
        Value::Null => "",
        Value::String(s) => s.as_str(),
        _ => return Err(Error(
            "UNKNOWN_ERROR",
            r#"(text ?? "").matchAll is not a function. (In '(text ?? "").matchAll(MENTION)', '(text ?? "").matchAll' is undefined)"#.into(),
        )),
    };
    while let Some((_, rest)) = tail.split_once("<@") {
        tail = rest;
        let id_len = rest
            .bytes()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            .count();
        let (id, suffix) = rest.split_at(id_len);
        if id.len() < 2 || !id.starts_with(['U', 'W']) || !suffix.starts_with(['|', '>']) {
            continue;
        }
        let Some((_, after)) = suffix.split_once('>') else {
            break;
        };
        ids.insert(id.into());
        tail = after;
    }
    if m["parent"].is_object() {
        referenced(&m["parent"], ids)?;
    }
    for reply in items(m, "replies") {
        referenced(reply, ids)?;
    }
    Ok(())
}

fn directory(api: &Api, auth: &Value, rows: &[Value]) -> Result<Value> {
    // Bun collects mentions before checking the cache, even in raw mode.
    // Invalid message text stops the export before any file requests.
    let mut ids = HashSet::new();
    for row in rows {
        referenced(row, &mut ids)?;
        for m in items(row, "messages") {
            referenced(m, &mut ids)?;
        }
    }
    let scope = format!(
        "{}:{}",
        js_field(auth, "team_id"),
        js_field(auth, "user_id")
    );
    let home = crate::config_dir().ok_or_else(|| config("Cannot locate Slack directory cache"))?;
    let path = plugin_cache::path(&home, "slack", &scope, "directory")?;
    let now = Utc::now();
    if let Some(data) = plugin_cache::read(&path)
        && let Some(then) = dates::date_millis(&js_field(&data, "fetchedAt"))
            .and_then(DateTime::from_timestamp_millis)
        && let Some(users) = data["users"].as_object()
    {
        let age = now.signed_duration_since(then);
        if age < chrono::Duration::days(1) {
            if age < chrono::Duration::hours(1)
                || ids.iter().all(|id| users.get(id).is_some_and(js_truthy))
            {
                return Ok(data["users"].clone());
            }
        }
    }
    let mut users = json!({});
    for u in api.users()? {
        let mut entry = json!({});
        for k in ["name", "realName", "displayName"] {
            if let Some(v) = u.get(k) {
                entry[k] = v.clone();
            }
        }
        users[js_field(&u, "id")] = entry;
    }
    plugin_cache::write(&path, &json!({"fetchedAt":iso(Utc::now()),"users":users}))?;
    Ok(users)
}

// Slack falls back to the ID only when the directory has no name.
// An empty username still appears as an empty string in the export.
fn name(users: &Value, id: &str) -> Value {
    let entry = &users[id];
    ["displayName", "realName"]
        .into_iter()
        .map(|k| &entry[k])
        .find(|v| js_truthy(v))
        .or_else(|| entry.get("name").filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or_else(|| id.into())
}
fn bare(url: &str) -> &str {
    let s = url
        .split_once(':')
        .filter(|(scheme, _)| {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
        })
        .map(|(_, tail)| tail.strip_prefix("//").unwrap_or(tail))
        .unwrap_or(url);
    s.strip_suffix('/').unwrap_or(s)
}
fn markup(raw: &str, users: &Value, channels: &Value) -> String {
    let mut out = String::new();
    let mut tail = raw;
    while let Some((prefix, rest)) = tail.split_once('<') {
        out.push_str(prefix);
        let Some((tag, end)) = rest.split_once('>') else {
            out.push('<');
            tail = rest;
            break;
        };
        if let Some((extra, _)) = tag.rsplit_once('<') {
            out.push('<');
            out.push_str(extra);
            tail = &rest[extra.len()..];
            continue;
        }
        tail = end;
        let (target, label) = tag.split_once('|').unwrap_or((tag, ""));
        if let Some(id) = target.strip_prefix('@') {
            out.push('@');
            out.push_str(&js_label(&name(users, id)));
        } else if let Some(id) = target.strip_prefix('#') {
            out.push('#');
            out.push_str(if label.is_empty() {
                channels[id]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
            } else {
                label
            });
        } else if let Some(cmd) = target.strip_prefix('!') {
            if !matches!(cmd, "here" | "channel" | "everyone") && !label.is_empty() {
                out.push_str(label)
            } else {
                out.push('@');
                out.push_str(
                    cmd.strip_prefix("subteam^")
                        .filter(|s| {
                            !s.is_empty() && !s.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
                        })
                        .unwrap_or_else(|| cmd.split('^').next().unwrap()),
                )
            }
        } else if label.is_empty() || bare(target) == bare(label) {
            out.push_str(target.strip_prefix("mailto:").unwrap_or(target))
        } else {
            out.push_str(&format!("{label} ({target})"))
        }
    }
    out.push_str(tail);
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

struct Names<'a> {
    users: Value,
    channels: Value,
    team: &'a str,
    raw: bool,
}
impl Names<'_> {
    fn fix(&self, m: &mut Value, id: &str, parent: bool) -> Result<()> {
        if let Some(user) = m["user"].as_str() {
            let entry = &self.users[user];
            m["userName"] = name(&self.users, user);
            for k in ["realName", "displayName"] {
                if let Some(v) = entry.get(k).filter(|v| js_truthy(v)) {
                    m[k] = v.clone()
                }
            }
        } else if js_truthy(&m["user"]) {
            // A non-string ID cannot match a string key in the directory.
            m["userName"] = m["user"].clone();
        } else if !parent {
            m["userName"] = m.get("botName").cloned().unwrap_or_else(|| "unknown".into());
        }
        if !self.raw
            && let Some(t) = m["text"].as_str()
        {
            m["text"] = markup(t, &self.users, &self.channels).into()
        }
        if !self.team.is_empty() {
            // The Slack client builds links after directory resolution but
            // before starting any downloads, including for raw output.
            let ts = match m.get("ts") {
                Some(Value::String(ts)) => ts.as_str(),
                missing @ (None | Some(Value::Null)) => {
                    return Err(js_missing_object(missing, "ts.replace"));
                }
                Some(_) => {
                    return Err(Error(
                        "UNKNOWN_ERROR",
                        r#"ts.replace is not a function. (In 'ts.replace(".", "")', 'ts.replace' is undefined)"#.into(),
                    ));
                }
            };
            let mut link = format!(
                "{}/archives/{id}/p{}",
                self.team.strip_suffix('/').unwrap_or(self.team),
                ts.replacen('.', "", 1)
            );
            if let Some(thread) = m["threadTs"].as_str().filter(|t| *t != ts) {
                link.push_str(&format!("?thread_ts={thread}&cid={id}"))
            }
            m["permalink"] = link.into();
        }
        if let Some(replies) = m.get_mut("replies").and_then(Value::as_array_mut) {
            for reply in replies {
                self.fix(reply, id, false)?;
            }
        }
        Ok(())
    }
}
pub(super) fn enrich(api: &Api, rows: &mut [Value], raw: bool) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let auth = api.auth_test(decode::DIRECTORY)?;
    let users = directory(api, &auth, rows)?;
    let mut channels = json!({});
    for row in rows.iter() {
        if matches!(text(row, "type"), "channel" | "private") {
            channels[text(row, "id")] = row["name"].clone()
        }
    }
    if js_truthy(&auth["url"]) && !auth["url"].is_string() {
        return Err(Error(
            "UNKNOWN_ERROR",
            r#"teamUrl.endsWith is not a function. (In 'teamUrl.endsWith("/")', 'teamUrl.endsWith' is undefined)"#.into(),
        ));
    }
    let names = Names {
        users,
        channels,
        team: text(&auth, "url"),
        raw,
    };
    for row in rows {
        if row["type"] == "dm"
            && let Some(user) = row["user"].as_str()
        {
            row["name"] = name(&names.users, user)
        }
        let id = text(row, "id").to_owned();
        let messages = row["messages"].as_array_mut().unwrap();
        for m in messages.iter_mut() {
            names.fix(m, &id, false)?;
        }
        for thread in older_threads(messages) {
            let visits = thread.len();
            let parent = &mut thread[0]["parent"];
            names.fix(parent, &id, true)?;
            // Bun visits the same parent object for every matching reply.
            // One pass can reveal an escaped mention for the next pass.
            if !raw && let Some(Value::String(text)) = parent.get_mut("text") {
                for _ in 1..visits {
                    if !text.contains(['<', '&']) {
                        break;
                    }
                    let next = markup(text, &names.users, &names.channels);
                    if next == *text {
                        break;
                    }
                    *text = next;
                }
            }
        }
    }
    Ok(())
}
