use super::*;
use std::collections::HashMap;

fn method_error(method: &str, args: &str) -> Error {
    Error("UNKNOWN_ERROR", response::invalid_method(method, args).1)
}

fn folded_name(row: &Value) -> Result<String> {
    row["name"]
        .as_str()
        .map(str::to_lowercase)
        .ok_or_else(|| method_error("l.name.toLowerCase", ""))
}

fn validate_label(label: &Value) -> Result<()> {
    response::present(label, "label.id")?;
    require_id(label)?;
    require_field(&label["name"], "label name")
}

fn name_text(row: &Value) -> Cow<'_, str> {
    row["name"]
        .as_str()
        .map(Cow::Borrowed)
        .unwrap_or_else(|| Cow::Owned(js_label(&row["name"])))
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
    // localeCompare is invoked on the incoming name. Its argument can
    // be coerced to text, but a non-string receiver fails the lookup.
    let mut seen = [false; 2];
    for row in &all {
        let kind = usize::from(row["type"] == "system");
        if seen[kind] && !row["name"].is_string() {
            return Err(failed(response::invalid_method(
                "a.name.localeCompare",
                "b.name",
            )));
        }
        seen[kind] = true;
    }
    all.sort_by(|a, b| {
        (a["type"] != "system")
            .cmp(&(b["type"] != "system"))
            .then_with(|| compare_names(&name_text(a), &name_text(b)))
    });
    Ok(all)
}

fn label<'a>(all: &'a [Value], s: &str) -> Result<&'a Value> {
    if let Some(row) = all.iter().find(|row| row["id"] == s) {
        return Ok(row);
    }
    let wanted = s.to_lowercase();
    for row in all {
        if folded_name(row)? == wanted {
            return Ok(row);
        }
    }
    Err(Error("NOT_FOUND", format!("Label not found: {s}")))
}
fn resolve(all: &[Value], names: &[String]) -> Result<Vec<Value>> {
    // Bulk operations use maps, where later entries replace earlier ones.
    // Rename/delete use the first match in the sorted list instead.
    let mut ids = HashMap::new();
    let mut by_name = HashMap::new();
    for row in all {
        if let Some(id) = row["id"].as_str() {
            ids.insert(id, &row["id"]);
        }
        by_name.insert(folded_name(row)?, &row["id"]);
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
// Promise.all rejects on the first failure. Only independent GETs may
// outlive the caller. All mutations require both successful results.
fn paired_reads<A: Send + 'static, B: Send + 'static>(
    client: &Client,
    left: impl FnOnce(&Client) -> Result<A> + Send + 'static,
    right: impl FnOnce(&Client) -> Result<B> + Send + 'static,
) -> Result<(A, B)> {
    enum Side<A, B> {
        Left(A),
        Right(B),
    }
    fn spawn<T: Send + 'static>(
        client: &Client,
        tx: std::sync::mpsc::Sender<Result<T>>,
        read: impl FnOnce(&Client) -> Result<T> + Send + 'static,
    ) -> Result<()> {
        let base = client.base.to_owned();
        let token = client
            .token
            .as_deref()
            .map(|s| zeroize::Zeroizing::new(s.to_owned()));
        std::thread::Builder::new().spawn(move || {
            let client = Client {
                base: &base,
                token: token.as_ref().map(|s| Cow::Borrowed(s.as_str())),
            };
            let _ = tx.send(read(&client));
        })?;
        Ok(())
    }
    let (tx, rx) = std::sync::mpsc::channel();
    spawn(client, tx.clone(), move |c| left(c).map(Side::Left))?;
    spawn(client, tx, move |c| right(c).map(Side::Right))?;
    let mut a = None;
    let mut b = None;
    for response in rx {
        match response? {
            Side::Left(value) => a = Some(value),
            Side::Right(value) => b = Some(value),
        }
    }
    a.zip(b)
        .ok_or_else(|| Error("API_ERROR", "Gmail read did not finish".into()))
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
            let apply = flags(a, "apply").to_vec();
            let remove = flags(a, "remove").to_vec();
            let (add, remove) = paired_reads(
                client,
                move |c| resolve(&all_labels(c)?, &apply),
                move |c| resolve(&all_labels(c)?, &remove),
            )?;
            action["addLabelIds"] = Value::Array(add);
            action["removeLabelIds"] = Value::Array(remove);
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
            let n = decimal_number(s);
            if !n.is_finite() || n < 0. {
                return Err(invalid("--size must be a non-negative integer (bytes)"));
            }
            c["size"] = json!(n);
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
fn validate_filter(filter: &Value) -> Result<()> {
    response::present(filter, "filter.criteria")?;
    require_id(filter)
}

fn filter_criteria(f: &Value, detail: bool) -> String {
    let c = &f["criteria"];
    let mut left = vec![];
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
        if key == "size" {
            if !c[key].is_number() || !matches!(text(c, "sizeComparison"), "larger" | "smaller") {
                continue;
            }
        } else if !js_truthy(&c[key]) {
            continue;
        }
        let val = match key {
            "hasAttachment" => if detail { "yes" } else { "attachment" }.into(),
            "excludeChats" => if detail { "yes" } else { "chats" }.into(),
            "size" => {
                if detail {
                    format!("{} {} bytes", text(c, "sizeComparison"), js_label(&c[key]))
                } else {
                    format!("{}:{}", text(c, "sizeComparison"), js_label(&c[key]))
                }
            }
            _ => js_label(&c[key]),
        };
        left.push(if detail {
            format!("  {:16}{val}", format!("{long}:"))
        } else {
            format!("{short}:{val}")
        });
    }
    if left.is_empty() && !detail {
        return "(no criteria)".into();
    }
    left.join(if detail { "\n" } else { " " })
}

// Preserve the SDK's distinction between numeric IDs and strings.
// Later rows replace earlier ones in the filter display directory.
type Directory<'a> = HashMap<&'a Value, &'a Value>;
fn directory(all: &[Value]) -> Directory<'_> {
    all.iter().map(|l| (&l["id"], &l["name"])).collect()
}

fn filter_action(f: &Value, labels: &Directory<'_>, detail: bool) -> Result<String> {
    let action = &f["action"];
    let mut right = vec![];
    for (k, sign, name) in [
        ("addLabelIds", "+", "Apply labels:"),
        ("removeLabelIds", "-", "Remove labels:"),
    ] {
        let ids = &action[k];
        if !ids.is_array()
            && (ids.as_str().is_some_and(|s| !s.is_empty()) || js_truthy(&ids["length"]))
        {
            return Err(method_error(
                "ids.map",
                "(id) => labelNamesById.get(id) ?? id",
            ));
        }
        let names = items(action, k)
            .iter()
            .map(|id| labels.get(id).copied().unwrap_or(id));
        if detail && !items(action, k).is_empty() {
            let list = names
                .map(|v| {
                    if v.is_null() {
                        String::new()
                    } else {
                        js_label(v)
                    }
                })
                .collect::<Vec<_>>();
            right.push(format!("  {name:16}{}", list.join(", ")));
        } else {
            right.extend(names.map(|v| format!("{sign}{}", js_label(v))));
        }
    }
    if js_truthy(&action["forward"]) {
        let email = js_label(&action["forward"]);
        right.push(if detail {
            format!("  Forward:        {email}")
        } else {
            format!("forward:{email}")
        });
    }
    if !detail && right.is_empty() {
        return Ok("(no action)".into());
    }
    Ok(right.join(if detail { "\n" } else { " " }))
}

fn column_width(rows: &[Value], key: &str, min: usize) -> usize {
    let mut width = min;
    for row in rows {
        let Some(s) = row[key].as_str() else { return 0 };
        width = width.max(s.encode_utf16().count())
    }
    width
}

fn padded(s: &str, width: usize) -> String {
    format!(
        "{s}{}",
        " ".repeat(width.saturating_sub(s.encode_utf16().count()))
    )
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
fn read_filters(client: &Client, id: Option<&str>) -> Result<Value> {
    let failed = |e| mail_error(e, None, "Gmail API error");
    if let Some(id) = id {
        let filter = client
            .request(
                "GET",
                &format!("/settings/filters/{}", enc(id)),
                Value::Null,
            )
            .map_err(|e| {
                if e.0 == "NOT_FOUND" {
                    Error("NOT_FOUND", format!("Filter not found: {id}"))
                } else {
                    failed(e)
                }
            })?;
        validate_filter(&filter).map_err(failed)?;
        return Ok(filter);
    }
    let data = fetch(client, "/settings/filters", None)?;
    response::rows(
        &data,
        "filter",
        r#"(await this.gmail.users.settings.filters.list({ userId: "me" })).data.filter"#,
        "(f) => this.mapFilter(f)",
    )
    .and_then(|rows| rows.iter().try_for_each(validate_filter))
    .map_err(failed)?;
    Ok(data)
}

pub(super) fn run(client: &Client, a: &Args, op: &str) -> Result<()> {
    let (filter, all) = match op {
        "archive" | "label" => return batch::run(Some(client), a, op),
        "filters delete" | "draft delete" => return delete_many(client, a, op == "draft delete"),
        "labels create" => {
            let l=client.request("POST","/labels",json!({"name":a.arg(0)?,"messageListVisibility":"show","labelListVisibility":"labelShow"}))
                .map_err(|e|mail_error(e,None,"Failed to create label"))?;
            validate_label(&l).map_err(|e| mail_error(e, None, "Failed to create label"))?;
            println!(
                "Created label: {}\nID: {}",
                js_field(&l, "name"),
                js_field(&l, "id")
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
            validate_filter(&created)
                .map_err(|e| mail_error(e, None, "Failed to create filter"))?;
            (created, all_labels(client)?)
        }
        "filters list" | "filters get" => {
            let id = if op == "filters get" {
                Some(a.arg(0)?.to_owned())
            } else {
                None
            };
            paired_reads(client, move |c| read_filters(c, id.as_deref()), all_labels)?
        }
        _ => (Value::Null, all_labels(client)?),
    };
    match op {
        "labels list" => {
            if all.is_empty() {
                println!("No labels found");
                return Ok(());
            }
            let w = column_width(&all, "name", 4);
            println!("{:w$}  {:6}  ID", "NAME", "TYPE");
            for l in &all {
                let name = l["name"]
                    .as_str()
                    .ok_or_else(|| method_error("label.name.padEnd", "nameWidth"))?;
                println!(
                    "{}  {:6}  {}",
                    padded(name, w),
                    if l["type"] == "system" {
                        "system"
                    } else {
                        "user"
                    },
                    js_field(l, "id")
                );
            }
            println!("\n{} label(s)", all.len());
        }
        "labels delete" | "labels rename" => {
            let old = label(&all, a.arg(0)?)?;
            let id = js_field(old, "id");
            let name = js_field(old, "name");
            if old["type"] == "system" {
                let verb = if op == "labels delete" {
                    "delete"
                } else {
                    "rename"
                };
                return Err(invalid(format!("Cannot {verb} system label: {name}")));
            }
            let path = format!("/labels/{}", enc(&id));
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
                    js_field(&l, "name"),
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
            let w = column_width(filters, "id", 2);
            let names = directory(&all);
            for f in filters {
                let c = filter_criteria(f, false);
                let act = filter_action(f, &names, false)?;
                let id = f["id"]
                    .as_str()
                    .ok_or_else(|| method_error("filter.id.padEnd", "idWidth"))?;
                println!("{}  {c}  ->  {act}", padded(id, w));
            }
            println!("\n{} filter(s)", filters.len());
        }
        "filters get" => {
            let f = filter;
            let c = filter_criteria(&f, true);
            println!("ID:       {}", js_field(&f, "id"));
            if !c.is_empty() {
                println!("Criteria:\n{c}");
            }
            let act = filter_action(&f, &directory(&all), true)?;
            if !act.is_empty() {
                println!("Action:\n{act}");
            }
        }
        "filters create" => {
            let f = filter;
            println!("Created filter: {}", js_field(&f, "id"));
            let c = filter_criteria(&f, false);
            let act = filter_action(&f, &directory(&all), false)?;
            println!("  {c}  ->  {act}");
        }
        _ => return Err(invalid("Unknown Gmail command")),
    }
    Ok(())
}
