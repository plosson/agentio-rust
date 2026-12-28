use super::*;
mod output;

const FIELDS: &str = "summary,status,priority,assignee,reporter,created,updated,resolution,resolutiondate,project,issuetype,parent,labels,components,fixVersions,description";
fn iterable(v: &Value) -> Result<&[Value]> {
    if v.is_null() {
        return Ok(&[]);
    }
    v.as_array().map(Vec::as_slice).ok_or_else(|| {
        let kind = match v {
            Value::Object(_) => "{}",
            Value::Number(_) => "number",
            Value::Bool(true) => "true",
            Value::Bool(false) => "false",
            _ => "string",
        };
        Error("UNKNOWN_ERROR", format!("{kind} is not iterable"))
    })
}
fn map_error(source: &str, callback: &str) -> Error {
    Error(
        "UNKNOWN_ERROR",
        format!(
            "{source}.map is not a function. (In '{source}.map({callback})', '{source}.map' is undefined)"
        ),
    )
}
fn document(value: &Value) -> Result<String> {
    let content = &value["content"];
    if js_truthy(content) && !content.is_array() {
        return Err(map_error("doc.content", "(block) => extractText(block)"));
    }
    adf::render(value)
}
// JSON.stringify omits undefined properties and retains explicit nulls.
// Keep insertion order so issue details and search rows serialize identically.
fn properties<const N: usize>(fields: [(&str, Option<Value>); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_owned(), value?)))
            .collect(),
    )
}
fn user(v: &Value) -> Option<Value> {
    let present = |key| v.get(key).filter(|value| js_truthy(value)).cloned();
    let account = present("accountId")?;
    let name = v
        .get("displayName")
        .filter(|name| !name.is_null())
        .cloned()
        .unwrap_or(json!(""));
    Some(properties([
        ("accountId", Some(account)),
        ("displayName", Some(name)),
        ("emailAddress", present("emailAddress")),
        ("active", v.get("active").cloned()),
        ("accountType", present("accountType")),
    ]))
}
fn issue(v: &Value, extras: &[&str]) -> Result<Value> {
    required(Some(v), "issue.fields")?;
    let f = required(v.get("fields"), "f.summary")?;
    let status = required(f.get("status"), "f.status.name")?;
    required(status.get("statusCategory"), "f.status.statusCategory.key")?;
    required(f.get("project"), "f.project.key")?;
    required(f.get("issuetype"), "f.issuetype.name")?;
    let names = |key: &str, var: &str| -> Result<Vec<&Value>> {
        let Some(list) = f.get(key).filter(|v| !v.is_null()) else {
            return Ok(vec![]);
        };
        let list = list.as_array().ok_or_else(|| {
            map_error(
                &format!("(f.{key} ?? [])"),
                &format!("({var}) => {var}.name"),
            )
        })?;
        list.iter()
            .map(|item| {
                required(Some(item), &format!("{var}.name"))?;
                Ok(&item["name"])
            })
            .collect()
    };
    let components = names("components", "c")?;
    let versions = names("fixVersions", "v")?;
    let p = &f["parent"];
    let parent = js_truthy(p).then(|| {
        properties([
            ("id", p.get("id").cloned()),
            ("key", p.get("key").cloned()),
            ("summary", p["fields"].get("summary").cloned()),
            ("issueType", p["fields"]["issuetype"].get("name").cloned()),
        ])
    });
    let labels = f
        .get("labels")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(json!([]));
    let mut out = properties([
        ("id", v.get("id").cloned()),
        ("key", v.get("key").cloned()),
        ("summary", f.get("summary").cloned()),
        ("status", status.get("name").cloned()),
        (
            "statusCategoryKey",
            status["statusCategory"].get("key").cloned(),
        ),
        ("priority", f["priority"].get("name").cloned()),
        ("assignee", user(&f["assignee"])),
        ("reporter", user(&f["reporter"])),
        ("created", f.get("created").cloned()),
        ("updated", f.get("updated").cloned()),
        ("resolution", f["resolution"].get("name").cloned()),
        (
            "resolutionDate",
            f.get("resolutiondate")
                .filter(|date| !date.is_null())
                .cloned(),
        ),
        ("projectKey", f["project"].get("key").cloned()),
        ("issueType", f["issuetype"].get("name").cloned()),
        ("parent", parent),
        ("labels", Some(labels)),
        ("components", Some(json!(components))),
        ("fixVersions", Some(json!(versions))),
        ("description", Some(document(&f["description"])?.into())),
    ]);
    for &k in extras {
        out["extraFields"][k] = f[k].clone()
    }
    Ok(out)
}
fn history(api: &Client, path: &str, comments: bool) -> Result<Value> {
    let (suffix, key) = if comments {
        ("comment", "comments")
    } else {
        ("changelog", "values")
    };
    let mut rows = Vec::new();
    loop {
        let v = api.get(&format!(
            "{path}/{suffix}?startAt={}&maxResults=100",
            rows.len()
        ))?;
        required(
            Some(&v),
            if comments {
                "response.comments"
            } else {
                "response.values"
            },
        )?;
        let page = iterable(&v[key])?;
        for r in page {
            required(Some(r), if comments { "c.id" } else { "entry.id" })?;
            let who = &r["author"];
            // JSON.stringify omits absent IDs and timestamps, but retains
            // explicit nulls. Keep each field in the mapper's output order.
            let mut row = json!({});
            if let Some(id) = r.get("id") {
                row["id"] = id.clone();
            }
            if comments {
                row["author"] = if who["displayName"].is_null() {
                    json!("")
                } else {
                    who["displayName"].clone()
                };
                if js_truthy(&who["accountId"]) {
                    row["authorAccountId"] = who["accountId"].clone();
                }
                row["body"] = document(&r["body"])?.into();
            }
            if let Some(created) = r.get("created") {
                row["created"] = created.clone();
            }
            if comments {
                if let Some(updated) = r.get("updated") {
                    row["updated"] = updated.clone();
                }
            } else {
                if let Some(author) = user(who) {
                    row["author"] = author;
                }
                let changes = iterable(&r["items"])?
                    .iter()
                    .map(|x| {
                        required(Some(x), "item.field")?;
                        let mut item = json!({});
                        if let Some(field) = x.get("field") {
                            item["field"] = field.clone()
                        }
                        if js_truthy(&x["fieldId"]) {
                            item["fieldId"] = x["fieldId"].clone()
                        }
                        for k in ["from", "fromString", "to"] {
                            item[k] = x[k].clone()
                        }
                        // Bun inherits Object.prototype.toString when the field
                        // is absent. JSON.stringify omits it, but preserves null.
                        if let Some(value) = x.get("toString") {
                            item["toString"] = value.clone();
                        }
                        Ok(item)
                    })
                    .collect::<Result<Vec<_>>>()?;
                row["items"] = Value::Array(changes);
            }
            rows.push(row);
        }
        if page.is_empty()
            || (!comments && v["isLast"] == true)
            || v.get("total")
                .map_or(comments, |n| rows.len() as f64 >= provider_number(n))
        {
            break;
        }
    }
    Ok(Value::Array(rows))
}
fn comment(s: &str) -> Value {
    let blocks = s
        .split("\n\n")
        .map(|p| {
            let mut nodes = vec![];
            for line in p.split('\n') {
                if !nodes.is_empty() {
                    nodes.push(json!({"type":"hardBreak"}))
                }
                nodes.push(json!({"type":"text","text":line}))
            }
            json!({"type":"paragraph","content":nodes})
        })
        .collect::<Vec<_>>();
    json!({"version":1,"type":"doc","content":blocks})
}
fn search(api: &Client, a: &Args, limit: usize, fields: &str, extras: &[&str]) -> Result<Value> {
    let jql = filter(
        a,
        "jql",
        &[
            ("project", "project ="),
            ("status", "status ="),
            ("assignee", "assignee ="),
        ],
        "ORDER BY created DESC",
    );
    let mut token = a
        .get("page-token")
        .filter(|s| !s.is_empty())
        .map(Value::from);
    let mut rows = vec![];
    let mut pages = services::PageProgress::default();
    while rows.len() < limit {
        let size = (limit - rows.len()).min(5000);
        let mut params = vec![
            ("jql", jql.clone()),
            ("maxResults", size.to_string()),
            ("fields", fields.to_owned()),
        ];
        if let Some(t) = token.take() {
            params.push(("nextPageToken", js_label(&t)))
        }
        let v = api.get(&query("/search/jql", &params))?;
        required(Some(&v), "response.issues")?;
        let page = if v["issues"].is_null() {
            &[][..]
        } else {
            v["issues"]
                .as_array()
                .ok_or_else(|| map_error("page", "(issue) => this.mapIssue(issue, extras)"))?
        };
        for row in page {
            rows.push(issue(row, extras)?);
        }
        if v["isLast"] == true {
            break;
        }
        // Preserve the wire type in JSON and stringify only for the next URL.
        token = v.get("nextPageToken").filter(|v| js_truthy(v)).cloned();
        let Some(next) = &token else { break };
        if page.is_empty() || rows.len() >= limit {
            break;
        }
        if !pages.advances(&params, &js_label(next), &v["issues"]) {
            return Err(Error("API_ERROR", "Repeated Jira pagination token".into()));
        }
    }
    Ok(json!({"count":rows.len(),"truncated":token.is_some(),"nextPageToken":token,"issues":rows}))
}
fn limit(a: &Args) -> Result<usize> {
    let input = a.get("limit").unwrap_or("50");
    let raw = input.trim_matches(js_space);
    if raw.eq_ignore_ascii_case("all") {
        return Ok(usize::MAX);
    }
    if raw.bytes().all(|b| b.is_ascii_digit()) && raw.bytes().any(|b| b != b'0') {
        return Ok(raw.parse().unwrap_or(usize::MAX));
    }
    Err(invalid(format!(
        "--limit must be a positive whole number or \"all\", not \"{input}\""
    )))
}

// Projects uses parseInt, unlike the strict issue and user search limits.
fn project_path(input: &str) -> String {
    let n = decimal_prefix(input);
    match n.as_str() {
        "NaN" | "0" => "/project/search".into(),
        _ => query("/project/search", &[("maxResults", n)]),
    }
}
fn fields(a: &Args) -> Result<Vec<&str>> {
    let mut all = FIELDS.split(',').collect::<Vec<_>>();
    if let Some(s) = a.get("fields") {
        let mut ids = s
            .split(|c: char| c == ',' || js_space(c))
            .filter(|s| !s.is_empty())
            .peekable();
        if ids.peek().is_none() {
            return Err(invalid(
                "--fields needs at least one field id, e.g. --fields customfield_10016,duedate",
            ));
        }
        for field in ids {
            if !all.contains(&field) {
                all.push(field)
            }
        }
    }
    Ok(all)
}
pub fn prepare(a: &mut Args) -> Result<()> {
    match a.path[1..].join(" ").as_str() {
        "search" => {
            limit(a)?;
            fields(a)?;
        }
        "get" => {
            fields(a)?;
        }
        "users search" => {
            if a.arg(0)?.trim_matches(js_space).is_empty() {
                return Err(invalid("The search query cannot be empty"));
            }
            limit(a)?;
        }
        _ => (),
    }
    Ok(())
}
pub(super) fn execute(ctx: &Context, api: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let all = fields(a)?;
    let base = FIELDS.split(',').count();
    let extras = &all[base..];
    let fields = all.join(",");
    let key = a.pos.first().map_or("", String::as_str);
    let path = format!("/issue/{}", enc(key));
    let result = match op.as_str() {
        "projects" => {
            let v = api.get(&project_path(a.get("limit").unwrap_or("50")))?;
            required(Some(&v), r#"(await this.request("GET", path)).values"#)?;
            let rows = iterable(required(
                v.get("values"),
                r#"(await this.request("GET", path)).values.map"#,
            )?)?;
            for project in rows {
                required(Some(project), "p.id")?;
            }
            if rows.is_empty() {
                println!("No projects found")
            } else {
                println!("Projects ({})\n", rows.len())
            }
            for p in rows {
                println!(
                    "{} - {}{}\n    Type: {}\n",
                    js_field(p, "key"),
                    js_field(p, "name"),
                    if js_truthy(&p["isPrivate"]) {
                        " [private]"
                    } else {
                        ""
                    },
                    js_field(p, "projectTypeKey")
                )
            }
            return Ok(());
        }
        "search" => search(api, a, limit(a)?, &fields, extras)?,
        "get" => {
            let mut out = issue(&api.get(&query(&path, &[("fields", fields)]))?, extras)?;
            for k in ["comments", "changelog"] {
                if a.has(k) {
                    out[k] = history(api, &path, k == "comments")?
                }
            }
            out
        }
        "users get" => {
            let Some(u) = user(&api.get(&query("/user", &[("accountId", key.to_owned())]))?) else {
                return Err(Error(
                    "NOT_FOUND",
                    format!("No Jira user with accountId \"{key}\""),
                ));
            };
            u
        }
        "users search" => {
            if key.trim_matches(js_space).is_empty() {
                return Err(invalid("The search query cannot be empty"));
            }
            let mut rows = vec![];
            let mut start = 0;
            let cap = limit(a)?.min(1000);
            while rows.len() < cap && start < 1000 {
                let want = cap - rows.len();
                let v = api.get(&query(
                    "/user/search",
                    &[
                        ("query", key.to_owned()),
                        ("startAt", start.to_string()),
                        ("maxResults", want.to_string()),
                    ],
                ))?;
                let page = iterable(required(Some(&v), "raw of page")?)?;
                rows.extend(page.iter().filter_map(user));
                start += page.len();
                if page.len() < want {
                    break;
                }
            }
            rows.truncate(cap);
            json!({"users":rows})
        }
        "comment" => {
            ctx.writable("add comment")?;
            let body = a.arg(1)?;
            let v = api.call(
                "POST",
                &format!("{path}/comment"),
                json!({"body":comment(body)}),
            )?;
            required(
                Some(&v),
                r#"(await this.request("POST", `/issue/${issueKey}/comment`, {
        body: adfBody
      })).id"#,
            )?;
            println!(
                "Comment added\nIssue: {key}\nComment ID: {}",
                js_field(&v, "id")
            );
            return Ok(());
        }
        "transitions" | "transition" => {
            if op == "transition" {
                ctx.writable("transition issue")?
            }
            let url = format!("{path}/transitions");
            let v = api.get(&url)?;
            // The reference maps the entire list before selecting a transition.
            // A malformed later entry must also prevent the POST.
            required(
                Some(&v),
                r#"(await this.request("GET", `/issue/${issueKey}/transitions`)).transitions"#,
            )?;
            let rows = iterable(required(
                v.get("transitions"),
                r#"(await this.request("GET", `/issue/${issueKey}/transitions`)).transitions.map"#,
            )?)?;
            for t in rows {
                required(Some(t), "t.id")?;
                let to = required(t.get("to"), "t.to.id")?;
                required(to.get("statusCategory"), "t.to.statusCategory.key")?;
            }
            if op == "transition" {
                let id = a.arg(1)?;
                let t = rows.iter().find(|t| t["id"] == id).ok_or_else(|| {
                    Error(
                        "NOT_FOUND",
                        format!("Transition \"{id}\" not found or not available for this issue"),
                    )
                })?;
                api.call("POST", &url, json!({"transition":{"id":id}}))?;
                println!(
                    "Issue transitioned\nIssue: {key}\nTransition: {}\nNew Status: {}",
                    js_field(t, "name"),
                    js_field(&t["to"], "name")
                );
            } else if rows.is_empty() {
                println!("No transitions available for {key}")
            } else {
                println!("Available transitions for {key}:\n");
                for t in rows {
                    println!(
                        "[{}] {} → {}",
                        js_field(t, "id"),
                        js_field(t, "name"),
                        js_field(&t["to"], "name")
                    )
                }
            }
            return Ok(());
        }
        _ => return Err(invalid("Unknown Jira command")),
    };
    if a.has("json") {
        println!("{}", js_json(&result, false))
    } else {
        output::print(&op, &result)?
    }
    if js_truthy(&result["nextPageToken"]) {
        let t = js_label(&result["nextPageToken"]);
        eprintln!(
            "Note: more issues match than the {} shown. Raise --limit (--limit all for every match) or continue with --page-token {t}.",
            result["count"]
        )
    }
    Ok(())
}
#[test]
fn mapping_and_pagination() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        for i in 1..=2 {
            let req = server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
            assert!(
                req.url()
                    .starts_with("/search/jql?jql=project+%3D+%22OPS%22&")
            );
            assert_eq!(req.url().contains("nextPageToken=2"), i == 2);
            let reply = json!({"issues":[{"key":format!("OPS-{i}"),"fields":{"status":{"name":"Open","statusCategory":{"key":"new"}},"issuetype":{"name":"Task"},"project":{"key":"OPS"},"description":comment("a\nb\n\nc"),"custom":4,"assignee":{"displayName":"Joe","accountId":"id","active":false,"extra":"private"}}}],"nextPageToken":(i+1).to_string()});
            req.respond(tiny_http::Response::from_string(reply.to_string()))
                .unwrap();
        }
    });
    let a = Args::parse(
        &crate::catalog::load(),
        &["jira", "search", "--project", "OPS", "--json"],
    )
    .unwrap();
    let ctx = Context {
        remote: false,
        args: &a,
        service: "jira",
        credentials: &json!({"accessToken":"fixture"}),
        profile: "dummy",
        read_only: false,
    };
    let v = search(
        &Client::new(&ctx, &base).unwrap(),
        &a,
        2,
        "summary,custom",
        &["custom", "missing"],
    )
    .unwrap();
    assert_eq!(v["count"], 2);
    assert_eq!(v["nextPageToken"], "3");
    assert_eq!(v["truncated"], true);
    let row = &v["issues"][1];
    assert_eq!(row["description"], "a\nb\n\nc");
    assert_eq!(row["extraFields"], json!({"custom":4,"missing":null}));
    assert_eq!(
        row["assignee"],
        json!({"accountId":"id","displayName":"Joe","active":false})
    );
    worker.join().unwrap()
}
