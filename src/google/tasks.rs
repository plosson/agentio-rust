use super::*;
use std::io::IsTerminal;

pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(ctx, "https://tasks.googleapis.com/tasks/v1")?;
    execute(ctx, &client)
}
pub(super) fn execute(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    if !matches!(op, "lists list" | "list" | "get") {
        ctx.writable(op)?;
    }
    let lists = op.starts_with("lists ");
    let mut path = if lists {
        "/users/@me/lists".to_owned()
    } else {
        format!("/lists/{}/tasks", enc(a.arg(0)?))
    };
    if matches!(op, "get" | "update" | "done" | "undo" | "move" | "delete") {
        path.push_str(&format!("/{}", enc(a.arg(1)?)));
    }
    let mut params = vec![];
    let mut body = json!({});
    let method = match op {
        "list" | "lists list" => {
            let limit = a
                .get("limit")
                .unwrap_or(if lists { "100" } else { "20" })
                .parse::<usize>()
                .map_err(|_| invalid("Invalid limit"))?
                .min(100);
            params.push(("maxResults", limit.to_string()));
            if !lists {
                params.extend([
                    ("showCompleted", (!a.has("no-show-completed")).to_string()),
                    ("showHidden", a.has("show-hidden").to_string()),
                    ("showDeleted", "false".into()),
                ]);
                for (key, f) in [("due-min", "dueMin"), ("due-max", "dueMax")] {
                    if let Some(v) = a.get(key) {
                        params.push((f, v.into()));
                    }
                }
            }
            "GET"
        }
        "lists create" => {
            body["title"] = a.arg(0)?.into();
            "POST"
        }
        "lists delete" => {
            path.push_str(&format!("/{}", enc(a.arg(0)?)));
            "DELETE"
        }
        "get" => "GET",
        "delete" => "DELETE",
        "clear" => {
            path.push_str("/clear");
            body = Value::Null;
            "POST"
        }
        "move" => {
            path.push_str("/move");
            body = Value::Null;
            "POST"
        }
        "done" | "undo" => {
            body["status"] = if op == "done" {
                "completed"
            } else {
                "needsAction"
            }
            .into();
            "PATCH"
        }
        "add" | "update" => {
            for field in ["title", "notes", "status"] {
                if let Some(v) = a.get(field) {
                    body[field] = v.into();
                }
            }
            if let Some(s) = a.get("status")
                && !matches!(s, "completed" | "needsAction")
            {
                return Err(invalid("Invalid status"));
            }
            if !a.has("notes") && !std::io::stdin().is_terminal() {
                let notes = std::io::read_to_string(std::io::stdin())?;
                if !notes.trim().is_empty() {
                    body["notes"] = notes.trim().into();
                }
            }
            if let Some(date) = a.get("due") {
                if date.is_empty() {
                    if op == "update" {
                        body["due"] = Value::Null;
                    }
                } else {
                    body["due"] = if date.contains('T') {
                        date.into()
                    } else {
                        format!("{date}T00:00:00.000Z").into()
                    };
                }
            }
            if op == "add" { "POST" } else { "PATCH" }
        }
        _ => return Err(invalid("Unknown Google Tasks command")),
    };
    for key in ["parent", "previous"] {
        if let Some(v) = a.get(key) {
            params.push((key, v.to_string()));
        }
    }
    let data = client.call(method, &query(&path, &params), body)?;
    let id = text(&data, "id");
    let title = text(&data, "title");
    let status = text(&data, "status");
    match op {
        "lists list" | "list" => {
            let rows = items(&data, "items");
            if rows.is_empty() {
                println!(
                    "{}",
                    if lists {
                        "No task lists found"
                    } else {
                        "No tasks found"
                    }
                );
                return Ok(());
            }
            println!(
                "{} ({})\n",
                if lists { "Task Lists" } else { "Tasks" },
                rows.len()
            );
            for (i, t) in rows.iter().enumerate() {
                if lists {
                    println!(
                        "[{}] {}\n    ID: {}",
                        i + 1,
                        text(t, "title"),
                        text(t, "id")
                    );
                    opt(t, "updated", "    Updated");
                } else {
                    let due = t["due"]
                        .as_str()
                        .map(|d| format!(" (due: {})", d.split('T').next().unwrap()))
                        .unwrap_or_default();
                    println!(
                        "[{}] {} {}{due}\n    ID: {}\n    Status: {}",
                        i + 1,
                        if t["status"] == "completed" {
                            "[x]"
                        } else {
                            "[ ]"
                        },
                        text(t, "title"),
                        text(t, "id"),
                        text(t, "status")
                    );
                    if let Some(notes) = t["notes"].as_str().filter(|s| !s.is_empty()) {
                        println!(
                            "    > {}{}",
                            notes.chars().take(60).collect::<String>(),
                            if notes.chars().count() > 60 {
                                "..."
                            } else {
                                ""
                            }
                        );
                    }
                }
                println!();
            }
            if data["nextPageToken"].is_string() {
                println!("(more results available)");
            }
        }
        "lists create" => println!("Task list created\nID: {id}\nTitle: {title}"),
        "lists delete" => println!("Task list deleted\nID: {}", a.arg(0)?),
        "delete" => println!(
            "Task deleted\nTask List: {}\nTask ID: {}",
            a.arg(0)?,
            a.arg(1)?
        ),
        "clear" => println!("Completed tasks cleared\nTask List: {}", a.arg(0)?),
        "move" => {
            println!("Task moved: {title}\nID: {id}");
            opt(&data, "parent", "Parent");
        }
        "done" | "undo" => println!(
            "Task {}completed: {title}\nID: {id}\nStatus: {status}",
            if op == "done" { "" } else { "un" }
        ),
        _ => {
            if op == "add" {
                println!("Task created");
            }
            println!("ID: {id}\nTitle: {title}\nStatus: {status}");
            opt(&data, "due", "Due");
            if op != "add" {
                for (k, label) in [
                    ("completed", "Completed"),
                    ("updated", "Updated"),
                    ("parent", "Parent"),
                ] {
                    opt(&data, k, label);
                }
            }
            opt(&data, "webViewLink", "Link");
            if op != "add"
                && let Some(n) = data["notes"].as_str().filter(|s| !s.is_empty())
            {
                println!("---\n{n}");
            }
        }
    }
    Ok(())
}
