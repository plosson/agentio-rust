use super::*;
fn name(v: &Value) -> &str {
    v["displayName"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("(no name)")
}
fn who(v: &Value) -> String {
    if v.is_null() {
        "unknown".into()
    } else {
        format!("{} ({})", name(v), text(v, "accountId"))
    }
}
fn show_user(v: &Value) {
    println!("{}\n    Account ID: {}", name(v), text(v, "accountId"));
    opt(v, "emailAddress", "    Email");
    if let Some(b) = v["active"].as_bool() {
        println!("    Active: {}", if b { "yes" } else { "no" })
    }
    opt(v, "accountType", "    Account type");
    println!()
}
fn show(v: &Value, detail: bool) {
    let indent = if detail { "" } else { "    " };
    let parent = &v["parent"];
    if detail {
        for (k, l) in [
            ("key", "Key"),
            ("summary", "Summary"),
            ("status", "Status"),
            ("issueType", "Type"),
            ("projectKey", "Project"),
        ] {
            println!("{l}: {}", js_field(v, k))
        }
        if parent.is_object() {
            let info = ["issueType", "summary"]
                .into_iter()
                .filter_map(|k| parent[k].as_str().filter(|s| !s.is_empty()))
                .collect::<Vec<_>>()
                .join(": ");
            println!(
                "Parent: {}{}",
                text(parent, "key"),
                if info.is_empty() {
                    String::new()
                } else {
                    format!(" ({info})")
                }
            )
        }
        opt(v, "priority", "Priority");
    } else {
        println!(
            "{} [{}] {}",
            js_field(v, "key"),
            js_field(v, "status"),
            js_field(v, "summary")
        );
        println!(
            "    Type: {} | Project: {}{}",
            js_field(v, "issueType"),
            js_field(v, "projectKey"),
            parent["key"]
                .as_str()
                .map(|k| format!(" | Parent: {k}"))
                .unwrap_or_default()
        );
    }
    for (k, l) in [("assignee", "Assignee"), ("reporter", "Reporter")] {
        if v[k].is_object() {
            println!("{indent}{l}: {}", who(&v[k]))
        }
    }
    if detail {
        for (k, l) in [
            ("labels", "Labels"),
            ("components", "Components"),
            ("fixVersions", "Fix versions"),
        ] {
            let names = items(v, k)
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !names.is_empty() {
                println!("{l}: {}", names.join(", "))
            }
        }
        println!(
            "Created: {}\nUpdated: {}",
            js_field(v, "created"),
            js_field(v, "updated")
        );
        for (k, l) in [("resolution", "Resolution"), ("resolutionDate", "Resolved")] {
            opt(v, k, l)
        }
    } else {
        opt(v, "priority", "    Priority");
        println!(
            "    Created: {} | Updated: {}",
            js_field(v, "created"),
            js_field(v, "updated")
        );
        if v["resolution"].is_string() || v["resolutionDate"].is_string() {
            println!(
                "    Resolved: {}{}",
                v["resolutionDate"].as_str().unwrap_or("-"),
                v["resolution"]
                    .as_str()
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default()
            )
        }
    }
    if let Some(obj) = v["extraFields"].as_object() {
        let mut fields: Vec<_> = obj.iter().collect();
        fields.sort_by_key(|(k, _)| js_index(k));
        for (k, val) in fields {
            println!(
                "{indent}{k}: {}",
                val.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| js_json(val, false))
            )
        }
    }
    if !detail {
        println!();
        return;
    }
    if !text(v, "description").is_empty() {
        println!("---\n{}", text(v, "description"))
    }
    if let Some(rows) = v["comments"].as_array() {
        println!("---\nComments ({})", rows.len());
        for c in rows {
            println!(
                "\n{} {}{}:\n{}",
                js_field(c, "created"),
                js_field(c, "author"),
                c.get("authorAccountId")
                    .map(|s| format!(" ({})", js_label(s)))
                    .unwrap_or_default(),
                text(c, "body")
            )
        }
    }
    if let Some(rows) = v["changelog"].as_array() {
        println!("---\nChangelog ({})", rows.len());
        for c in rows {
            for x in items(c, "items") {
                let value = |k: &str| {
                    // Match Bun's text rendering for a missing (not null) toString.
                    if k == "to" && x.get("toString").is_none() {
                        return "function toString() { [native code] }".to_owned();
                    }
                    [&x[format!("{k}String")], &x[k]]
                        .into_iter()
                        .find(|v| !v.is_null())
                        .map(js_label)
                        .unwrap_or_else(|| "(none)".into())
                };
                println!(
                    "{} {}: {}: {} → {}",
                    js_field(c, "created"),
                    who(&c["author"]),
                    js_field(x, "field"),
                    value("from"),
                    value("to")
                )
            }
        }
    }
}
pub(super) fn print(op: &str, v: &Value) {
    match op {
        "users get" => show_user(v),
        "users search" => {
            let rows = items(v, "users");
            if rows.is_empty() {
                println!("No users found")
            } else {
                println!("Users ({})\n", rows.len())
            }
            for r in rows {
                show_user(r)
            }
        }
        "get" => show(v, true),
        _ => {
            let rows = items(v, "issues");
            if rows.is_empty() {
                println!("No issues found")
            } else {
                println!(
                    "Issues ({}{})\n",
                    rows.len(),
                    if v["truncated"] == true {
                        ", more match"
                    } else {
                        ""
                    }
                )
            }
            for r in rows {
                show(r, false)
            }
        }
    }
}
