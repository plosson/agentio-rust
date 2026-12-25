use super::*;
fn duration(input: &str) -> Result<String> {
    let s = input.trim_matches(js_space).to_ascii_lowercase();
    if matches!(s.as_str(), "never" | "forever" | "none") {
        return Ok("forever".into());
    }
    let refuse = || {
        invalid(format!(
            "Not a duration: \"{input}\"\nSuggestion: Use hours or days, like 12h or 30d, or forever"
        ))
    };
    let (n, unit) = s.split_at(s.bytes().take_while(u8::is_ascii_digit).count());
    let (suffix, max) = match unit.trim_matches(js_space) {
        "d" | "days" | "day" => ("d", 3650),
        "h" | "hr" | "hrs" | "hour" | "hours" => ("h", 87600),
        _ => return Err(refuse()),
    };
    if n.is_empty() {
        return Err(refuse());
    }
    let n = n.parse::<u32>().unwrap_or(u32::MAX);
    if n == 0 {
        return Err(refuse());
    }
    if n > max {
        return Err(invalid(format!(
            "Duration too long: \"{input}\"\nSuggestion: The longest expiry is 10 years; use forever for none"
        )));
    }
    Ok(format!("{n}{suffix}"))
}
fn comment(c: &Value) -> Value {
    json!({"author":c["author"]["email"],"body":c["body"],"createdAt":c["createdAt"]})
}
fn thread(v: &Value) -> Result<Value> {
    require_record(v, "raw.id")?;
    let mut t = pick(v, "id status anchor anchorLost anchorDrifted");
    t["comments"] = items(v, "comments").iter().map(comment).collect();
    Ok(t)
}
pub(super) fn execute(api: &Api, a: &Args, op: &str) -> Result<Value> {
    let input = a.arg(0)?;
    let key = input.trim_matches(js_space);
    let body = || {
        a.get("body")
            .filter(|s| !s.trim_matches(js_space).is_empty())
            .ok_or_else(|| invalid("The comment text is empty\nSuggestion: Pass it with --body"))
    };
    if matches!(
        op,
        "comments reply" | "comments resolve" | "comments reopen"
    ) {
        if matches!(key, "" | "." | "..") || key.contains(['/', '?', '#']) || key.contains(js_space)
        {
            return Err(invalid(format!(
                "Not a comment thread id: {input}\nSuggestion: Thread ids look like thr_… (see: agentio kite comments list)"
            )));
        }
        let p = format!("/api/comments/threads/{}", enc(key));
        if op == "comments reply" {
            let v = api.call("POST", &format!("{p}/replies"), json!({"body":body()?}))?;
            require_record(&v, "data.id")?;
            let mut r = json!({"id":v["id"],"author":v["author"]["email"],"body":v["body"],"createdAt":v["createdAt"]});
            if let Some(m) = v.get("mentions") {
                r["mentions"] = m.clone()
            }
            return Ok(r);
        }
        return thread(&api.call(
            "PUT",
            &format!("{p}/status"),
            json!({"status":if op=="comments resolve"{"resolved"}else{"open"}}),
        )?);
    }
    let document = || id(input).map(|id| format!("{DOC}/{id}"));
    if op == "comments list" {
        let mut q = vec![];
        if let Some(s) = a.get("status") {
            if !matches!(s, "open" | "resolved") {
                return Err(invalid(format!(
                    "--status must be open or resolved, not \"{s}\""
                )));
            }
            q.push(("status", s.into()))
        }
        if let Some(s) = a.get("since") {
            if dates::absolute_time(s).is_none() {
                return Err(invalid(format!(
                    "--since is not a timestamp: \"{s}\"\nSuggestion: Use ISO 8601, like 2026-01-31T09:00:00Z"
                )));
            }
            q.push(("since", s.trim_matches(js_space).into()))
        }
        let v = api.get(&query(&format!("{}/comments", document()?), &q))?;
        return Ok(
            json!({"threads":items(&v,"threads").iter().map(thread).collect::<Result<Vec<_>>>()?}),
        );
    }
    if op == "comments add" {
        let p = document()?;
        let mut b = json!({"body":body()?});
        if a.has("heading") && !a.has("snippet") {
            return Err(invalid(
                "--heading needs --snippet\nSuggestion: The heading only narrows where the snippet is searched",
            ));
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
        let v = api.call("POST", &format!("{p}/comments"), b)?;
        let mut result = thread(&v)?;
        if let Some(m) = v.get("mentions") {
            result["mentions"] = m.clone()
        }
        return Ok(result);
    }
    let sharing = || document().map(|p| format!("{p}/sharing"));
    let mut notified = None;
    let v = match op {
        "share show" => api.get(&sharing()?)?,
        "share public" | "share private" => api.call(
            "PUT",
            &format!("{}/public", sharing()?),
            json!({"isPublic":op=="share public"}),
        )?,
        "share expiry" => {
            let expires = duration(a.arg(1)?)?;
            api.call(
                "PUT",
                &format!("{}/expiry", sharing()?),
                json!({"expiresIn":expires}),
            )?
        }
        "share add" | "share remove" => {
            let raw = a.arg(1)?;
            let target = raw.trim_matches(js_space);
            if target.is_empty() {
                return Err(invalid("An email or a domain is required"));
            }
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
                return Err(invalid(format!("Not an email or a domain: {raw}")));
            }
            let p = sharing()?;
            if op == "share remove" {
                api.call("DELETE", &format!("{p}/{path}/{}", enc(s)), Value::Null)?
            } else {
                let res = api.raw("POST", &format!("{p}/{path}"), json!({(kind):s}))?;
                if !matches!(res.status, 200 | 201) {
                    return Err(api.error(&res));
                }
                notified = Some(res.status == 201 && kind == "email");
                res.data
            }
        }
        _ => return Err(invalid("Unknown Kite operation")),
    };
    require_record(&v, "raw.artifactId")?;
    let mut d = json!({"id":v["artifactId"],"isPublic":v["isPublic"],"people":items(&v,"people").iter().map(|x|pick(x,"email pending")).collect::<Vec<_>>(),"domains":items(&v,"domains").iter().map(|x|&x["domain"]).collect::<Vec<_>>()});
    if let Some(expires) = v.get("expiresAt") {
        d["expiresAt"] = expires.clone()
    }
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
        let mut out = json!({"id":v.get("artifactId").cloned().unwrap_or(json!(key)),"url":v["url"],"currentVersion":v["currentVersion"],"retentionDays":v["retentionDays"]});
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
