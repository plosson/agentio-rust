use super::*;
fn page(api: &Api, a: &Args, path: &str, k: &str, all: bool) -> Result<(Vec<Value>, usize)> {
    let max = if k == "entry" { 100 } else { 50 };
    let limit = if all || a.has("all") {
        10000
    } else {
        a.get("limit")
            .map(|s| number(s, false))
            .transpose()?
            .unwrap_or(max)
    };
    let mut offset = if all {
        0
    } else {
        number(a.get("offset").unwrap_or("0"), true)?
    };
    let mut rows = vec![];
    let mut total = 0;
    let mut after = String::new();
    while rows.len() < limit {
        let n = max.min(limit - rows.len());
        let mut params = vec![("limit", n.to_string())];
        let following = path == "/me/following";
        if following {
            params.push(("type", "artist".into()));
            if !after.is_empty() {
                params.push(("after", after.clone()))
            }
        } else {
            params.push(("offset", offset.to_string()))
        }
        if let Some(include) = a.get("include") {
            params.push(("include_groups", include.into()))
        }
        if path.starts_with("/me/top/") {
            let range = a.get("range").unwrap_or("medium");
            if !matches!(range, "short" | "medium" | "long") {
                return Err(invalid("Invalid range"));
            }
            params.push(("time_range", format!("{range}_term")))
        }
        let response = api.get(&query(path, &params))?;
        let v = if following {
            &response["artists"]
        } else {
            &response
        };
        let entries = items(v, "items");
        total = v["total"].as_u64().unwrap_or_default() as usize;
        for item in entries {
            rows.push(if k=="entry"{
 let t=item.get("track").unwrap_or(&item["item"]);let episode=t["type"]=="episode";
 let mut row=json!({"track":if episode{Value::Null}else{map(t,"track")},"episode":if episode{map(t,"episode")}else{Value::Null}});
 for(key,val)in [("addedAt",&item["added_at"]),("addedById",&item["added_by"]["id"]),("uri",&t["uri"])]{if !val.is_null(){row[key]=val.clone()}}
 row
 }else if path=="/me/tracks"{json!({"addedAt":item["added_at"],"item":map(&item["track"],"track")})}else{map(item.get(k).filter(|x|x.is_object()).unwrap_or(item),k)})
        }
        offset = offset
            .checked_add(entries.len())
            .ok_or_else(|| invalid("Invalid offset"))?;
        if entries.is_empty() {
            break;
        }
        if following {
            let next = text(&v["cursors"], "after");
            if next.is_empty() || next == after {
                break;
            }
            after = next.into()
        } else if offset >= total || v.get("next").is_some_and(Value::is_null) {
            break;
        }
    }
    Ok((rows, total))
}
pub(super) fn catalog(api: &Api, a: &Args) -> Result<()> {
    let group = &a.path[1];
    let child = &a.path[2];
    let (path, title) = if group == "top" {
        (
            format!("/me/top/{child}"),
            format!("Top {child} ({})", a.get("range").unwrap_or("medium")),
        )
    } else {
        let (_, id) = reference(a.arg(0)?, &[group])?;
        let title = match group.as_str() {
            "album" => "Album tracks",
            "artist" => "Artist albums",
            "show" => "Episodes",
            "audiobook" => "Chapters",
            _ => return Err(invalid("Unsupported Spotify group")),
        };
        (format!("/{group}s/{id}/{child}"), title.into())
    };
    let (rows, total) = page(api, a, &path, child.trim_end_matches('s'), false)?;
    render(a, &json!({"title":title,"total":total,"items":rows}));
    Ok(())
}
pub(super) fn search(api: &Api, a: &Args) -> Result<()> {
    let q = a.arg(0)?;
    let types = a
        .get("type")
        .unwrap_or("track")
        .split(',')
        .map(str::trim)
        .collect::<Vec<_>>();
    if types.iter().any(|k| !valid_type(k) || *k == "chapter") {
        return Err(invalid("Invalid search type"));
    }
    let mut offset = number(a.get("offset").unwrap_or("0"), true)?;
    let mut left = number(a.get("limit").unwrap_or("10"), false)?.min(50);
    if offset > 1000 - left {
        return Err(invalid("Spotify search offset + limit cannot exceed 1000"));
    }
    let mut groups = types
        .iter()
        .map(|k| json!({"type":k,"items":[]}))
        .collect::<Vec<_>>();
    while left > 0 {
        let n = left.min(10);
        let mut params = vec![
            ("q", q.into()),
            ("type", types.join(",")),
            ("limit", n.to_string()),
            ("offset", offset.to_string()),
        ];
        if let Some(m) = a.get("market") {
            params.push(("market", m.into()))
        }
        let v = api.get(&query("/search", &params))?;
        let mut got = 0;
        for (k, g) in types.iter().zip(&mut groups) {
            let rows = items(&v[format!("{k}s")], "items");
            got = got.max(rows.len());
            g["items"]
                .as_array_mut()
                .unwrap()
                .extend(rows.iter().map(|v| map(v, k)));
        }
        if got < n {
            break;
        }
        offset += n;
        left -= n
    }
    if a.has("json") {
        println!("{:#}", json!({"query":q,"results":groups}))
    } else {
        for mut g in groups {
            let k = text(&g, "type");
            g["title"] = format!("{}{}s", k[..1].to_uppercase(), &k[1..]).into();
            g["total"] = items(&g, "items").len().into();
            render(a, &g)
        }
    }
    Ok(())
}
fn playlist_id(api: &Api, input: &str) -> Result<Value> {
    if let Ok((k, id)) = reference(input, &["playlist"])
        && k == "playlist"
    {
        match api.get(&format!("/playlists/{id}")) {
            Ok(v) => return Ok(map(&v, "playlist")),
            Err(e) if input.contains(':') || e.0 != "NOT_FOUND" => return Err(e),
            _ => (),
        }
    }
    let (rows, _) = page(api, &Args::default(), "/me/playlists", "playlist", true)?;
    let mut matches = rows
        .into_iter()
        .filter(|v| text(v, "name").to_lowercase() == input.trim().to_lowercase());
    let first = matches
        .next()
        .ok_or_else(|| Error("NOT_FOUND", "Playlist not found".into()))?;
    if matches.next().is_some() {
        return Err(invalid("Several playlists match. Use the playlist URI."));
    }
    Ok(first)
}
fn library_change(api: &Api, op: &str, uris: &[String]) -> Result<()> {
    for chunk in uris.chunks(40) {
        let params = [("uris", chunk.join(","))];
        if op == "contains" {
            let v = api.get(&query("/me/library/contains", &params))?;
            for (i, u) in chunk.iter().enumerate() {
                println!("{}  {u}", if v[i] == true { "yes" } else { "no" })
            }
        } else {
            api.call(
                if op == "save" { "PUT" } else { "DELETE" },
                &query("/me/library", &params),
                Value::Null,
            )?;
        }
    }
    Ok(())
}
fn library_page(api: &Api, a: &Args, k: &str, all: bool) -> Result<Value> {
    let title = match k {
        "tracks" => "",
        "artists" => "Followed artists",
        "playlists" => "Playlists",
        "albums" => "Saved albums",
        "shows" => "Saved shows",
        "episodes" => "Saved episodes",
        "audiobooks" => "Saved audiobooks",
        _ => return Err(invalid("Invalid library type")),
    };
    let path = if k == "artists" {
        "/me/following".into()
    } else {
        format!("/me/{k}")
    };
    let (rows, total) = page(api, a, &path, k.trim_end_matches('s'), all)?;
    let mut v = json!({"total":total,"items":rows});
    if !title.is_empty() {
        v["title"] = title.into()
    }
    Ok(v)
}
pub(super) fn library(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    match op {
        "list" => render(
            a,
            &library_page(api, a, a.get("type").unwrap_or("tracks"), false)?,
        ),
        "search" => {
            let needle = a.arg(0)?.to_lowercase();
            let mut hits = vec![];
            let mut collect = |x: &Value, k: &str, pl: Option<&Value>| {
                let name = text(x, "name");
                let artists = items(x, "artists")
                    .iter()
                    .map(|v| text(v, "name"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let label = if artists.is_empty() {
                    name.into()
                } else {
                    format!("{name} — {artists}")
                };
                if label.to_lowercase().contains(&needle) {
                    let mut h = json!({"kind":k,"uri":x["uri"],"label":label});
                    if let Some(p) = pl {
                        h["playlist"] = p["name"].clone()
                    }
                    hits.push(h)
                }
            };
            let types = a
                .get("type")
                .unwrap_or("tracks,albums,artists,playlists")
                .split(',')
                .map(str::trim)
                .collect::<HashSet<_>>();
            let mut playlists = vec![];
            for k in [
                "tracks",
                "albums",
                "artists",
                "playlists",
                "shows",
                "episodes",
                "audiobooks",
            ] {
                if !types.contains(k) && !(k == "playlists" && a.has("in-playlists")) {
                    continue;
                }
                let v = library_page(api, a, k, true)?;
                for row in items(&v, "items") {
                    if types.contains(k) {
                        collect(
                            row.get("item").unwrap_or(row),
                            k.trim_end_matches('s'),
                            None,
                        )
                    }
                    if k == "playlists" && a.has("in-playlists") {
                        playlists.push(row.clone())
                    }
                }
            }
            for p in &playlists {
                let path = format!("/playlists/{}/items", enc(text(p, "id")));
                let (rows, _) = page(api, a, &path, "entry", true)?;
                for row in rows {
                    if row["track"].is_object() {
                        collect(&row["track"], "track", Some(p))
                    }
                }
            }
            render(a, &json!({"query":a.arg(0)?,"hits":hits}))
        }
        "save" | "remove" | "contains" => {
            if op != "contains" {
                writable(ctx)?
            }
            let list = uris(&a.pos, &[])?;
            if op == "save" && list.iter().any(|s| s.starts_with("spotify:local:")) {
                return Err(invalid("Local tracks cannot be saved"));
            }
            library_change(api, op, &list)?;
            if op != "contains" {
                println!(
                    "{} {} item(s)",
                    if op == "save" { "Saved" } else { "Removed" },
                    list.len()
                )
            }
        }
        _ => return Err(invalid("Invalid library command")),
    }
    Ok(())
}
fn export(pl: &Value, rows: &[Value], fmt: &str) -> Result<()> {
    match fmt {
        "json" => {
            println!("{:#}", json!({"playlist":pl,"items":rows}));
            return Ok(());
        }
        "csv" => println!("uri,name,artists,album,duration_ms"),
        "m3u" => println!("#EXTM3U"),
        _ => return Err(invalid("Invalid playlist export format")),
    }
    for t in rows.iter().map(|r| &r["track"]).filter(|t| t.is_object()) {
        let artists = items(t, "artists")
            .iter()
            .map(|v| text(v, "name"))
            .collect::<Vec<_>>()
            .join(", ");
        let name = text(t, "name");
        let uri = text(t, "uri");
        let ms = t["durationMs"].as_u64().unwrap_or(0);
        if fmt == "csv" {
            println!(
                "\"{uri}\",\"{}\",\"{}\",\"{}\",{ms}",
                name.replace('"', "\"\""),
                artists.replace('"', "\"\""),
                text(&t["album"], "name").replace('"', "\"\"")
            )
        } else {
            println!("#EXTINF:{},{artists} - {name}\n{uri}", (ms + 500) / 1000)
        }
    }
    Ok(())
}
pub(super) fn playlist(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    if matches!(op, "list" | "find") {
        let (mut rows, total) = page(api, a, "/me/playlists", "playlist", op == "find")?;
        let needle = a.pos.first().map(|s| s.to_lowercase()).unwrap_or_default();
        rows.retain(|p| {
            (!a.has("owned") || p["ownerId"] == ctx.credentials["userId"])
                && (!a.has("collaborative") || p["collaborative"] == true)
                && text(p, "name").to_lowercase().contains(&needle)
        });
        let title = if op == "list" {
            "Playlists".to_owned()
        } else {
            format!("Playlists matching \"{}\"", a.arg(0)?)
        };
        render(
            a,
            &json!({"title":title,"total":if op=="list"{total}else{rows.len()},"items":rows}),
        );
        return Ok(());
    }
    if !matches!(op, "items" | "get" | "export")
        && !(op == "cover" && !a.has("set"))
        && !(op == "dedupe" && a.has("dry-run"))
    {
        writable(ctx)?
    }
    if op == "create" {
        let v=api.call("POST","/me/playlists",json!({"name":a.arg(0)?,"description":a.get("description").unwrap_or(""),"public":a.has("public")&&!a.has("collaborative"),"collaborative":a.has("collaborative")}))?;
        println!("Created {}  {}", text(&v, "name"), text(&v, "uri"));
        return Ok(());
    }
    let pl = playlist_id(api, a.arg(0)?)?;
    let uri = text(&pl, "uri");
    let path = format!("/playlists/{}", enc(text(&pl, "id")));
    let entries = format!("{path}/items");
    if matches!(op, "replace" | "delete") && !a.has("yes") {
        if !matches!(
            prompt(&format!("{op} {}? [y/N]", text(&pl, "name")), false)?
                .to_lowercase()
                .as_str(),
            "y" | "yes"
        ) {
            eprintln!("Cancelled");
            return Ok(());
        }
    }
    match op {
        "get" => render(a, &pl),
        "items" | "export" => {
            let (rows, total) = page(api, a, &entries, "entry", op == "export")?;
            if op == "export" {
                return export(&pl, &rows, a.get("format").unwrap_or("json"));
            }
            render(a, &json!({"playlist":pl,"total":total,"items":rows}))
        }
        "update" => {
            let mut body = json!({});
            for k in ["name", "description"] {
                if let Some(v) = a.get(k) {
                    body[k] = v.into()
                }
            }
            for (on, off) in [("public", "private"), ("collaborative", "no-collaborative")] {
                if a.has(on) && a.has(off) {
                    return Err(invalid("Conflicting playlist options"));
                }
                if a.has(on) || a.has(off) {
                    body[on] = a.has(on).into()
                }
            }
            if body == json!({}) {
                return Err(invalid("Nothing to update"));
            }
            api.call("PUT", &path, body)?;
            println!("Updated {uri}")
        }
        "delete" => {
            library_change(api, "remove", &[uri.to_owned()])?;
            println!(
                "Unfollowed {uri} (Spotify has no real delete — the playlist was removed from your library)"
            )
        }
        "cover" => {
            let route = format!("{path}/images");
            if let Some(file) = a.get("set") {
                let data = STANDARD.encode(std::fs::read(file)?);
                if data.len() > 256 * 1024 {
                    return Err(invalid("Cover exceeds 256 KiB"));
                }
                api.call("COVER", &route, data.into())?;
                println!("Cover updated for {uri}")
            } else {
                let v = api.get(&route)?;
                if let Some(file) = a.get("output") {
                    let url = text(&v[0], "url");
                    if !url.starts_with("https://") {
                        return Err(invalid("Missing cover URL"));
                    }
                    let mut res = http()
                        .get(url)
                        .call()
                        .map_err(|_| config("Cannot download cover"))?;
                    if !res.status().is_success() {
                        return Err(config("Cover download failed"));
                    }
                    crate::store::private(
                        &std::path::absolute(file)?,
                        &res.body_mut()
                            .with_config()
                            .limit(16 * 1024 * 1024)
                            .read_to_vec()
                            .map_err(|_| config("Invalid cover"))?,
                        false,
                    )?
                } else {
                    for img in v.as_array().into_iter().flatten() {
                        println!("{}x{}  {}", img["width"], img["height"], text(img, "url"))
                    }
                }
            }
        }
        "reorder" => {
            let mut body = json!({"range_start":number(a.get("from").unwrap_or(""),false)?-1,"insert_before":number(a.get("to").unwrap_or(""),false)?-1,"range_length":number(a.get("count").unwrap_or("1"),false)?});
            if let Some(s) = a.get("snapshot") {
                body["snapshot_id"] = s.into()
            }
            let v = api.call("PUT", &entries, body)?;
            println!("Reordered. snapshot_id={}", text(&v, "snapshot_id"))
        }
        "add" | "replace" | "remove" | "dedupe" => {
            let mut list = if op == "dedupe" {
                vec![]
            } else {
                uris(&a.pos[1..], &["track", "episode"])?
            };
            if op == "dedupe" || a.has("skip-duplicates") {
                let (rows, _) = page(api, a, &entries, "entry", true)?;
                let mut seen = HashSet::new();
                for r in rows {
                    let u = text(&r, "uri");
                    if !u.is_empty() && !seen.insert(u.to_owned()) && op == "dedupe" {
                        list.push(u.into())
                    }
                }
                if op == "dedupe" {
                    if list.is_empty() {
                        println!("No duplicates");
                        return Ok(());
                    }
                    eprintln!("Found {} duplicate(s)", list.len());
                    if a.has("dry-run") {
                        for u in list {
                            println!("{u}")
                        }
                        return Ok(());
                    }
                } else {
                    list.retain(|s| seen.insert(s.clone()))
                }
            }
            if list.is_empty() {
                println!("Nothing to add");
                return Ok(());
            }
            let mut snapshot = a.get("snapshot").unwrap_or("").to_owned();
            let position = a.get("position").map(|s| number(s, false)).transpose()?;
            for (i, chunk) in list.chunks(100).enumerate() {
                let (method, body) = if matches!(op, "remove" | "dedupe") {
                    let mut b =
                        json!({"tracks":chunk.iter().map(|s|json!({"uri":s})).collect::<Vec<_>>()});
                    if !snapshot.is_empty() {
                        b["snapshot_id"] = snapshot.clone().into()
                    }
                    ("DELETE", b)
                } else {
                    let mut b = json!({"uris":chunk});
                    if let Some(n) = position {
                        b["position"] = (n - 1 + i * 100).into()
                    }
                    (
                        if op == "replace" && i == 0 {
                            "PUT"
                        } else {
                            "POST"
                        },
                        b,
                    )
                };
                snapshot = text(&api.call(method, &entries, body)?, "snapshot_id").to_owned();
            }
            println!(
                "{} {} {}(s). snapshot_id={snapshot}",
                match op {
                    "replace" => "Replaced with",
                    "add" => "Added",
                    _ => "Removed",
                },
                list.len(),
                if op == "dedupe" { "duplicate" } else { "item" }
            )
        }
        _ => return Err(invalid("Unknown playlist operation")),
    }
    Ok(())
}
