use super::*;
use crate::services::fields::Shape::{Display, Rows};

// Tasks prints these values as text. Decode isolated UTF-16 units for
// display and leave links and unrelated metadata out of the result.
fn response_fields(op: &str) -> SdkFields<'static> {
    match op {
        "lists list" => SdkFields::Tasks(&[
            (
                "items",
                Rows(&[("id", Display), ("title", Display), ("updated", Display)]),
            ),
            ("nextPageToken", Display),
        ]),
        "list" => SdkFields::Tasks(&[
            (
                "items",
                Rows(&[
                    ("id", Display),
                    ("title", Display),
                    ("status", Display),
                    ("due", Display),
                    ("notes", Display),
                ]),
            ),
            ("nextPageToken", Display),
        ]),
        "lists create" => SdkFields::Tasks(&[("id", Display), ("title", Display)]),
        "move" => SdkFields::Tasks(&[("id", Display), ("title", Display), ("parent", Display)]),
        "done" | "undo" => {
            SdkFields::Tasks(&[("id", Display), ("title", Display), ("status", Display)])
        }
        "add" => SdkFields::Tasks(&[
            ("id", Display),
            ("title", Display),
            ("status", Display),
            ("due", Display),
            ("webViewLink", Display),
        ]),
        "get" | "update" => SdkFields::Tasks(&[
            ("id", Display),
            ("title", Display),
            ("status", Display),
            ("due", Display),
            ("completed", Display),
            ("updated", Display),
            ("parent", Display),
            ("webViewLink", Display),
            ("notes", Display),
        ]),
        _ => SdkFields::All,
    }
}

pub fn prepare(a: &mut Args) -> Result<()> {
    if matches!(a.path.get(1).map(String::as_str), Some("add" | "update")) {
        prepare_description(a, "notes", a.path[1] == "add")?;
    }
    match a.path.get(1).map(String::as_str) {
        Some("move")
            if ["parent", "previous"]
                .iter()
                .all(|k| a.get(k).is_none_or(str::is_empty)) =>
        {
            Err(invalid(
                "At least one of --parent or --previous is required",
            ))
        }
        Some("update")
            if let Some(status) = a.get("status")
                && !matches!(status, "" | "completed" | "needsAction") =>
        {
            Err(invalid(format!(
                "Invalid status: {status}\nSuggestion: Use: needsAction or completed"
            )))
        }
        _ => Ok(()),
    }
}

fn api_error(op: &str, a: &Args, Error(code, message): Error) -> Error {
    if code == "NOT_FOUND" {
        match op {
            "lists delete" | "add" | "list" | "clear" => {
                return Error("NOT_FOUND", format!("Task list not found: {}", a.pos[0]));
            }
            "get" | "update" | "done" | "undo" | "move" | "delete" => {
                return Error("NOT_FOUND", format!("Task not found: {}", a.pos[1]));
            }
            _ => (),
        }
    }
    let prefix = match op {
        "add" => "Failed to create task",
        "update" | "done" | "undo" => "Failed to update task",
        "delete" => "Failed to delete task",
        "move" => "Failed to move task",
        "clear" => "Failed to clear completed tasks",
        "lists create" => "Failed to create task list",
        "lists delete" => "Failed to delete task list",
        _ => "Tasks API error",
    };
    Error("API_ERROR", format!("{prefix}: {message}"))
}
// The SDK maps every row before rendering anything. A missing items field
// means an empty page, while a non-array truthy value fails the whole request.
fn validate_response(op: &str, data: &Value) -> Result<()> {
    let check = |row: &Value, expression: &str| {
        response::present(row, expression)?;
        require_id(row)
    };
    match op {
        "lists delete" | "delete" | "clear" => Ok(()),
        "lists create" => check(data, "response.data.id"),
        "lists list" | "list" => {
            let lists = op == "lists list";
            let callback = if lists {
                r#"(tl) => ({
          id: required(tl.id, "ID in Google response"),
          title: tl.title || "",
          updated: tl.updated || void 0,
          selfLink: tl.selfLink || void 0
        })"#
            } else {
                "(t) => this.parseTask(t)"
            };
            let expression = if lists { "tl.id" } else { "task.id" };
            response::rows(data, "items", "response.data.items", callback)?
                .iter()
                .try_for_each(|row| check(row, expression))
        }
        _ => check(data, "task.id"),
    }
}

pub fn run(ctx: &Context) -> Result<()> {
    let client = Client::new(ctx, "https://tasks.googleapis.com/tasks/v1");
    execute(ctx, &client)
}
pub(super) fn execute(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let operation = ctx.op();
    let op = operation.as_str();
    match op {
        "lists list" | "list" | "get" => (),
        "lists create" => ctx.writable("create task list")?,
        "lists delete" => ctx.writable("delete task list")?,
        "add" => ctx.writable("create task")?,
        "update" => ctx.writable("update task")?,
        "done" => ctx.writable("complete task")?,
        "undo" => ctx.writable("uncomplete task")?,
        "delete" => ctx.writable("delete task")?,
        "clear" => ctx.writable("clear tasks")?,
        "move" => ctx.writable("move task")?,
        _ => return Err(invalid("Unknown Google Tasks command")),
    }
    let lists = op.starts_with("lists ");
    let mut path = if lists {
        "/users/@me/lists".to_owned()
    } else if op == "clear" {
        format!("/lists/{}/clear", enc(a.arg(0)?))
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
            params.push(("maxResults", limit(a, if lists { 100 } else { 20 }, 100)));
            if !lists {
                params.extend([
                    ("showCompleted", (!a.has("no-show-completed")).to_string()),
                    ("showHidden", a.has("show-hidden").to_string()),
                    ("showDeleted", "false".into()),
                ]);
                for (key, f) in [("due-min", "dueMin"), ("due-max", "dueMax")] {
                    if let Some(v) = a.get(key).filter(|v| !v.is_empty()) {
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
            for field in ["title", "notes"] {
                if let Some(v) = a.get(field) {
                    body[field] = v.into();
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
            if let Some(status) = a.get("status") {
                body["status"] = status.into();
            }
            if op == "add" { "POST" } else { "PATCH" }
        }
        _ => return Err(invalid("Unknown Google Tasks command")),
    };
    for key in ["parent", "previous"] {
        if let Some(v) = a.get(key).filter(|v| !v.is_empty()) {
            params.push((key, v.to_string()));
        }
    }
    let data = client
        .request_decoded(method, &query(&path, &params), body, response_fields(op))
        .map_err(|(_, _, e)| api_error(op, a, e))?;
    validate_response(op, &data).map_err(|e| api_error(op, a, e))?;
    let id = js_field(&data, "id");
    let title = field_or(&data, "title", "");
    let status = field_or(&data, "status", "needsAction");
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
                        field_or(t, "title", ""),
                        js_field(t, "id")
                    );
                    optional_field(t, "updated", "    Updated");
                } else {
                    if js_truthy(&t["due"]) && !t["due"].is_string() {
                        return Err(Error("UNKNOWN_ERROR",r#"task.due.split is not a function. (In 'task.due.split("T")', 'task.due.split' is undefined)"#.into()));
                    }
                    let due = t["due"]
                        .as_str()
                        .filter(|s| !s.is_empty())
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
                        field_or(t, "title", ""),
                        js_field(t, "id"),
                        field_or(t, "status", "needsAction")
                    );
                    if js_truthy(&t["notes"]) {
                        println!(
                            "    > {}",
                            response::preview(&t["notes"], 60, "task.notes")?
                        );
                    }
                }
                println!();
            }
            if js_truthy(&data["nextPageToken"]) {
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
            optional_field(&data, "parent", "Parent");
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
            optional_field(&data, "due", "Due");
            if op != "add" {
                for (k, label) in [
                    ("completed", "Completed"),
                    ("updated", "Updated"),
                    ("parent", "Parent"),
                ] {
                    optional_field(&data, k, label);
                }
            }
            optional_field(&data, "webViewLink", "Link");
            if op != "add" && js_truthy(&data["notes"]) {
                println!("---\n{}", response::console(&data["notes"]));
            }
        }
    }
    Ok(())
}
