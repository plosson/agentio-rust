use super::*;

fn optional(v: &Value, key: &str, label: &str) -> Result<()> {
    if js_truthy(&v[key]) {
        println!("{label}: {}", interpolate_field(v, key)?);
    }
    Ok(())
}

fn who(v: &Value) -> Result<String> {
    if v.is_null() {
        return Ok("unknown".into());
    }
    let name = if js_truthy(&v["displayName"]) {
        interpolate_field(v, "displayName")?
    } else {
        "(no name)".into()
    };
    Ok(format!("{name} ({})", interpolate_field(v, "accountId")?))
}

fn show_user(v: &Value) -> Result<()> {
    if js_truthy(&v["displayName"]) {
        println!("{}", inspect::console(&v["displayName"]));
    } else {
        println!("(no name)");
    }
    println!("    Account ID: {}", interpolate_field(v, "accountId")?);
    optional(v, "emailAddress", "    Email")?;
    if let Some(active) = v.get("active") {
        println!(
            "    Active: {}",
            if js_truthy(active) { "yes" } else { "no" }
        )
    }
    optional(v, "accountType", "    Account type")?;
    println!();
    Ok(())
}

fn show(v: &Value, detail: bool) -> Result<()> {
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
            println!("{l}: {}", interpolate_field(v, k)?)
        }
        if parent.is_object() {
            let info = ["issueType", "summary"]
                .into_iter()
                .filter(|k| js_truthy(&parent[*k]))
                .map(|k| interpolate_field(parent, k))
                .collect::<Result<Vec<_>>>()?
                .join(": ");
            println!(
                "Parent: {}{}",
                interpolate_field(parent, "key")?,
                if info.is_empty() {
                    String::new()
                } else {
                    format!(" ({info})")
                }
            )
        }
        optional(v, "priority", "Priority")?;
    } else {
        println!(
            "{} [{}] {}",
            interpolate_field(v, "key")?,
            interpolate_field(v, "status")?,
            interpolate_field(v, "summary")?
        );
        println!(
            "    Type: {} | Project: {}{}",
            interpolate_field(v, "issueType")?,
            interpolate_field(v, "projectKey")?,
            if parent.is_object() {
                format!(" | Parent: {}", interpolate_field(parent, "key")?)
            } else {
                String::new()
            }
        );
    }
    for (k, l) in [("assignee", "Assignee"), ("reporter", "Reporter")] {
        if v[k].is_object() {
            println!("{indent}{l}: {}", who(&v[k])?)
        }
    }
    if detail {
        for (k, l) in [
            ("labels", "Labels"),
            ("components", "Components"),
            ("fixVersions", "Fix versions"),
        ] {
            if let Some(names) = v[k].as_array() {
                if !names.is_empty() {
                    check_interpolation(&v[k])?;
                    println!("{l}: {}", js_join(names, ", "));
                }
            } else if v[k].as_str().is_some_and(|s| !s.is_empty())
                || provider_number(&v[k]["length"]) > 0.
            {
                return Err(Error(
                    "UNKNOWN_ERROR",
                    r#"issue.labels.join is not a function. (In 'issue.labels.join(", ")', 'issue.labels.join' is undefined)"#.into(),
                ));
            }
        }
        println!("Created: {}", interpolate_field(v, "created")?);
        println!("Updated: {}", interpolate_field(v, "updated")?);
        for (k, l) in [("resolution", "Resolution"), ("resolutionDate", "Resolved")] {
            optional(v, k, l)?
        }
    } else {
        optional(v, "priority", "    Priority")?;
        println!(
            "    Created: {} | Updated: {}",
            interpolate_field(v, "created")?,
            interpolate_field(v, "updated")?
        );
        if js_truthy(&v["resolution"]) || js_truthy(&v["resolutionDate"]) {
            let date = if v["resolutionDate"].is_null() {
                "-".into()
            } else {
                interpolate_field(v, "resolutionDate")?
            };
            let suffix = if js_truthy(&v["resolution"]) {
                format!(" ({})", interpolate_field(v, "resolution")?)
            } else {
                String::new()
            };
            println!("    Resolved: {date}{suffix}");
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
        return Ok(());
    }
    if !text(v, "description").is_empty() {
        println!("---\n{}", text(v, "description"))
    }
    if let Some(rows) = v["comments"].as_array() {
        println!("---\nComments ({})", rows.len());
        for c in rows {
            println!();
            check_interpolation(&c["authorAccountId"])?;
            println!(
                "{} {}{}:\n{}",
                interpolate_field(c, "created")?,
                interpolate_field(c, "author")?,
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
            let author = who(&c["author"])?;
            for x in items(c, "items") {
                let value = |k: &str| -> Result<String> {
                    // Match Bun's text rendering for a missing (not null) toString.
                    if k == "to" && x.get("toString").is_none() {
                        return Ok("function toString() { [native code] }".to_owned());
                    }
                    let field = [&x[format!("{k}String")], &x[k]]
                        .into_iter()
                        .find(|v| !v.is_null());
                    if let Some(field) = field {
                        check_interpolation(field)?;
                        Ok(js_label(field))
                    } else {
                        Ok("(none)".into())
                    }
                };
                println!(
                    "{} {}: {}: {} → {}",
                    interpolate_field(c, "created")?,
                    author,
                    interpolate_field(x, "field")?,
                    value("from")?,
                    value("to")?
                )
            }
        }
    }
    Ok(())
}
pub(super) fn print(op: &str, v: &Value) -> Result<()> {
    match op {
        "users get" => show_user(v)?,
        "users search" => {
            let rows = items(v, "users");
            if rows.is_empty() {
                println!("No users found")
            } else {
                println!("Users ({})\n", rows.len())
            }
            for r in rows {
                show_user(r)?
            }
        }
        "get" => show(v, true)?,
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
                show(r, false)?
            }
        }
    }
    Ok(())
}
