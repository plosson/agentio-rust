use super::*;

fn validate_label(label: &Value) -> Result<()> {
    response::present(label, "label.id")?;
    require_id(label)?;
    require_field(&label["name"], "label name")
}

fn all_labels(client: &Client) -> Result<Vec<Value>> {
    let data = fetch(client, "/labels", None)?;
    let failed = |e| mail_error(e, None, "Gmail API error");
    let mut all = response::rows(
        &data,
        "labels",
        r#"(await this.gmail.users.labels.list({ userId: "me" })).data.labels"#,
        "(l) => this.mapLabel(l)",
    )
    .map_err(failed)?
    .to_vec();
    all.iter().try_for_each(validate_label).map_err(failed)?;
    all.sort_by(|a, b| {
        (a["type"] != "system")
            .cmp(&(b["type"] != "system"))
            .then_with(|| crate::cli::compare_names(text(a, "name"), text(b, "name")))
    });
    Ok(all)
}

fn label<'a>(all: &'a [Value], s: &str) -> Result<&'a Value> {
    all.iter()
        .find(|l| l["id"] == s)
        .or_else(|| {
            all.iter()
                .find(|l| text(l, "name").to_lowercase() == s.to_lowercase())
        })
        .ok_or_else(|| Error("NOT_FOUND", format!("Label not found: {s}")))
}
fn resolve(all: &[Value], names: &[String]) -> Result<Vec<Value>> {
    // Bulk operations use maps, where later entries replace earlier ones.
    // Rename/delete use the first match in the sorted list instead.
    let mut ids = std::collections::HashMap::new();
    let mut by_name = std::collections::HashMap::new();
    for row in all {
        if let Some(id) = row["id"].as_str() {
            ids.insert(id, &row["id"]);
        }
        by_name.insert(text(row, "name").to_lowercase(), &row["id"]);
    }
    names
        .iter()
        .map(|name| {
            ids.get(name.as_str())
                .or_else(|| by_name.get(&name.to_lowercase()))
                .copied()
                .cloned()
                .ok_or_else(|| Error("NOT_FOUND", format!("Label not found: {name}")))
        })
        .collect()
}
pub(super) fn flags<'a>(a: &'a Args, key: &str) -> &'a [String] {
    a.flags.get(key).map(Vec::as_slice).unwrap_or_default()
}
pub(super) fn actions(client: &Client, a: &Args) -> Result<Value> {
    let mut action = json!({});
    let lookup = |flag| {
        let data = all_labels(client)?;
        resolve(&data, flags(a, flag))
    };
    match (a.has("apply"), a.has("remove")) {
        (true, true) => {
            // Both lookups run before any message or filter mutation.
            let (add, remove) = std::thread::scope(|scope| {
                let add = scope.spawn(|| lookup("apply"));
                let remove = lookup("remove");
                (add.join().unwrap(), remove)
            });
            action["addLabelIds"] = json!(add?);
            action["removeLabelIds"] = json!(remove?);
        }
        (true, false) => action["addLabelIds"] = json!(lookup("apply")?),
        (false, true) => action["removeLabelIds"] = json!(lookup("remove")?),
        (false, false) => (),
    }
    if let Some(address) = a.get("forward").filter(|s| !s.is_empty()) {
        action["forward"] = address.into();
    }
    Ok(action)
}
pub(super) fn criteria(a: &Args) -> Result<Value> {
    let mut c = json!({});
    for (k, key) in [
        ("from", "from"),
        ("to", "to"),
        ("subject", "subject"),
        ("query", "query"),
        ("negated-query", "negatedQuery"),
    ] {
        if let Some(v) = a.get(k).filter(|s| !s.is_empty()) {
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
            c["size"] = decimal(s)
                .filter(|n| *n >= 0)
                .ok_or_else(|| invalid("--size must be a non-negative integer (bytes)"))?
                .into();
            c["sizeComparison"] = cmp.into();
        }
        (Some(_), Some(_)) => {
            return Err(invalid(
                "--size-comparison must be \"larger\" or \"smaller\"",
            ));
        }
        (None, None) => (),
        _ => return Err(invalid("--size and --size-comparison must be set together")),
    }
    if c == json!({}) {
        return Err(invalid(
            "At least one criterion is required\nSuggestion: Use --from, --to, --subject, --query, --negated-query, --has-attachment, --exclude-chats, or --size",
        ));
    }
    if !a.has("apply") && !a.has("remove") && a.get("forward").is_none_or(str::is_empty) {
        return Err(invalid(
            "At least one action is required\nSuggestion: Use --apply, --remove, or --forward",
        ));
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
        if c[key].is_null()
            || c[key] == false
            || c[key] == ""
            || (key == "size"
                && (!c[key].is_number()
                    || !matches!(text(c, "sizeComparison"), "larger" | "smaller")))
        {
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
    if let Some(email) = action["forward"].as_str().filter(|s| !s.is_empty()) {
        right.push(if detail {
            format!("  Forward:        {email}")
        } else {
            format!("forward:{email}")
        });
    }
    if !detail {
        if left.is_empty() {
            left.push("(no criteria)".into());
        }
        if right.is_empty() {
            right.push("(no action)".into());
        }
    }
    let sep = if detail { "\n" } else { " " };
    (left.join(sep), right.join(sep))
}
fn delete_many(client: &Client, a: &Args, draft: bool) -> Result<()> {
    let (kind, base) = if draft {
        ("draft", "/drafts")
    } else {
        ("filter", "/settings/filters")
    };
    let mut failed = false;
    for id in &a.pos {
        match client.request("DELETE", &format!("{base}/{}", enc(id)), Value::Null) {
            Ok(_) => println!("Deleted {kind}: {id}"),
            Err(Error(code, msg)) => {
                failed = true;
                let reason =
                    if draft && (msg.contains("404") || msg.to_lowercase().contains("not found")) {
                        format!("Draft not found: {id}")
                    } else if !draft && code == "NOT_FOUND" {
                        format!("Filter not found: {id}")
                    } else {
                        format!("Failed to delete {kind}: {msg}")
                    };
                eprintln!("Failed to delete {kind} {id}: {reason}");
            }
        }
    }
    if failed {
        return Err(Error("MAIL_PARTIAL_FAILURE", String::new()));
    }
    Ok(())
}
pub(super) fn run(client: &Client, a: &Args, op: &str) -> Result<()> {
    let (filter, labels) = match op {
        "archive" | "label" => return batch::run(Some(client), a, op),
        "filters delete" | "draft delete" => return delete_many(client, a, op == "draft delete"),
        "labels create" => {
            let l=client.request("POST","/labels",json!({"name":a.arg(0)?,"messageListVisibility":"show","labelListVisibility":"labelShow"}))
                .map_err(|e|mail_error(e,None,"Failed to create label"))?;
            validate_label(&l).map_err(|e| mail_error(e, None, "Failed to create label"))?;
            println!(
                "Created label: {}\nID: {}",
                text(&l, "name"),
                text(&l, "id")
            );
            return Ok(());
        }
        "filters create" => {
            let criteria = criteria(a)?;
            let action = actions(client, a)?;
            let created = client
                .request(
                    "POST",
                    "/settings/filters",
                    json!({"criteria":criteria,"action":action}),
                )
                .map_err(|e| mail_error(e, None, "Failed to create filter"))?;
            require_id(&created).map_err(|e| mail_error(e, None, "Failed to create filter"))?;
            (created, all_labels(client))
        }
        "filters list" | "filters get" => {
            // The label directory is independent of the requested filters.
            std::thread::scope(|scope| {
                let labels = scope.spawn(|| all_labels(client));
                let filter = if op == "filters list" {
                    fetch(client, "/settings/filters", None)
                } else {
                    let id = a.arg(0)?;
                    client
                        .request(
                            "GET",
                            &format!("/settings/filters/{}", enc(id)),
                            Value::Null,
                        )
                        .map_err(|e| {
                            if e.0 == "NOT_FOUND" {
                                Error("NOT_FOUND", format!("Filter not found: {id}"))
                            } else {
                                mail_error(e, None, "Gmail API error")
                            }
                        })
                };
                Ok::<_, Error>((filter?, labels.join().unwrap()))
            })?
        }
        _ => (Value::Null, all_labels(client)),
    };
    match op {
        "filters list" => items(&filter, "filter").iter().try_for_each(require_id),
        "filters get" => require_id(&filter),
        _ => Ok(()),
    }
    .map_err(|e| mail_error(e, None, "Gmail API error"))?;
    let all = labels?;
    match op {
        "labels list" => {
            if all.is_empty() {
                println!("No labels found");
                return Ok(());
            }
            let w = all
                .iter()
                .map(|l| text(l, "name").encode_utf16().count())
                .max()
                .unwrap_or(4)
                .max(4);
            println!("{:w$}  {:6}  ID", "NAME", "TYPE");
            for l in &all {
                let name = text(l, "name");
                let w = w - name.encode_utf16().count() + name.chars().count();
                println!(
                    "{:w$}  {:6}  {}",
                    name,
                    if l["type"] == "system" {
                        "system"
                    } else {
                        "user"
                    },
                    text(l, "id")
                );
            }
            println!("\n{} label(s)", all.len());
        }
        "labels delete" | "labels rename" => {
            let old = label(&all, a.arg(0)?)?;
            let id = text(old, "id");
            let name = text(old, "name");
            if old["type"] == "system" {
                let verb = if op == "labels delete" {
                    "delete"
                } else {
                    "rename"
                };
                return Err(invalid(format!("Cannot {verb} system label: {name}")));
            }
            let path = format!("/labels/{}", enc(id));
            if op == "labels delete" {
                client
                    .request("DELETE", &path, Value::Null)
                    .map_err(|e| mail_error(e, None, "Failed to delete label"))?;
                println!("Deleted label: {name} ({id})");
            } else {
                let l = client
                    .request("PATCH", &path, json!({"name":a.arg(1)?}))
                    .map_err(|e| mail_error(e, None, "Failed to rename label"))?;
                validate_label(&l).map_err(|e| mail_error(e, None, "Failed to rename label"))?;
                println!(
                    "Renamed label: {} -> {}\nID: {}",
                    a.arg(0)?,
                    text(&l, "name"),
                    js_field(&l, "id")
                );
            }
        }
        "filters list" => {
            let data = filter;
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
            let f = filter;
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
            let f = filter;
            let (c, act) = filter_lines(&f, &all, false);
            println!("Created filter: {}\n  {c}  ->  {act}", text(&f, "id"));
        }
        _ => return Err(invalid("Unknown Gmail command")),
    }
    Ok(())
}
