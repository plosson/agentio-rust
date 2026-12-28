use super::*;
use std::io::IsTerminal;

fn thread_from_link(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    let (_, ts) = url.query_pairs().find(|(k, _)| k == "thread_ts")?;
    let (a, b) = ts.split_once('.')?;
    (!a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|x| x.is_ascii_digit()))
        .then(|| ts.into_owned())
}
fn message(m: &Value, source: &str) -> Result<Value> {
    let mut out = json!({});
    if let Some(ts) = m.get("ts") {
        out["ts"] = ts.clone();
    }
    if js_truthy(&m["user"]) {
        out["user"] = m["user"].clone();
    }
    if let Some(bot) = [&m["username"], &m["bot_profile"]["name"]]
        .into_iter()
        .find(|v| js_truthy(v))
    {
        out["botName"] = bot.clone();
    }
    out["text"] = match &m["text"] {
        Value::Null => "".into(),
        value => value.clone(),
    };
    if source == "search" {
        if let Some(ts) = thread_from_link(text(m, "permalink")) {
            out["threadTs"] = ts.into()
        }
    } else if js_truthy(&m["thread_ts"]) {
        out["threadTs"] = m["thread_ts"].clone()
    }
    out["replyCount"] = match &m["reply_count"] {
        Value::Null => 0.into(),
        count => count.clone(),
    };
    out["files"] = Value::Array(
        decode::List::Files
            .read(&m["files"])?
            .iter()
            .filter(|f| js_truthy(&f["id"]))
            .map(file)
            .collect(),
    );
    out["replies"] = json!([]);
    out["source"] = source.into();
    Ok(out)
}
fn reply(m: &Value) -> bool {
    js_truthy(&m["threadTs"]) && m["threadTs"] != m["ts"]
}

#[derive(Default)]
struct ThreadSet {
    seen: HashSet<String>,
    roots: HashMap<Value, usize>,
    messages: Vec<Value>,
}
impl ThreadSet {
    fn place(&mut self, mut m: Value) {
        let ts = js_field(&m, "ts");
        if !self.seen.insert(ts) {
            return;
        }
        if reply(&m) {
            let t = &m["threadTs"];
            if let Some(&i) = self.roots.get(t) {
                self.messages[i]["replies"].as_array_mut().unwrap().push(m);
                return;
            }
            m["parent"] = json!({"ts":t});
        } else {
            self.roots.insert(m["ts"].clone(), self.messages.len());
        }
        self.messages.push(m)
    }
    fn finish(mut self, api: &Api, id: &str) -> Result<Vec<Value>> {
        let mut parents = HashMap::new();
        for m in &mut self.messages {
            m["replies"]
                .as_array_mut()
                .unwrap()
                .sort_by(|a, b| text(a, "ts").cmp(text(b, "ts")));
            if !m["parent"].is_object() {
                continue;
            }
            let ts = &m["parent"]["ts"];
            if parents.contains_key(ts) {
                continue;
            }
            // Only the form body coerces a timestamp to text. Matching the
            // parent and constructing its permalink use the original value.
            check_interpolation(ts).map_err(|_| errors::offline("conversations.replies"))?;
            let mut parent = json!({"ts":ts});
            match api.call(
                "conversations.replies",
                json!({"channel":id,"ts":js_label(ts),"limit":1}),
            ) {
                Ok(data) => {
                    if let Some(row) = items(&data, "messages").first().filter(|r| &r["ts"] == ts) {
                        let found = message(row, "history")?;
                        if let Some(user) = found.get("user") {
                            parent["user"] = user.clone();
                            // Reserve the field before text and files, as in
                            // Slack's parent object before directory lookup.
                            parent["userName"] = user.clone();
                        } else if let Some(bot) = found.get("botName") {
                            parent["userName"] = bot.clone();
                        }
                        parent["text"] = found["text"].clone();
                        parent["files"] = found["files"].clone();
                    }
                }
                Err(e) if skippable(&e, true) => (),
                Err(e) => return Err(e),
            }
            parents.insert(ts.clone(), parent);
        }
        self.messages.sort_by(|a, b| {
            a["parent"]
                .is_object()
                .cmp(&b["parent"].is_object())
                .then_with(|| text(&a["parent"], "ts").cmp(text(&b["parent"], "ts")))
                .then_with(|| text(a, "ts").cmp(text(b, "ts")))
        });
        // The first reply can come from search, even if a later broadcast
        // arrived first. Keep its parent once, after sorting into threads.
        for m in &mut self.messages {
            if let Some(parent) = parents.remove(&m["parent"]["ts"]) {
                m["parent"] = parent;
            }
        }
        Ok(self.messages)
    }
}

fn skippable(e: &Error, member: bool) -> bool {
    matches!(e.0, "SLACK_GONE" | "SLACK_NOT_MEMBER") || (!member && e.0 == "SLACK_SCOPE")
}
fn inside(m: &Value, start: i64, end: i64) -> bool {
    let ms = provider_number(&m["ts"]) * 1000.;
    ms >= start as f64 && ms <= end as f64
}
fn message_page(data: &Value, rows: &mut Vec<Value>, parent: Option<&Value>) -> Result<()> {
    let kind = if parent.is_some() {
        decode::List::Replies
    } else {
        decode::List::History
    };
    for m in kind.read(&data["messages"])? {
        if parent == Some(&m["ts"]) {
            continue;
        }
        rows.push(message(m, "history")?);
    }
    Ok(())
}
fn history(api: &Api, row: &Value, start: i64, end: i64, label: &str) -> Result<ThreadSet> {
    let id = text(row, "id");
    let range = json!({
        "channel":id,
        "oldest":format!("{:.6}",start as f64/1000.),
        "latest":format!("{:.6}",end as f64/1000.),
        "inclusive":true
    });
    let mut entries = api.collect_pages("conversations.history", range, |data, rows| {
        message_page(data, rows, None)
    })?;
    entries.sort_by(|a, b| text(a, "ts").cmp(text(b, "ts")));
    let mut threads = ThreadSet::default();
    let mut parents = vec![];
    let mut broadcasts = vec![];
    for m in entries {
        if reply(&m) {
            broadcasts.push(m);
            continue;
        }
        if provider_number(&m["replyCount"]) > 0. {
            parents.push(m["ts"].clone())
        }
        threads.place(m);
    }
    for ts in parents {
        match api.collect_pages(
            "conversations.replies",
            json!({"channel":id,"ts":ts}),
            |data, rows| message_page(data, rows, Some(&ts)),
        ) {
            Ok(mut replies) => {
                // A reply may refer to a parent on a later page. Place
                // parents first so they don't need a second Slack lookup.
                replies.sort_by(|a, b| text(a, "ts").cmp(text(b, "ts")));
                for r in replies.into_iter().filter(|m| inside(m, start, end)) {
                    threads.place(r)
                }
            }
            Err(e) if skippable(&e, row["isMember"] == true) => {
                eprintln!(
                    "Warning: Could not read a thread in {label}: {}",
                    e.message()
                )
            }
            Err(e) => return Err(e),
        }
    }
    for m in broadcasts {
        threads.place(m)
    }
    Ok(threads)
}
fn search(api: &Api, threads: &mut HashMap<String, ThreadSet>, start: i64, end: i64) -> Result<()> {
    // Slack uses the first ten characters of each padded JS ISO string,
    // including for signed six-digit years. Padding can exceed Date's range.
    let pad = 2 * 86_400_000;
    let day =
        |ms| dates::iso_millis(ms).ok_or_else(|| Error("UNKNOWN_ERROR", "Invalid Date".into()));
    let query = format!(
        "after:{} before:{}",
        &day(start - pad)?[..10],
        &day(end + pad)?[..10]
    );
    let mut matches = vec![];
    let mut truncated = false;
    for page in 1..=decode::MAX_PAGES {
        let data = match api.call(
            "search.messages",
            json!({"query":query,"sort":"timestamp","sort_dir":"asc","count":100,"page":page}),
        ) {
            Ok(data) => data,
            Err(Error("RATE_LIMITED", _)) if page > 1 => {
                truncated = true;
                break;
            }
            Err(Error("RATE_LIMITED" | "SLACK_SCOPE", msg)) => {
                let msg = msg.split("\nSuggestion: ").next().unwrap_or_default();
                eprintln!(
                    "Warning: Search failed ({msg}); replies in threads started before --since may be missing"
                );
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let res = &data["messages"];
        for v in decode::matches(&res["matches"])? {
            let id = text(&v["channel"], "id");
            if id.is_empty() || !v["ts"].is_string() {
                continue;
            }
            let found = message(v, "search")?;
            if threads.contains_key(id) && inside(v, start, end) {
                matches.push((id.to_owned(), found))
            }
        }
        let (total, capped) = decode::page_count(res);
        truncated = capped;
        if page >= total {
            break;
        }
    }
    if truncated {
        eprintln!(
            "Warning: Search stopped before the end (Slack's 10,000-result cap or rate limit); replies in threads started before --since may be missing"
        )
    }
    matches.sort_by(|a, b| text(&a.1, "ts").cmp(text(&b.1, "ts")));
    for (id, m) in matches {
        threads.get_mut(&id).unwrap().place(m)
    }
    Ok(())
}

pub(super) fn collect(api: &Api, a: &Args) -> Result<Value> {
    let since = a.get("since").filter(|s| !s.is_empty()).ok_or_else(|| {
        invalid("--since is required\nSuggestion: For example: --since 2026-10-20")
    })?;
    let start = date(since, false)?;
    let now = Utc::now().timestamp_millis();
    let end = a
        .get("until")
        .filter(|s| !s.is_empty())
        .map(|v| date(v, true))
        .transpose()?
        .unwrap_or(now);
    if start > now {
        return Err(invalid(format!("--since {since} is in the future")));
    }
    if start > end {
        return Err(invalid(format!(
            "--since {since} is after --until {}",
            a.get("until").unwrap_or_default()
        )));
    }
    let mut types = vec![];
    let mut unknown = vec![];
    for t in a
        .get("types")
        .unwrap_or("channel,private,dm,group")
        .split(',')
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty())
    {
        let api_type = match t {
            "channel" => "public_channel",
            "private" => "private_channel",
            "dm" => "im",
            "group" => "mpim",
            _ => {
                unknown.push(t);
                continue;
            }
        };
        if !types.contains(&api_type) {
            types.push(api_type)
        }
    }
    if !unknown.is_empty() || types.is_empty() {
        return Err(invalid(format!(
            "Unknown --types: {}\nSuggestion: Use a comma-separated list of: channel, private, dm, group",
            if unknown.is_empty() {
                "(empty)".into()
            } else {
                unknown.join(", ")
            }
        )));
    }
    if a.has("include-public") && !types.contains(&"public_channel") {
        return Err(invalid(
            "--include-public reads public channels, which --types leaves out\nSuggestion: Add channel to --types",
        ));
    }
    let mut rows = vec![];
    let mut ids = HashSet::new();
    for c in api.pages(
        "users.conversations",
        "channels",
        json!({"types":types.join(","),"exclude_archived":true}),
    )? {
        let id = text(&c, "id");
        let kind = if js_truthy(&c["is_im"]) {
            "dm"
        } else if js_truthy(&c["is_mpim"]) {
            "group"
        } else if js_truthy(&c["is_private"]) {
            "private"
        } else {
            "channel"
        };
        if kind == "dm" && c["user"] == "USLACKBOT" {
            continue;
        }
        ids.insert(id.to_string());
        let name = [text(&c, "name"), text(&c, "user")]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(id);
        let mut row = json!({"id":id,"name":name,"type":kind});
        if !text(&c, "user").is_empty() {
            row["user"] = c["user"].clone()
        }
        row["isMember"] = true.into();
        rows.push(row)
    }
    if a.has("include-public") {
        for c in api.list_channels("public_channel", false)? {
            if !ids.contains(text(&c, "id")) {
                rows.push(json!({"id":c["id"],"name":c["name"],"type":"channel","isMember":false}))
            }
        }
    }
    if let Some(keys) = a.flags.get("channel") {
        let mut picked = vec![];
        for input in keys {
            let input = input.trim_matches(js_space);
            let key = input.strip_prefix('#').unwrap_or(input);
            let c = rows
                .iter()
                .find(|c| c["id"] == key || c["name"] == key)
                .ok_or_else(|| {
                    Error(
                        "NOT_FOUND",
                        format!("You are not in a conversation named {}\nSuggestion: See: agentio slack channels list. Check --types too; for a public channel you are not in, add --include-public", input),
                    )
                })?;
            picked.push(c.clone());
        }
        rows = picked;
    }
    // A channel can be renamed between pages. Resolve selectors first, then
    // retain the last matching metadata without moving the channel.
    let mut unique = serde_json::Map::new();
    for row in rows {
        unique.insert(text(&row, "id").to_owned(), row);
    }
    let rows: Vec<_> = unique.into_iter().map(|(_, row)| row).collect();
    let mut threads = HashMap::new();
    for (i, c) in rows.iter().enumerate() {
        let name = text(c, "name");
        let label = if c["type"] == "dm" {
            format!("the direct message with {name}")
        } else if c["isMember"] == true {
            format!("#{name}")
        } else {
            format!("#{name} (public, not a member)")
        };
        match history(api, c, start, end, &label) {
            Ok(set) => {
                threads.insert(text(c, "id").to_string(), set);
            }
            Err(e) if skippable(&e, c["isMember"] == true) => {
                eprintln!("Warning: Could not read {label}: {}", e.message())
            }
            Err(e) => return Err(e),
        }
        if std::io::stderr().is_terminal() {
            eprint!("\rReading {}/{} conversations…", i + 1, rows.len());
            if i + 1 == rows.len() {
                eprintln!()
            }
        }
    }
    search(api, &mut threads, start, end)?;
    let mut found = vec![];
    for mut c in rows {
        let id = text(&c, "id");
        if let Some(set) = threads.remove(id).filter(|s| !s.messages.is_empty()) {
            c["messages"] = Value::Array(set.finish(api, id)?);
            found.push(c);
        }
    }
    directory::enrich(api, &mut found, a.has("raw"))?;
    found.sort_by_key(|c| std::cmp::Reverse(count(c)));
    let mut result = json!({"since":dates::iso_millis(start),"until":dates::iso_millis(end)});
    result["conversations"] = Value::Array(found);
    Ok(result)
}
