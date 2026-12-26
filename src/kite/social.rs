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
fn comment(c: &Value) -> Result<Value> {
    require_record(c, "c.author")?;
    let mut out = json!({"author":c["author"]["email"]});
    fields(&mut out, c, "body createdAt");
    Ok(out)
}
fn thread(v: &Value) -> Result<Value> {
    require_record(v, "raw.id")?;
    let mut t = pick(v, "id status anchor anchorLost anchorDrifted");
    let rows = collection(
        required(v, "comments", "raw.comments.map")?,
        "raw.comments",
        "(c) => ({ author: c.author?.email ?? null, body: c.body, createdAt: c.createdAt })",
    )?;
    t["comments"] = rows.iter().map(comment).collect::<Result<Vec<_>>>()?.into();
    Ok(t)
}
fn sharing(v: &Value) -> Result<Value> {
    require_record(v, "raw.artifactId")?;
    let mut out = pick(v, "artifactId:id isPublic");
    let people = collection(
        required(v, "people", "raw.people.map")?,
        "raw.people",
        "(p) => ({ email: p.email, pending: p.pending })",
    )?;
    out["people"] = people
        .iter()
        .map(|p| {
            require_record(p, "p.email")?;
            Ok(pick(p, "email pending"))
        })
        .collect::<Result<Vec<_>>>()?
        .into();
    let domains = collection(
        required(v, "domains", "raw.domains.map")?,
        "raw.domains",
        "(d) => d.domain",
    )?;
    out["domains"] = domains
        .iter()
        .map(|d| {
            require_record(d, "d.domain")?;
            Ok(d["domain"].clone())
        })
        .collect::<Result<Vec<_>>>()?
        .into();
    fields(&mut out, v, "expiresAt");
    Ok(out)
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
            let mut r = pick(&v, "id");
            r["author"] = v["author"]["email"].clone();
            fields(&mut r, &v, "body createdAt mentions");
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
        let rows = collection(
            &v["threads"],
            r#"((await this.request("GET", `/api/artifacts/${enc(requireDocumentId(id))}/comments`, { query }))?.threads ?? [])"#,
            "toThread",
        )?;
        let threads = rows.iter().map(thread).collect::<Result<Vec<_>>>()?;
        return Ok(json!({"threads":threads}));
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
            ("element-id", "elementId"),
            ("snippet", "snippet"),
            ("heading", "headingId"),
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
    let sharing_path = || document().map(|p| format!("{p}/sharing"));
    let mut notified = None;
    let v = match op {
        "share show" => api.get(&sharing_path()?)?,
        "share public" | "share private" => api.call(
            "PUT",
            &format!("{}/public", sharing_path()?),
            json!({"isPublic":op=="share public"}),
        )?,
        "share expiry" => {
            let expires = duration(a.arg(1)?)?;
            api.call(
                "PUT",
                &format!("{}/expiry", sharing_path()?),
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
            let p = sharing_path()?;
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
    let mut d = sharing(&v)?;
    if let Some(n) = notified {
        d["notified"] = json!(n)
    }
    Ok(d)
}
fn required<'a>(v: &'a Value, key: &str, expression: &str) -> Result<&'a Value> {
    let value = v.get(key).ok_or_else(|| {
        Error(
            "UNKNOWN_ERROR",
            format!("undefined is not an object (evaluating '{expression}')"),
        )
    })?;
    require_record(value, expression)?;
    Ok(value)
}
fn counts(out: &mut Value, v: &Value, detail: bool) {
    fields(out, v, "views");
    out["ownerViews"] = if v["ownerViews"].is_null() {
        0.into()
    } else {
        v["ownerViews"].clone()
    };
    // Kite 1.2.0 counted only other viewers. 1.2.1 adds owner counts.
    if v["otherViews"].is_null() {
        fields(out, v, "views:otherViews")
    } else {
        fields(out, v, "otherViews")
    }
    fields(out, v, "uniqueViewers");
    if detail {
        if v["otherViewers"].is_null() {
            fields(out, v, "uniqueViewers:otherViewers")
        } else {
            fields(out, v, "otherViewers")
        }
    }
    fields(out, v, "agentFetches:agentReads");
}

fn version_row(v: &Value) -> Result<Value> {
    require_record(v, "v.version")?;
    let mut row = pick(
        v,
        "version kind title type bytes createdAt:created isCurrent:current",
    );
    fields(
        &mut row,
        required(v, "views", "v.views.views")?,
        "views ownerViews otherViews",
    );
    Ok(row)
}

fn reader(v: &Value, recent: bool) -> Result<Value> {
    require_record(v, if recent { "e.viewedAt" } else { "v.viewer" })?;
    let mut row = if recent {
        pick(v, "viewedAt:at version")
    } else {
        json!({})
    };
    let who = required(v, "viewer", "viewer.kind")?;
    if who["kind"] == "user" {
        fields(&mut row, who, "email:who");
    } else {
        row["who"] = format!("anonymous {}", js_field(who, "id")).into();
    }
    if recent {
        fields(&mut row, v, "access client");
    } else {
        row["you"] = (v["isOwner"] == true).into();
        fields(&mut row, v, "access views lastViewedAt lastVersion");
    }
    Ok(row)
}

pub(super) fn history(api: &Api, a: &Args, op: &str) -> Result<Value> {
    use http::Feature;
    if op == "views" && a.pos.is_empty() {
        let raw = api.newer("/api/views", Feature::ViewsSummary)?;
        let mut out = pick(&raw, "retentionDays totals");
        let documents = items(&raw, "artifacts")
            .iter()
            .map(|doc| {
                require_record(doc, "a.artifactId")?;
                let mut row = pick(doc, "artifactId:id title url version");
                counts(&mut row, doc, false);
                fields(&mut row, doc, "lastViewedAt openedSinceLatestVersion");
                Ok(row)
            })
            .collect::<Result<Vec<_>>>()?;
        out["documents"] = documents.into();
        return Ok(out);
    }
    let id = api.id(a.arg(0)?)?;
    if op != "views" {
        let raw = api.newer(&format!("{DOC}/{id}/versions"), Feature::Versions)?;
        let mut out = pick(&raw, "artifactId:id url currentVersion retentionDays");
        out["versions"] = items(&raw, "versions")
            .iter()
            .map(version_row)
            .collect::<Result<Vec<_>>>()?
            .into();
        return Ok(out);
    }
    let raw = api.newer(&format!("{DOC}/{id}/views"), Feature::Views)?;
    let mut out = pick(&raw, "artifactId:id version retentionDays");
    counts(&mut out, required(&raw, "totals", "t.views")?, true);
    fields(
        &mut out,
        &raw,
        "lastViewedAt lastViewedVersion openedSinceLatestVersion",
    );
    out["viewers"] = items(&raw, "viewers")
        .iter()
        .map(|v| reader(v, false))
        .collect::<Result<Vec<_>>>()?
        .into();
    let recent = collection(
        &raw["recent"],
        "(raw.recent ?? [])",
        "(e) => ({
      at: e.viewedAt,
      version: e.version,
      who: viewerName(e.viewer),
      access: e.access,
      client: e.client
    })",
    )?;
    out["recent"] = recent
        .iter()
        .map(|v| reader(v, true))
        .collect::<Result<Vec<_>>>()?
        .into();
    Ok(out)
}
