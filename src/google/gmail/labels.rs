use super::*;
use std::time::{Duration, Instant};
fn label<'a>(all: &'a [Value], s: &str) -> Result<&'a Value> {
    all.iter()
        .find(|l| l["id"] == s)
        .or_else(|| all.iter().find(|l| text(l, "name").eq_ignore_ascii_case(s)))
        .ok_or_else(|| Error("NOT_FOUND", format!("Label not found: {s}")))
}
fn resolve(all: &[Value], names: &[String]) -> Result<Vec<String>> {
    names
        .iter()
        .map(|s| Ok(text(label(all, s)?, "id").into()))
        .collect()
}
fn flags<'a>(a: &'a Args, key: &str) -> &'a [String] {
    a.flags.get(key).map(Vec::as_slice).unwrap_or_default()
}
pub(super) fn batch(client: Option<&Client>, a: &Args, op: &str) -> Result<()> {
    let mut ids = a.pos.clone();
    if ids.is_empty() && !std::io::stdin().is_terminal() {
        ids = std::io::read_to_string(std::io::stdin())?
            .split_whitespace()
            .map(str::to_string)
            .collect();
    }
    if ids.is_empty() {
        return Err(invalid("No IDs provided"));
    }
    let chunk = a
        .get("chunk-size")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(1000)
        .min(1000);
    let retries = a
        .get("max-retries")
        .unwrap_or("5")
        .parse::<u32>()
        .unwrap_or_default();
    let add = flags(a, "apply");
    let inbox = ["INBOX".to_string()];
    let remove = if op == "archive" {
        &inbox[..]
    } else {
        flags(a, "remove")
    };
    if add.is_empty() && remove.is_empty() {
        return Err(invalid("Specify --apply or --remove"));
    }
    let Some(client) = client else {
        if a.has("thread") {
            eprintln!(
                "would expand {} thread(s) to messages; chunk count below assumes 1 message/thread",
                ids.len()
            );
        }
        println!(
            "[dry-run] {op}\n  ids: {}\n  chunk size: {chunk}\n  chunks: {}",
            ids.len(),
            ids.len().div_ceil(chunk)
        );
        if !add.is_empty() {
            println!("  add labels: {}", add.join(", "));
        }
        if !remove.is_empty() {
            println!("  remove labels: {}", remove.join(", "));
        }
        println!("  no API calls made");
        return Ok(());
    };
    let mut req = if op == "archive" {
        json!({"removeLabelIds":["INBOX"]})
    } else {
        let labels = client.get("/labels")?;
        let all = items(&labels, "labels");
        json!({"addLabelIds":resolve(all,add)?,"removeLabelIds":resolve(all,remove)?})
    };
    if ids.len() == 1 && !a.has("thread") {
        client.call("POST", &format!("/messages/{}/modify", enc(&ids[0])), req)?;
        if op == "archive" {
            println!("Archived: {}", ids[0]);
        } else {
            let mut changes = vec![];
            if !add.is_empty() {
                changes.push(format!("applied [{}]", add.join(", ")));
            }
            if !remove.is_empty() {
                changes.push(format!("removed [{}]", remove.join(", ")));
            }
            println!("message {}: {}", ids[0], changes.join("; "));
        }
        return Ok(());
    }
    if a.has("thread") {
        let mut expanded = vec![];
        for id in ids {
            let t = client.get(&format!("/threads/{}?format=minimal", enc(&id)))?;
            for m in items(&t, "messages") {
                expanded.push(text(m, "id").to_owned());
            }
        }
        ids = expanded;
    }
    let count = ids.len().div_ceil(chunk);
    let mut ok = 0;
    for (index, slice) in ids.chunks(chunk).enumerate() {
        req["ids"] = json!(slice);
        let start = Instant::now();
        for attempt in 0..=retries {
            match client.call("POST", "/messages/batchModify", req.clone()) {
                Ok(_) => {
                    ok += slice.len();
                    eprintln!(
                        "[{op}] chunk {}/{count} ({} ids) ok in {}ms",
                        index + 1,
                        slice.len(),
                        start.elapsed().as_millis()
                    );
                    break;
                }
                Err(Error(code, msg))
                    if (code == "RATE_LIMITED" || msg.contains("HTTP 5")) && attempt < retries =>
                {
                    std::thread::sleep(Duration::from_millis(500 << attempt.min(5)))
                }
                Err(e) => {
                    eprintln!(
                        "[{op}] chunk {}/{count} ({} ids) FAILED in {}ms: {}",
                        index + 1,
                        slice.len(),
                        start.elapsed().as_millis(),
                        e.1
                    );
                    break;
                }
            }
        }
    }
    println!("{op}: {ok}/{} succeeded across {count} chunk(s)", ids.len());
    if ok != ids.len() {
        return Err(Error("API_ERROR", "Some chunks failed".into()));
    }
    Ok(())
}
fn criteria(a: &Args) -> Result<Value> {
    let mut c = json!({});
    for (k, key) in [
        ("from", "from"),
        ("to", "to"),
        ("subject", "subject"),
        ("query", "query"),
        ("negated-query", "negatedQuery"),
    ] {
        if let Some(v) = a.get(k) {
            c[key] = v.into();
        }
    }
    for (k, key) in [
        ("has-attachment", "hasAttachment"),
        ("exclude-chats", "excludeChats"),
    ] {
        if a.has(k) {
            c[key] = true.into();
        }
    }
    match (a.get("size"), a.get("size-comparison")) {
        (Some(s), Some(cmp @ ("larger" | "smaller"))) => {
            c["size"] = s
                .parse::<u64>()
                .map_err(|_| invalid("Invalid size"))?
                .into();
            c["sizeComparison"] = cmp.into();
        }
        (None, None) => {}
        _ => {
            return Err(invalid(
                "Use --size with --size-comparison larger or smaller",
            ));
        }
    }
    if c == json!({}) {
        return Err(invalid("Missing filter criteria"));
    }
    Ok(c)
}
fn filter_lines(f: &Value, all: &[Value], detail: bool) -> (String, String) {
    let c = &f["criteria"];
    let action = &f["action"];
    let mut left = vec![];
    let mut right = vec![];
    for (key, short, long) in [
        ("from", "from", "From"),
        ("to", "to", "To"),
        ("subject", "subject", "Subject"),
        ("query", "query", "Query"),
        ("negatedQuery", "-query", "Negated query"),
        ("hasAttachment", "has", "Has attachment"),
        ("excludeChats", "exclude", "Exclude chats"),
        ("size", "size", "Size"),
    ] {
        if c[key].is_null() || c[key] == false {
            continue;
        }
        let val = match key {
            "hasAttachment" => if detail { "yes" } else { "attachment" }.into(),
            "excludeChats" => if detail { "yes" } else { "chats" }.into(),
            "size" => {
                if detail {
                    format!("{} {} bytes", text(c, "sizeComparison"), c[key])
                } else {
                    format!("{}:{}", text(c, "sizeComparison"), c[key])
                }
            }
            _ => text(c, key).into(),
        };
        left.push(if detail {
            format!("  {:16}{val}", format!("{long}:"))
        } else {
            format!("{short}:{val}")
        });
    }
    for (k, sign, name) in [
        ("addLabelIds", "+", "Apply labels:"),
        ("removeLabelIds", "-", "Remove labels:"),
    ] {
        let names = items(action, k)
            .iter()
            .filter_map(Value::as_str)
            .map(|id| {
                all.iter()
                    .find(|l| l["id"] == id)
                    .map_or(id, |l| text(l, "name"))
            })
            .collect::<Vec<_>>();
        if detail && !names.is_empty() {
            right.push(format!("  {name:16}{}", names.join(", ")));
        } else {
            right.extend(names.iter().map(|n| format!("{sign}{n}")));
        }
    }
    if let Some(email) = action["forward"].as_str() {
        right.push(if detail {
            format!("  Forward:        {email}")
        } else {
            format!("forward:{email}")
        });
    }
    let sep = if detail { "\n" } else { " " };
    (left.join(sep), right.join(sep))
}
pub(super) fn run(client: &Client, a: &Args, op: &str) -> Result<()> {
    if matches!(op, "archive" | "label") {
        return batch(Some(client), a, op);
    }
    if op == "filters delete" {
        for id in &a.pos {
            client.call(
                "DELETE",
                &format!("/settings/filters/{}", enc(id)),
                Value::Null,
            )?;
            println!("Deleted filter: {id}");
        }
        return Ok(());
    }
    if op == "labels create" {
        let l=client.call("POST","/labels",json!({"name":a.arg(0)?,"messageListVisibility":"show","labelListVisibility":"labelShow"}))?;
        println!(
            "Created label: {}\nID: {}",
            text(&l, "name"),
            text(&l, "id")
        );
        return Ok(());
    }
    let result = client.get("/labels")?;
    let mut all = items(&result, "labels").to_vec();
    all.sort_by_key(|l| (l["type"] != "system", text(l, "name").to_lowercase()));
    match op {
        "labels list" => {
            if all.is_empty() {
                println!("No labels found");
                return Ok(());
            }
            let w = all
                .iter()
                .map(|l| text(l, "name").chars().count())
                .max()
                .unwrap_or(4)
                .max(4);
            println!("{:w$}  {:6}  ID", "NAME", "TYPE");
            for l in &all {
                println!(
                    "{:w$}  {:6}  {}",
                    text(l, "name"),
                    text(l, "type"),
                    text(l, "id")
                );
            }
            println!("\n{} label(s)", all.len());
        }
        "labels delete" | "labels rename" => {
            let old = label(&all, a.arg(0)?)?;
            let id = text(old, "id");
            let name = text(old, "name");
            let path = format!("/labels/{}", enc(id));
            if op == "labels delete" {
                client.call("DELETE", &path, Value::Null)?;
                println!("Deleted label: {name} ({id})");
            } else {
                let l = client.call("PATCH", &path, json!({"name":a.arg(1)?}))?;
                println!(
                    "Renamed label: {} -> {}\nID: {id}",
                    a.arg(0)?,
                    text(&l, "name")
                );
            }
        }
        "filters list" => {
            let data = client.get("/settings/filters")?;
            let filters = items(&data, "filter");
            if filters.is_empty() {
                println!("No filters found");
                return Ok(());
            }
            let w = filters
                .iter()
                .map(|f| text(f, "id").len())
                .max()
                .unwrap_or(2)
                .max(2);
            for f in filters {
                let (c, act) = filter_lines(f, &all, false);
                println!("{:w$}  {c}  ->  {act}", text(f, "id"));
            }
            println!("\n{} filter(s)", filters.len());
        }
        "filters get" => {
            let f = client.get(&format!("/settings/filters/{}", enc(a.arg(0)?)))?;
            let (c, act) = filter_lines(&f, &all, true);
            println!("ID:       {}", text(&f, "id"));
            if !c.is_empty() {
                println!("Criteria:\n{c}");
            }
            if !act.is_empty() {
                println!("Action:\n{act}");
            }
        }
        "filters create" => {
            let mut action = json!({});
            for (flag, k) in [("apply", "addLabelIds"), ("remove", "removeLabelIds")] {
                if a.has(flag) {
                    action[k] = json!(resolve(&all, flags(a, flag))?);
                }
            }
            if let Some(forward) = a.get("forward") {
                action["forward"] = forward.into();
            }
            if action == json!({}) {
                return Err(invalid("Missing filter action"));
            }
            let f = client.call(
                "POST",
                "/settings/filters",
                json!({"criteria":criteria(a)?,"action":action}),
            )?;
            let (c, act) = filter_lines(&f, &all, false);
            println!("Created filter: {}\n  {c}  ->  {act}", text(&f, "id"));
        }
        _ => return Err(invalid("Unknown Gmail command")),
    }
    Ok(())
}
