use super::*;
mod output;

const FIELDS: &str = "summary,status,priority,assignee,reporter,created,updated,resolution,resolutiondate,project,issuetype,parent,labels,components,fixVersions,description";
fn compact(mut v: Value) -> Value {
    if let Some(obj) = v.as_object_mut() {
        obj.retain(|_, val| !val.is_null())
    }
    v
}
fn user(v: &Value) -> Value {
    if text(v, "accountId").is_empty() {
        return Value::Null;
    }
    let mut u = json!({"accountId":v["accountId"],"displayName":text(v,"displayName"),"active":v["active"]});
    for k in ["emailAddress", "accountType"] {
        if !text(v, k).is_empty() {
            u[k] = v[k].clone()
        }
    }
    compact(u)
}
fn issue(v: &Value, extras: &[&str]) -> Value {
    let f = &v["fields"];
    let names = |k| items(f, k).iter().map(|x| &x["name"]).collect::<Vec<_>>();
    let mut out = compact(
        json!({"id":v["id"],"key":v["key"],"summary":f["summary"],"status":f["status"]["name"],"statusCategoryKey":f["status"]["statusCategory"]["key"],"priority":f["priority"]["name"],"assignee":user(&f["assignee"]),"reporter":user(&f["reporter"]),"created":f["created"],"updated":f["updated"],"resolution":f["resolution"]["name"],"resolutionDate":f["resolutiondate"],"projectKey":f["project"]["key"],"issueType":f["issuetype"]["name"],"labels":items(f,"labels"),"components":names("components"),"fixVersions":names("fixVersions"),"description":adf(&f["description"])}),
    );
    let p = &f["parent"];
    if p.is_object() {
        out["parent"] = compact(
            json!({"id":p["id"],"key":p["key"],"summary":p["fields"]["summary"],"issueType":p["fields"]["issuetype"]["name"]}),
        )
    }
    for &k in extras {
        out["extraFields"][k] = f[k].clone()
    }
    out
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
        let page = items(&v, key);
        for r in page {
            let who = &r["author"];
            rows.push(if comments{
 compact(json!({"id":r["id"],"author":text(who,"displayName"),"authorAccountId":who["accountId"],"body":adf(&r["body"]),"created":r["created"],"updated":r["updated"]}))
 }else{
 let changes=items(r,"items").iter().map(|x|{
 let mut item=json!({"field":x["field"],"from":x["from"],"fromString":x["fromString"],"to":x["to"],"toString":x["toString"]});
 if x["fieldId"].is_string(){item["fieldId"]=x["fieldId"].clone()}
 item
 }).collect::<Vec<_>>();
 compact(json!({"id":r["id"],"created":r["created"],"author":user(who),"items":changes}))
 })
        }
        if page.is_empty()
            || v["isLast"] == true
            || v["total"]
                .as_u64()
                .map_or(comments, |n| rows.len() as u64 >= n)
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
    let mut token = a.get("page-token").map(str::to_owned);
    let mut rows = vec![];
    let mut seen = std::collections::HashSet::new();
    while rows.len() < limit {
        let mut params = vec![
            ("jql", jql.clone()),
            ("maxResults", (limit - rows.len()).min(5000).to_string()),
            ("fields", fields.to_owned()),
        ];
        if let Some(t) = token.take() {
            if !seen.insert(t.clone()) {
                return Err(Error("API_ERROR", "Repeated Jira pagination token".into()));
            }
            params.push(("nextPageToken", t))
        }
        let v = api.get(&query("/search/jql", &params))?;
        let page = items(&v, "issues");
        rows.extend(page.iter().map(|x| issue(x, extras)));
        if v["isLast"] == true {
            break;
        }
        token = v["nextPageToken"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if token.is_none() || page.is_empty() {
            break;
        }
    }
    Ok(json!({"count":rows.len(),"truncated":token.is_some(),"nextPageToken":token,"issues":rows}))
}
pub(super) fn execute(ctx: &Context, api: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let raw = a.get("limit").unwrap_or("50").trim();
    let limit = if raw.eq_ignore_ascii_case("all") {
        usize::MAX
    } else {
        raw.parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                invalid(format!(
                    "--limit must be a positive whole number or \"all\", not \"{raw}\""
                ))
            })?
    };
    let mut all = FIELDS.split(',').collect::<Vec<_>>();
    let base = all.len();
    if let Some(s) = a.get("fields") {
        let mut ids = s
            .split(|c: char| c == ',' || c.is_whitespace())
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
    let extras = &all[base..];
    let fields = all.join(",");
    let key = a.pos.first().map_or("", String::as_str);
    let path = format!("/issue/{}", enc(key));
    let result = match op.as_str() {
        "projects" => {
            let v = api.get(&format!("/project/search?maxResults={limit}"))?;
            let rows = items(&v, "values");
            if rows.is_empty() {
                println!("No projects found")
            } else {
                println!("Projects ({})\n", rows.len())
            }
            for p in rows {
                println!(
                    "{} - {}{}\n    Type: {}\n",
                    text(p, "key"),
                    text(p, "name"),
                    if p["isPrivate"] == true {
                        " [private]"
                    } else {
                        ""
                    },
                    text(p, "projectTypeKey")
                )
            }
            return Ok(());
        }
        "search" => search(api, a, limit, &fields, extras)?,
        "get" => {
            let mut out = issue(
                &api.get(&format!("{path}?fields={}", enc(&fields)))?,
                extras,
            );
            for k in ["comments", "changelog"] {
                if a.has(k) {
                    out[k] = history(api, &path, k == "comments")?
                }
            }
            out
        }
        "users get" => {
            let u = user(&api.get(&format!("/user?accountId={}", enc(key)))?);
            if u.is_null() {
                return Err(Error(
                    "NOT_FOUND",
                    format!("No Jira user with accountId \"{key}\""),
                ));
            }
            u
        }
        "users search" => {
            if key.trim().is_empty() {
                return Err(invalid("The search query cannot be empty"));
            }
            let mut rows = vec![];
            let mut start = 0;
            let cap = limit.min(1000);
            while rows.len() < cap && start < 1000 {
                let want = cap - rows.len();
                let v = api.get(&format!(
                    "/user/search?query={}&startAt={start}&maxResults={want}",
                    enc(key)
                ))?;
                let page = v
                    .as_array()
                    .ok_or_else(|| config("Invalid Jira user response"))?;
                rows.extend(page.iter().map(user).filter(|u| !u.is_null()));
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
            let body = content(a.pos.get(1).map(String::as_str))?;
            let v = api.call(
                "POST",
                &format!("{path}/comment"),
                json!({"body":comment(&body)}),
            )?;
            println!(
                "Comment added\nIssue: {key}\nComment ID: {}",
                text(&v, "id")
            );
            return Ok(());
        }
        "transitions" | "transition" => {
            if op == "transition" {
                ctx.writable("transition issue")?
            }
            let url = format!("{path}/transitions");
            let v = api.get(&url)?;
            let rows = items(&v, "transitions");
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
                    text(t, "name"),
                    text(&t["to"], "name")
                );
            } else if rows.is_empty() {
                println!("No transitions available for {key}")
            } else {
                println!("Available transitions for {key}:\n");
                for t in rows {
                    println!(
                        "[{}] {} → {}",
                        text(t, "id"),
                        text(t, "name"),
                        text(&t["to"], "name")
                    )
                }
            }
            return Ok(());
        }
        _ => return Err(invalid("Unknown Jira command")),
    };
    if a.has("json") {
        println!("{result}")
    } else {
        output::print(&op, &result)
    }
    if let Some(t) = result["nextPageToken"].as_str() {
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
                    .starts_with("/search/jql?jql=project%20%3D%20%22OPS%22&")
            );
            assert_eq!(req.url().contains("nextPageToken=2"), i == 2);
            let reply = json!({"issues":[{"key":format!("OPS-{i}"),"fields":{"description":comment("a\nb\n\nc"),"custom":4,"assignee":{"displayName":"Joe","accountId":"id","active":false,"extra":"private"}}}],"nextPageToken":(i+1).to_string()});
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
