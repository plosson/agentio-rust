use super::*;
type Lines = Vec<String>;
fn n(v: &Value, key: &str) -> i64 {
    v[key].as_i64().unwrap_or_default()
}
fn plural(num: i64, word: &str) -> String {
    format!("{num} {word}{}", if num == 1 { "" } else { "s" })
}
fn views(v: &Value) -> String {
    let count = n(v, "views");
    if count == 0 {
        return "0 views".into();
    }
    format!(
        "{} ({} yours, {} others)",
        plural(count, "view"),
        n(v, "ownerViews"),
        n(v, "otherViews")
    )
}
fn title(d: &Value) -> String {
    format!(
        "{} ({}, version {})",
        js_field(d, "title"),
        js_field(d, "type"),
        js_field(d, "version")
    )
}
fn document(out: &mut Lines, d: &Value, old: bool) {
    if old {
        out.push(format!(
            "{} ({}, version {} of {}{})",
            js_field(d, "title"),
            js_field(d, "type"),
            js_field(d, "version"),
            js_field(d, "currentVersion"),
            if d["current"] == true {
                ", the current one"
            } else {
                ""
            }
        ));
    } else {
        out.push(title(d));
        if js_truthy(&d["description"]) {
            out.push(format!("  {}", js_label(&d["description"])))
        }
    }
    out.push(format!("  ID: {}", js_field(d, "id")));
    out.push(format!("  URL: {}", js_field(d, "url")));
    out.push(format!(
        "  {}: {}",
        if old { "Written" } else { "Updated" },
        js_field(d, "updated")
    ));
    if let Some(file) = d["file"].as_str() {
        out.push(format!("  Written to: {file}"))
    } else if let Some(content) = d.get("content") {
        out.extend(["---".into(), inspect::console(content)])
    }
}
fn workspace(out: &mut Lines, w: &Value) {
    out.push(format!(
        "{} ({} document{})",
        js_field(w, "name"),
        js_field(w, "count"),
        if w["count"].as_f64() == Some(1.) {
            ""
        } else {
            "s"
        }
    ));
    out.push(format!("  ID: {}", js_field(w, "id")));
    out.push(format!("  {}", js_field(w, "description")));
}
fn library(out: &mut Lines, v: &Value) {
    let ws = items(v, "workspaces");
    let docs = items(v, "documents");
    out.push("Workspaces\n".into());
    let mut names = std::collections::HashMap::with_capacity(ws.len());
    for w in ws {
        if let Some(id) = w["id"].as_str() {
            names.insert(id, &w["name"]);
        }
        workspace(out, w);
        out.push(String::new())
    }
    out.push(format!("Documents ({})\n", docs.len()));
    for d in docs {
        out.push(title(d));
        out.push(format!("  ID: {}", js_field(d, "id")));
        let name = d["workspace"]
            .as_str()
            .and_then(|id| names.get(id).copied())
            .filter(|value| !value.is_null())
            .unwrap_or(&d["workspace"]);
        let name = js_label(name);
        out.push(format!("  Workspace: {name}"));
        out.push(format!(
            "  Description: {}",
            d["description"].as_str().unwrap_or("(missing)")
        ));
        let version = n(d, "summaryVersion");
        let delta = n(d, "version").saturating_sub(version);
        let state = if d["summary"].is_null() || d["summaryVersion"].is_null() {
            "missing".into()
        } else if delta <= 0 {
            "current".into()
        } else {
            format!(
                "written for version {version}, {} behind",
                plural(delta, "version")
            )
        };
        out.push(format!("  Summary ({state}):"));
        for line in d["summary"].as_str().unwrap_or("(missing)").split('\n') {
            out.push(format!("    {line}"))
        }
        out.push(String::new());
    }
    out.push(text(v, "instructions").into());
}
fn sharing(out: &mut Lines, v: &Value) {
    out.push(format!("Sharing for {}", text(v, "id")));
    out.push(format!(
        "  Public: {}",
        if v["isPublic"] == true {
            "yes, anyone with the link"
        } else {
            "no"
        }
    ));
    out.push(format!(
        "  Expires: {}",
        v["expiresAt"].as_str().unwrap_or("never")
    ));
    let people = items(v, "people")
        .iter()
        .map(|p| {
            format!(
                "{}{}",
                text(p, "email"),
                if p["pending"] == true {
                    " (no Kite account yet)"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let domains = items(v, "domains")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    for (field, s) in [("People", people), ("Domains", domains)] {
        out.push(format!(
            "  {field}: {}",
            if s.is_empty() { "none" } else { &s }
        ))
    }
    if v["notified"] == true {
        out.push("  They were emailed a link.".into())
    }
}
fn thread(out: &mut Lines, v: &Value) {
    let anchor = &v["anchor"];
    let mut location = if let Some(snippet) = anchor["snippet"].as_str() {
        let mut units = snippet.encode_utf16().take(61).collect::<Vec<_>>();
        if units.len() > 60 {
            units.truncate(57);
            units.extend("...".encode_utf16())
        }
        let mut s = String::new();
        for ch in String::from_utf16_lossy(&units).chars() {
            if js_space(ch) {
                if !s.ends_with(' ') {
                    s.push(' ')
                }
            } else {
                s.push(ch)
            }
        }
        format!("on \"{s}\"")
    } else if let Some(id) = anchor["elementId"].as_str() {
        format!("on element #{id}")
    } else {
        "on the whole document".into()
    };
    if v["anchorLost"] == true {
        location.push_str(" (passage no longer found)")
    } else if v["anchorDrifted"] == true {
        location.push_str(" (passage moved)")
    }
    out.push(format!(
        "[{}] {} {location}",
        text(v, "id"),
        text(v, "status")
    ));
    for c in items(v, "comments") {
        out.push(format!(
            "  {} at {}:",
            c["author"].as_str().unwrap_or("(deleted user)"),
            text(c, "createdAt")
        ));
        for line in text(c, "body").split('\n') {
            out.push(format!("    {line}"))
        }
    }
}
fn versions(out: &mut Lines, v: &Value) {
    let id = text(v, "id");
    let rows = items(v, "versions");
    out.push(format!(
        "Versions of {id} ({}, current is version {})",
        rows.len(),
        v["currentVersion"]
    ));
    out.push(format!("  URL: {}\n", text(v, "url")));
    for row in rows {
        out.push(format!(
            "v{}{}  {} ({}, {})",
            row["version"],
            if row["current"] == true {
                " (current)"
            } else {
                ""
            },
            text(row, "title"),
            text(row, "type"),
            plural(n(row, "bytes"), "byte")
        ));
        out.push(format!(
            "  {}: {}",
            if row["kind"] == "published" {
                "Published"
            } else {
                "Edited"
            },
            text(row, "created")
        ));
        out.push(format!("  Views: {}", views(row)));
    }
    out.push(format!(
        "\nView counts cover the last {} days. Read one with: agentio kite versions get {id} <n>",
        v["retentionDays"]
    ));
}
fn readership(out: &mut Lines, v: &Value) {
    if let Some(docs) = v["documents"].as_array() {
        let t = &v["totals"];
        out.push(format!(
            "Views of your documents (last {} days)",
            v["retentionDays"]
        ));
        out.push(format!(
            "  {}, {} opened, {} never opened, {} with an unread current version",
            plural(n(t, "documents"), "document"),
            t["opened"],
            t["neverOpened"],
            t["notOpenedSinceLatestVersion"]
        ));
        out.push(format!("  {} in all\n", plural(n(t, "views"), "view")));
        for d in docs {
            out.push(format!(
                "{} (version {}){}",
                text(d, "title"),
                d["version"],
                if d["openedSinceLatestVersion"] == true {
                    ""
                } else {
                    "  [current version unread]"
                }
            ));
            out.push(format!("  ID: {}", text(d, "id")));
            out.push(format!(
                "  Views: {}, {} {}, {} agent reads",
                views(d),
                d["uniqueViewers"],
                if d["uniqueViewers"] == 1 {
                    "person"
                } else {
                    "people"
                },
                d["agentReads"]
            ));
            out.push(format!(
                "  Last opened: {}",
                d["lastViewedAt"].as_str().unwrap_or("never")
            ));
        }
        return;
    }
    out.push(format!(
        "Views of {} (version {}, last {} days)",
        text(v, "id"),
        v["version"],
        v["retentionDays"]
    ));
    out.push(format!("  Views: {}", views(v)));
    out.push(format!(
        "  People: {} ({} besides you)",
        v["uniqueViewers"], v["otherViewers"]
    ));
    out.push(format!(
        "  Agent reads: {} (not counted as views)",
        v["agentReads"]
    ));
    let last = v["lastViewedAt"]
        .as_str()
        .map(|date| format!("{date}, version {}", v["lastViewedVersion"]))
        .unwrap_or_else(|| "never".into());
    out.push(format!("  Last opened: {last}"));
    out.push(format!(
        "  Current version opened: {}",
        if v["openedSinceLatestVersion"] == true {
            "yes"
        } else {
            "not yet"
        }
    ));
    let readers = items(v, "viewers");
    if !readers.is_empty() {
        out.push("\nReaders".into())
    }
    for r in readers {
        let who = text(r, "who");
        let label = if r["you"] == true {
            format!("you ({who})")
        } else {
            who.into()
        };
        out.push(format!(
            "  {label}: {}, last {} (version {}), via {}",
            plural(n(r, "views"), "view"),
            text(r, "lastViewedAt"),
            r["lastVersion"],
            text(r, "access")
        ));
    }
}
fn outline(out: &mut Lines, nodes: &[Value], level: usize) {
    for node in nodes {
        let rounded = |k: &str| (node[k].as_f64().unwrap_or_default() + 0.5).floor() as i64;
        out.push(format!(
            "{}- {} [{}] {}  ({}×{} at {},{})",
            "  ".repeat(level),
            text(node, "id"),
            text(node, "type"),
            text(node, "summary"),
            rounded("width"),
            rounded("height"),
            rounded("x"),
            rounded("y")
        ));
        outline(out, items(node, "children"), level + 1);
    }
}
pub(super) fn render(op: &str, v: &Value) -> Lines {
    let mut out = vec![];
    let id = text(v, "id");
    let version = js_field(v, "version");
    match op {
        "list" => {
            let docs = items(v, "documents");
            if docs.is_empty() {
                out.push("No documents".into())
            } else {
                out.push(format!("Documents ({})\n", docs.len()));
                for d in docs {
                    document(&mut out, d, false);
                    out.push(String::new())
                }
            }
        }
        "organize" => library(&mut out, v),
        "workspaces list" => {
            for w in items(v, "workspaces") {
                workspace(&mut out, w);
                out.push(String::new())
            }
        }
        "workspaces create" => workspace(&mut out, v),
        "move" => out.push(format!("Moved {id} to {}", js_field(v, "workspace"))),
        "delete" => out.push(format!("Deleted {id}")),
        "views" => readership(&mut out, v),
        "versions" | "versions list" | "canvas versions" | "canvas versions list" => {
            versions(&mut out, v)
        }
        "comments list" => {
            let threads = items(v, "threads");
            if threads.is_empty() {
                out.push("No comments".into())
            }
            for t in threads {
                thread(&mut out, t);
                out.push(String::new())
            }
        }
        "comments reply" => out.push(format!("Replied ({id}) at {}", text(v, "createdAt"))),
        op if op.starts_with("comments ") => thread(&mut out, v),
        op if op.starts_with("share ") => sharing(&mut out, v),
        "canvas image" => out.push(text(v, "file").into()),
        "canvas get" | "canvas versions get" => {
            if let Some(file) = v["file"].as_str().filter(|_| v.get("nodes").is_none()) {
                let suffix = if op == "canvas get" {
                    String::new()
                } else {
                    format!(" of {}", v["currentVersion"])
                };
                out.push(format!(
                    "{id}, version {version}{suffix}, written to {file}"
                ));
            } else {
                out.push(js_json(v, true))
            }
        }
        "canvas outline" => {
            let counts = &v["counts"];
            out.push(format!(
                "{id}, version {version}: {} nodes ({} groups), {} edges",
                counts["nodes"], counts["groups"], counts["edges"]
            ));
            outline(&mut out, items(v, "tree"), 0);
            out.push(format!(
                "Free spot for a new node: {},{}",
                v["freeSlot"]["x"], v["freeSlot"]["y"]
            ));
        }
        "canvas restore" => out.push(format!(
            "{id} is at version {version} now, the same as version {}.",
            v["restoredFrom"]
        )),
        _ if v["dryRun"].is_boolean() => {
            if v["dryRun"] == true {
                let count = n(v, "operationCount");
                let action = if count == 1 {
                    "operation applies".into()
                } else {
                    format!("{count} operations apply")
                };
                out.push(format!(
                    "Dry run: the {action} to {id} at version {version}. Nothing was changed."
                ));
            } else {
                out.push(format!("{id} is at version {version} now."))
            }
            if let Some(ids) = v["ids"].as_object() {
                for (name, value) in ids {
                    out.push(format!("  {name} → {}", value.as_str().unwrap_or_default()))
                }
            }
            let touched = items(v, "touched")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if !touched.is_empty() {
                out.push(format!("  Touched: {touched}"))
            }
        }
        _ => document(&mut out, v, op == "versions get"),
    }
    out
}

#[test]
#[ignore = "runs in Docker dev with the reference source and Bun"]
fn compare_bun() {
    let output = std::process::Command::new("bun")
        .arg("tests/kite.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cases.len(), 17);
    for case in cases {
        let op = text(&case, "op");
        assert_eq!(json!(render(op, &case["value"])), case["lines"], "{op}");
    }
}

#[test]
fn canvas_summary() {
    let board = json!({"id":"art_A","version":4,"counts":{"groups":1,"nodes":2,"edges":0},"freeSlot":{"x":10,"y":0},"tree":[{"id":"g","type":"group","summary":"Team","width":120,"height":120,"x":-1.5,"y":0,"children":[{"id":"n","type":"text","summary":"Hi","width":10.6,"height":10,"x":0,"y":0}]}]});
    assert_eq!(
        render("canvas outline", &board),
        [
            "art_A, version 4: 2 nodes (1 groups), 0 edges",
            "- g [group] Team  (120×120 at -1,0)",
            "  - n [text] Hi  (11×10 at 0,0)",
            "Free spot for a new node: 10,0"
        ]
    );
    let dry = json!({"id":"art_A","version":4,"ids":{"new":"n"},"touched":["g","n"],"dryRun":true,"operationCount":1});
    assert_eq!(
        render("canvas add", &dry),
        [
            "Dry run: the operation applies to art_A at version 4. Nothing was changed.",
            "  new → n",
            "  Touched: g, n"
        ]
    );
}
