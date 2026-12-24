use super::*;
fn duration(s: &str) -> Result<String> {
    let s = s.trim().to_ascii_lowercase();
    if matches!(s.as_str(), "never" | "forever" | "none") {
        return Ok("forever".into());
    }
    let (n, unit) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
    let n = n.parse::<u32>().map_err(|_| invalid("Invalid duration"))?;
    match unit.trim() {
        "d" | "days" | "day" if (1..=3650).contains(&n) => Ok(format!("{n}d")),
        "h" | "hr" | "hrs" | "hour" | "hours" if (1..=87600).contains(&n) => Ok(format!("{n}h")),
        _ => Err(invalid("Invalid expiry duration")),
    }
}
fn comment(c: &Value) -> Value {
    json!({"author":c["author"]["email"],"body":c["body"],"createdAt":c["createdAt"]})
}
fn thread(v: &Value) -> Value {
    let mut t = pick(v, "id status anchor anchorLost anchorDrifted mentions");
    t["comments"] = items(v, "comments").iter().map(comment).collect();
    t
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    let key = a.arg(0)?.trim();
    let body = || {
        a.get("body")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("The comment text is empty"))
    };
    if matches!(
        op,
        "comments reply" | "comments resolve" | "comments reopen"
    ) {
        if matches!(key, "" | "." | "..")
            || key.contains(['/', '?', '#'])
            || key.contains(char::is_whitespace)
        {
            return Err(invalid("Invalid thread id"));
        }
        let p = format!("/api/comments/threads/{}", enc(key));
        if op == "comments reply" {
            let v = api.call("POST", &format!("{p}/replies"), json!({"body":body()?}))?;
            let mut r = comment(&v);
            r["id"] = v["id"].clone();
            if let Some(m) = v.get("mentions") {
                r["mentions"] = m.clone()
            }
            return Ok(r);
        }
        return Ok(thread(&api.call(
            "PUT",
            &format!("{p}/status"),
            json!({"status":if op=="comments resolve"{"resolved"}else{"open"}}),
        )?));
    }
    let p = format!("{DOC}/{}", id(key)?);
    if op == "comments list" {
        let mut q = vec![];
        if let Some(s) = a.get("status") {
            if !matches!(s, "open" | "resolved") {
                return Err(invalid("Invalid comment status"));
            }
            q.push(("status", s.into()))
        }
        if let Some(s) = a.get("since") {
            if chrono::DateTime::parse_from_rfc3339(s).is_err()
                && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err()
            {
                return Err(invalid("Invalid timestamp"));
            }
            q.push(("since", s.into()))
        }
        let v = api.get(&query(&format!("{p}/comments"), &q))?;
        return Ok(json!({"threads":items(&v,"threads").iter().map(thread).collect::<Vec<_>>()}));
    }
    if op == "comments add" {
        let mut b = json!({"body":body()?});
        if a.has("heading") && !a.has("snippet") {
            return Err(invalid("--heading needs --snippet"));
        }
        for (k, f) in [
            ("heading", "headingId"),
            ("snippet", "snippet"),
            ("element-id", "elementId"),
        ] {
            if let Some(s) = a.get(k) {
                b["position"][f] = json!(s)
            }
        }
        return Ok(thread(&api.call("POST", &format!("{p}/comments"), b)?));
    }
    let p = format!("{p}/sharing");
    let mut notified = None;
    let v = match op {
        "share show" => api.get(&p)?,
        "share public" | "share private" => api.call(
            "PUT",
            &format!("{p}/public"),
            json!({"isPublic":op=="share public"}),
        )?,
        "share expiry" => api.call(
            "PUT",
            &format!("{p}/expiry"),
            json!({"expiresIn":duration(a.arg(1)?)?}),
        )?,
        "share add" | "share remove" => {
            let target = a.arg(1)?.trim();
            let (kind, path, s) = if target.contains('@') && !target.starts_with('@') {
                ("email", "people", target)
            } else {
                (
                    "domain",
                    "domains",
                    target.strip_prefix('@').unwrap_or(target),
                )
            };
            if matches!(s, "" | "." | "..") || kind == "domain" && s.contains('@') {
                return Err(invalid("Invalid sharing target"));
            }
            if op == "share remove" {
                api.call("DELETE", &format!("{p}/{path}/{}", enc(s)), Value::Null)?
            } else {
                let (status, _, v) = services::request_meta(
                    "POST",
                    &format!("{}{p}/{path}", api.base),
                    Some(api.token),
                    json!({(kind):s}),
                )?;
                notified = Some(status == 201 && kind == "email");
                v
            }
        }
        _ => return Err(invalid("Unknown Kite operation")),
    };
    let mut d = json!({"id":v["artifactId"],"isPublic":v["isPublic"],"expiresAt":v["expiresAt"],"people":items(&v,"people").iter().map(|x|pick(x,"email pending")).collect::<Vec<_>>(),"domains":items(&v,"domains").iter().map(|x|&x["domain"]).collect::<Vec<_>>()});
    if let Some(n) = notified {
        d["notified"] = json!(n)
    }
    Ok(d)
}
fn counts(d: &mut Value, v: &Value) {
    d["views"] = v["views"].clone();
    d["ownerViews"] = json!(v["ownerViews"].as_u64().unwrap_or(0));
    d["otherViews"] = v["otherViews"]
        .as_u64()
        .map(Value::from)
        .unwrap_or_else(|| v["views"].clone());
    d["uniqueViewers"] = v["uniqueViewers"].clone();
    d["agentReads"] = v["agentFetches"].clone()
}
pub(super) fn history(api: &Api, a: &Args, op: &str) -> Result<Value> {
    if op == "views" && a.pos.is_empty() {
        let v = api.get("/api/views")?;
        let mut d = pick(&v, "retentionDays totals");
        d["documents"] = items(&v, "artifacts")
            .iter()
            .map(|x| {
                let mut y = pick(x, "title url version lastViewedAt openedSinceLatestVersion");
                y["id"] = x["artifactId"].clone();
                counts(&mut y, x);
                y
            })
            .collect();
        return Ok(d);
    }
    let key = api.id(a.arg(0)?)?;
    if op != "views" {
        let v = api.get(&format!("{DOC}/{key}/versions"))?;
        let mut out = pick(&v, "url currentVersion retentionDays");
        out["id"] = json!(key);
        out["versions"] = items(&v, "versions")
            .iter()
            .map(|x| {
                let mut y = pick(x, "version kind title type bytes");
                y["created"] = x["createdAt"].clone();
                y["current"] = x["isCurrent"].clone();
                for k in ["views", "ownerViews", "otherViews"] {
                    if let Some(t) = x["views"].get(k) {
                        y[k] = t.clone()
                    }
                }
                y
            })
            .collect();
        return Ok(out);
    }
    let v = api.get(&format!("{DOC}/{key}/views"))?;
    let mut d = pick(
        &v,
        "version retentionDays lastViewedAt lastViewedVersion openedSinceLatestVersion",
    );
    d["id"] = json!(key);
    let t = &v["totals"];
    counts(&mut d, t);
    d["otherViewers"] = t.get("otherViewers").unwrap_or(&t["uniqueViewers"]).clone();
    for k in ["viewers", "recent"] {
        d[k] = items(&v, k)
            .iter()
            .map(|x| {
                let mut y = if k == "viewers" {
                    let mut y = pick(x, "access views lastViewedAt lastVersion");
                    y["you"] = json!(x["isOwner"] == true);
                    y
                } else {
                    let mut y = pick(x, "version access client");
                    y["at"] = x["viewedAt"].clone();
                    y
                };
                let who = &x["viewer"];
                y["who"] = if who["kind"] == "user" {
                    who["email"].clone()
                } else {
                    json!(format!("anonymous {}", text(who, "id")))
                };
                y
            })
            .collect()
    }
    Ok(d)
}
