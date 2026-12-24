use super::*;
use sha2::{Digest, Sha256};
fn path(ctx: &Context) -> Result<std::path::PathBuf> {
    let email = text(ctx.credentials, "email").to_lowercase();
    let hash = format!("{:x}", Sha256::digest(email.as_bytes()));
    Ok(crate::config_dir()
        .ok_or_else(|| config("Missing home"))?
        .join("cache/gchat")
        .join(&hash[..24])
        .join("directory.json"))
}
pub(super) fn cached(ctx: &Context) -> Value {
    path(ctx)
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .map(|mut v| v["users"].take())
        .unwrap_or_default()
}
fn refresh(ctx: &Context, people: &Client) -> Result<Value> {
    let list = pages(
        people,
        "/people:listDirectoryPeople",
        "people",
        vec![
            ("sources", "DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE".into()),
            ("readMask", "names,emailAddresses".into()),
        ],
        usize::MAX,
        1000,
    )?;
    let mut users = json!({});
    for p in list {
        let Some(id) = text(&p, "resourceName").strip_prefix("people/") else {
            continue;
        };
        let email = p["emailAddresses"][0]["value"].as_str();
        let Some(name) = p["names"][0]["displayName"].as_str().or(email) else {
            continue;
        };
        let mut user = json!({"displayName":name});
        if let Some(email) = email {
            user["email"] = email.into()
        }
        users[format!("users/{id}")] = user
    }
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let path = path(ctx)?;
    crate::store::private(
        &path,
        json!({"users":users,"fetchedAt":timestamp})
            .to_string()
            .as_bytes(),
        false,
    )?;
    if ctx.op() == "directory refresh" {
        println!(
            "Refreshed: {} users\nPath: {}\nFetched at: {timestamp}",
            users.as_object().unwrap().len(),
            path.display()
        )
    }
    Ok(users)
}
fn person(api: &Client, id: &str, users: &Value) -> Result<Value> {
    let id = id.strip_prefix("users/").unwrap_or(id);
    let name = format!("users/{id}");
    let v = match api.get(&format!(
        "/people/{}?personFields=names,emailAddresses,phoneNumbers,organizations,photos,locations",
        enc(id)
    )) {
        Ok(v) => v,
        Err(_) if users[&name].is_object() => {
            let mut p = users[&name].clone();
            p["name"] = name.into();
            return Ok(p);
        }
        Err(e) => return Err(e),
    };
    Ok(
        json!({"name":name,"displayName":v["names"][0]["displayName"],"email":v["emailAddresses"][0]["value"],"photoUrl":v["photos"][0]["url"],"phoneNumbers":v["phoneNumbers"],"organizations":v["organizations"],"locations":v["locations"]}),
    )
}
pub(super) fn run(ctx: &Context, api: &Client) -> Result<()> {
    let people = Client {
        base: "https://people.googleapis.com/v1",
        token: api.token,
    };
    let a = ctx.args;
    let users = cached(ctx);
    match ctx.op().as_str() {
        "directory refresh" => {
            refresh(ctx, &people)?;
        }
        "user" => {
            let p = person(&people, a.arg(0)?, &users)?;
            opt(&p, "name", "ID");
            opt(&p, "displayName", "Name");
            opt(&p, "email", "Email");
            for (k, label) in [("phoneNumbers", "Phone"), ("locations", "Location")] {
                let values = items(&p, k)
                    .iter()
                    .filter_map(|x| x["value"].as_str())
                    .collect::<Vec<_>>();
                if !values.is_empty() {
                    println!("{label}: {}", values.join(", "))
                }
            }
            if !items(&p, "organizations").is_empty() {
                println!("Organizations:");
                for o in items(&p, "organizations") {
                    println!(
                        "  - {}",
                        ["title", "department", "name"]
                            .iter()
                            .filter_map(|k| o[*k].as_str())
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )
                }
            }
            opt(&p, "photoUrl", "Photo")
        }
        "members" => {
            let sid = space(
                api,
                a.get("space").ok_or_else(|| invalid("Missing --space"))?,
            )?;
            let rows = pages(
                api,
                &format!("/spaces/{}/members", enc(&sid)),
                "memberships",
                vec![],
                usize::MAX,
                100,
            )?;
            if rows.is_empty() {
                println!("No members found")
            } else {
                println!("Members ({})\n", rows.len())
            }
            for (i, r) in rows.iter().enumerate() {
                let name = text(&r["member"], "name");
                let p = person(&people, name, &users).unwrap_or_default();
                let label = p["displayName"].as_str().unwrap_or(name);
                let email = p["email"]
                    .as_str()
                    .map(|s| format!(" <{s}>"))
                    .unwrap_or_default();
                print!("[{}] {label}{email}", i + 1);
                if r["role"] == "ROLE_MANAGER" {
                    print!(" [MANAGER]")
                }
                if r["member"]["type"] == "BOT" {
                    print!(" [BOT]")
                }
                if r["state"] != "JOINED" {
                    print!(" [{}]", text(r, "state"))
                }
                println!();
                if !name.is_empty() {
                    println!("    User ID: {name}")
                }
            }
        }
        "spaces" => {
            let mut rows = if let Some(user) = a.get("with") {
                let name = if user.contains('@') {
                    let find = |u: &Value| {
                        u.as_object().and_then(|o| {
                            o.iter()
                                .find(|(_, v)| text(v, "email").eq_ignore_ascii_case(user))
                                .map(|(k, _)| k.clone())
                        })
                    };
                    if let Some(n) = find(&users) {
                        n
                    } else {
                        find(&refresh(ctx, &people)?)
                            .ok_or_else(|| Error("NOT_FOUND", "User not found".into()))?
                    }
                } else {
                    format!("users/{}", user.trim_start_matches("users/"))
                };
                vec![api.get(&query("/spaces:findDirectMessage", &[("name", name)]))?]
            } else {
                pages(api, "/spaces", "spaces", vec![], usize::MAX, 100)?
            };
            if let Some(filter) = a.get("filter") {
                rows.retain(|v| {
                    text(v, "displayName")
                        .to_lowercase()
                        .contains(&filter.to_lowercase())
                })
            }
            if rows.is_empty() {
                println!("No spaces found")
            } else {
                println!("Spaces ({})\n", rows.len())
            }
            for r in rows {
                let kind = if matches!(text(&r, "spaceType"), "DIRECT_MESSAGE" | "GROUP_CHAT")
                    || r["type"] == "DM"
                {
                    "DM"
                } else {
                    "ROOM"
                };
                let desc = r["spaceDetails"]["description"]
                    .as_str()
                    .map(|s| format!("  - {s}"))
                    .unwrap_or_default();
                println!(
                    "[{kind}] {}  {}{desc}",
                    text(&r, "name").trim_start_matches("spaces/"),
                    r["displayName"].as_str().unwrap_or("Unnamed")
                )
            }
        }
        _ => return Err(invalid("Unknown directory command")),
    }
    Ok(())
}
