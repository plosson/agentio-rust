use super::*;
fn paging(a: &Args) -> Result<(Option<usize>, usize)> {
    let limit = a
        .get("limit")
        .map(|s| page_number(s, "--limit", false))
        .transpose()?;
    let offset = page_number(a.get("offset").unwrap_or("0"), "--offset", true)?;
    Ok((limit, offset))
}
const ALL_ITEMS_CAP: usize = 10_000;
fn page(api: &Api, a: &Args, path: &str, k: &str, all: bool) -> Result<(Vec<Value>, usize)> {
    let max = if k == "entry" { 100 } else { 50 };
    let (requested, mut offset) = if all { (None, 0) } else { paging(a)? };
    let limit = if all || a.has("all") {
        ALL_ITEMS_CAP
    } else {
        requested.unwrap_or(max)
    };
    let mut rows = vec![];
    let mut total = 0;
    let following = path == "/me/following";
    let mut after = String::new();
    let mut capped = false;
    while rows.len() < limit {
        let n = max.min(limit - rows.len());
        let mut params = vec![("limit", n.to_string())];
        if following {
            params.insert(0, ("type", "artist".into()));
            if !after.is_empty() {
                params.push(("after", after.clone()))
            }
        } else {
            params.push(("offset", offset.to_string()))
        }
        if let Some(include) = a.get("include") {
            let groups = include
                .split(',')
                .map(|s| s.trim_matches(js_space))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(",");
            if !groups.is_empty() {
                params.insert(0, ("include_groups", groups))
            }
        }
        if path.starts_with("/me/top/") {
            let raw = a.get("range").unwrap_or("medium");
            let normalized = raw.to_lowercase();
            let range = normalized.strip_suffix("_term").unwrap_or(&normalized);
            if !matches!(range, "short" | "medium" | "long") {
                return Err(invalid(format!(
                    "Unknown range: {raw}\nSuggestion: Use short, medium, or long"
                )));
            }
            params.insert(0, ("time_range", format!("{range}_term")))
        }
        let response = api.get(&query(path, &params))?;
        let v = if following {
            &response["artists"]
        } else {
            &response
        };
        let entries = items(v, "items");
        total = v["total"].as_u64().map_or(total, |x| x as usize);
        for item in entries {
            let row = match (k, path) {
                ("entry", _) => {
                    let t = &item["track"];
                    let episode = t["type"] == "episode";
                    let mut row = json!({});
                    let kind = if episode { "episode" } else { "track" };

                    for (key, val) in [
                        ("addedAt", item.get("added_at")),
                        ("addedById", item.pointer("/added_by/id")),
                    ] {
                        if let Some(val) = val {
                            row[key] = val.clone()
                        }
                    }
                    row["track"] = Value::Null;
                    row["episode"] = Value::Null;
                    row[kind] = map(t, kind);
                    if let Some(uri) = t.get("uri") {
                        row["uri"] = uri.clone()
                    }
                    row
                }
                ("track", _) if path.starts_with("/albums/") => {
                    let mut track = map(item, "track");
                    if let Some(fields) = track.as_object_mut() {
                        fields.shift_remove("album");
                    }
                    track
                }
                (_, "/me/tracks") => {
                    let mut row = json!({});
                    if let Some(at) = item.get("added_at") {
                        row["addedAt"] = at.clone();
                    }
                    row["item"] = map(&item["track"], "track");
                    row
                }
                _ => map(item.get(k).filter(|x| x.is_object()).unwrap_or(item), k),
            };
            rows.push(row);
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
            // Bun caps cursor pagination even for an explicit --limit.
            if rows.len() >= ALL_ITEMS_CAP {
                capped = true;
                break;
            }
            after = next.into()
        } else if entries.len() < n || (total > 0 && offset >= total) {
            break;
        }
    }
    if capped || ((all || a.has("all")) && rows.len() >= ALL_ITEMS_CAP) {
        eprintln!("Warning: --all stopped at {ALL_ITEMS_CAP} items")
    }
    if following {
        total = rows.len().min(limit)
    } else if total == 0 {
        total = rows.len()
    }
    rows.truncate(limit);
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
    render(
        a,
        child.trim_end_matches('s'),
        &json!({"title":title,"total":total,"items":rows}),
    );
    Ok(())
}
pub(super) fn search(api: &Api, a: &Args) -> Result<()> {
    let q = a.arg(0)?;
    let types = a
        .get("type")
        .unwrap_or("track")
        .split(',')
        .map(|s| s.trim_matches(js_space))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let (limit, mut offset) = paging(a)?;
    let mut left = limit.unwrap_or(10).min(50);
    if offset > 1000 - left {
        return Err(invalid(
            "Spotify search offset + limit cannot exceed 1000\nSuggestion: Use a smaller --offset or --limit",
        ));
    }
    let mut collected = std::collections::HashMap::<&str, Vec<Value>>::new();
    while left > 0 {
        let n = left.min(10);
        let mut params = vec![
            ("q", q.into()),
            ("type", types.join(",")),
            ("limit", n.to_string()),
            ("offset", offset.to_string()),
        ];
        if let Some(m) = a.get("market").filter(|s| !s.is_empty()) {
            params.push(("market", m.into()))
        }
        let v = api.get(&query("/search", &params))?;
        let mut got = 0;
        for &k in &types {
            let rows = items(&v[format!("{k}s")], "items");
            got = got.max(rows.len());
            collected.entry(k).or_default().extend(rows.iter().map(|v| {
                if valid_type(k) && k != "chapter" {
                    map(v, k)
                } else {
                    v.clone()
                }
            }));
        }
        if got < n {
            break;
        }
        offset += n;
        left -= n
    }
    let groups = types
        .iter()
        .map(|k| json!({"type":k,"items":collected[k]}))
        .collect::<Vec<_>>();
    if a.has("json") {
        println!("{:#}", json!({"query":q,"results":groups}))
    } else {
        for mut g in groups {
            let k = text(&g, "type").to_owned();
            if !valid_type(&k) || k == "chapter" {
                continue;
            }
            g["title"] = format!("{}{}s", k[..1].to_uppercase(), &k[1..]).into();
            g["total"] = items(&g, "items").len().into();
            render(a, &k, &g)
        }
    }
    Ok(())
}
fn playlist_id(api: &Api, input: &str) -> Result<Value> {
    let structured = |value: &str| {
        ["spotify:", "http://", "https://"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
    };
    let name = input.trim_matches(js_space);
    let bare = (14..=128).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric());
    let stub = |id: &str| json!({"id":id,"name":id,"uri":format!("spotify:playlist:{id}")});
    if structured(input) || bare {
        let (_, id) = reference(input, &["playlist"])?;
        match api.get(&format!("/playlists/{}", enc(&id))) {
            Ok(v) => return Ok(map(&v, "playlist")),
            Err(_) if structured(input) => return Ok(stub(&id)),
            Err(_) => (),
        }
    }
    let (rows, _) = page(api, &Args::default(), "/me/playlists", "playlist", true)?;
    // Bun retries structured identifiers after trimming during the name
    // lookup. A malformed reference can still be an actual playlist name.
    if (bare || structured(name))
        && let Ok((kind, id)) = reference(name, &["playlist"])
    {
        return Ok(rows
            .into_iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| json!({"id":id,"name":id,"uri":format!("spotify:{kind}:{id}")})));
    }
    let matches = rows
        .into_iter()
        .filter(|v| fold(text(v, "name")) == fold(name))
        .collect::<Vec<_>>();
    match matches.len() {
        0 => Err(invalid(format!(
            "No playlist matches \"{name}\"\nSuggestion: Run: agentio spotify playlist list"
        ))),
        1 => Ok(matches.into_iter().next().unwrap()),
        _ => {
            let list = matches
                .iter()
                .map(|p| format!("  {}  {}", text(p, "name"), text(p, "uri")))
                .collect::<Vec<_>>()
                .join("\n");
            Err(invalid(format!(
                "Several playlists match \"{name}\":\n{list}\nSuggestion: Pass the playlist URI or ID to disambiguate"
            )))
        }
    }
}
fn library_change(api: &Api, op: &str, uris: &[String]) -> Result<()> {
    let mut flags = Vec::new();
    for chunk in uris.chunks(40) {
        let params = [("uris", chunk.join(","))];
        if op == "contains" {
            let v = api.get(&query("/me/library/contains", &params))?;
            flags.extend(v.as_array().into_iter().flatten().map(|f| f == true));
        } else {
            api.call(
                if op == "save" { "PUT" } else { "DELETE" },
                &query("/me/library", &params),
                Value::Null,
            )?;
        }
    }
    if op == "contains" {
        for (i, uri) in uris.iter().enumerate() {
            println!(
                "{}  {uri}",
                if flags.get(i) == Some(&true) {
                    "yes"
                } else {
                    "no"
                }
            )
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
        _ => return Err(invalid(format!("Unknown library type: {k}"))),
    };
    let path = if k == "artists" {
        "/me/following".into()
    } else {
        format!("/me/{k}")
    };
    let (rows, total) = page(api, a, &path, k.trim_end_matches('s'), all)?;
    let v = if title.is_empty() {
        json!({"total":total,"items":rows})
    } else {
        json!({"title":title,"total":total,"items":rows})
    };
    Ok(v)
}
pub(super) fn library(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    match op {
        "list" => {
            paging(a)?;
            let kind = a.get("type").unwrap_or("tracks");
            let view = if kind == "tracks" {
                "saved"
            } else {
                kind.trim_end_matches('s')
            };
            render(a, view, &library_page(api, a, kind, false)?)
        }
        "search" => render(a, "hits", &library_search(api, a)?),
        "save" | "remove" | "contains" => {
            if op != "contains" {
                writable(ctx)?
            }
            let list = uris(&a.pos, &[])?;
            if op == "save"
                && let Some(local) = list.iter().find(|s| s.starts_with("spotify:local:"))
            {
                return Err(invalid(format!("Local tracks cannot be saved: {local}")));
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
        _ => {
            return Err(invalid(format!(
                "Unknown format: {fmt}\nSuggestion: Use csv, json, or m3u"
            )));
        }
    }
    for t in rows.iter().map(|r| &r["track"]).filter(|t| t.is_object()) {
        let artists = items(t, "artists")
            .iter()
            .map(|v| text(v, "name"))
            .collect::<Vec<_>>()
            .join(if fmt == "csv" { "; " } else { ", " });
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
        let me = if op == "list" {
            paging(a)?;
            api.get("/me")?
        } else {
            eprintln!("Fetching playlists…");
            Value::Null
        };
        let (mut rows, total) = page(api, a, "/me/playlists", "playlist", op == "find")?;
        let needle = a.pos.first().map(|s| fold(s)).unwrap_or_default();
        rows.retain(|p| {
            (!a.has("owned") || p["ownerId"] == me["id"])
                && (!a.has("collaborative") || p["collaborative"] == true)
                && (fold(text(p, "name")).contains(&needle)
                    || fold(text(p, "description")).contains(&needle))
        });
        let title = if op == "list" {
            "Playlists".to_owned()
        } else {
            format!("Playlists matching \"{}\"", a.arg(0)?)
        };
        render(
            a,
            "playlist",
            &json!({"title":title,"total":if op=="list"{total}else{rows.len()},"items":rows}),
        );
        return Ok(());
    }
    if !matches!(op, "items" | "get" | "export" | "cover") {
        writable(ctx)?
    }
    if op == "create" {
        let v=api.required("POST","/me/playlists",json!({"name":a.arg(0)?,"description":a.get("description").unwrap_or(""),"public":a.has("public")&&!a.has("collaborative"),"collaborative":a.has("collaborative")}))?;
        println!("Created {}  {}", text(&v, "name"), text(&v, "uri"));
        return Ok(());
    }
    let pl = playlist_id(api, a.arg(0)?)?;
    let uri = text(&pl, "uri");
    let path = format!("/playlists/{}", enc(text(&pl, "id")));
    let entries = format!("{path}/items");
    let mut list = if matches!(op, "add" | "replace" | "remove") {
        uris(&a.pos[1..], &["track", "episode"])?
    } else {
        vec![]
    };
    if matches!(op, "replace" | "delete") && !a.has("yes") {
        let name = text(&pl, "name");
        let question = if op == "replace" {
            format!(
                "Replace all items in \"{name}\" with {} URI(s)?",
                list.len()
            )
        } else {
            format!("Unfollow playlist \"{name}\"? (Spotify cannot truly delete playlists)")
        };
        if !crate::cli::confirm(&question)? {
            eprintln!("Cancelled");
            return Ok(());
        }
    }
    match op {
        "get" => render(a, "playlist", &map(&api.get(&path)?, "playlist")),
        "items" | "export" => {
            let (rows, total) = page(api, a, &entries, "entry", op == "export")?;
            if op == "export" {
                return export(
                    &pl,
                    &rows,
                    &a.get("format").unwrap_or("json").to_lowercase(),
                );
            }
            let pl = api.get(&path).map(|p| map(&p, "playlist")).unwrap_or(pl);
            render(
                a,
                "entry",
                &json!({"playlist":pl,"total":total,"items":rows}),
            )
        }
        "update" => {
            let mut body = json!({});
            for k in ["name", "description"] {
                if let Some(v) = a.get(k) {
                    body[k] = v.into()
                }
            }
            for (on, off) in [("public", "private"), ("collaborative", "no-collaborative")] {
                if a.has(on) || a.has(off) {
                    body[on] = (!a.has(off)).into()
                }
            }
            api.required("PUT", &path, body)?;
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
                writable(ctx)?;
                let data = std::fs::read(file)?;
                if data.len() > 256 * 1024 {
                    return Err(invalid("Cover JPEG must be at most 256 KB"));
                }
                api.call("COVER", &route, STANDARD.encode(data).into())?;
                println!("Cover updated for {uri}")
            } else {
                let v = api.get(&route)?;
                if let Some(file) = a.get("output") {
                    let url = text(&v[0], "url");
                    if url.is_empty() {
                        return Err(Error("NOT_FOUND", "Playlist has no cover image".into()));
                    }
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
                    let bytes = res
                        .body_mut()
                        .with_config()
                        .limit(16 * 1024 * 1024)
                        .read_to_vec()
                        .map_err(|_| config("Invalid cover"))?;
                    crate::store::private(&std::path::absolute(file)?, &bytes, false)?;
                    eprintln!("Wrote {file} ({} bytes)", bytes.len());
                } else {
                    for img in v.as_array().into_iter().flatten() {
                        let dimension = |k: &str| {
                            img[k]
                                .as_u64()
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "?".into())
                        };
                        println!(
                            "{}x{}  {}",
                            dimension("width"),
                            dimension("height"),
                            text(img, "url")
                        )
                    }
                }
            }
        }
        "reorder" => {
            let mut body = json!({"range_start":page_number(a.get("from").unwrap_or(""),"--from",false)?-1,"insert_before":page_number(a.get("to").unwrap_or(""),"--to",false)?-1,"range_length":page_number(a.get("count").unwrap_or("1"),"--count",false)?});
            if let Some(s) = a.get("snapshot") {
                body["snapshot_id"] = s.into()
            }
            let v = api.required("PUT", &entries, body)?;
            println!("Reordered. snapshot_id={}", text(&v, "snapshot_id"))
        }
        "add" | "replace" | "remove" | "dedupe" => {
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
                    list.retain(|s| !seen.contains(s))
                }
            }
            if list.is_empty() {
                println!("Nothing to add");
                return Ok(());
            }
            let mut snapshot = a.get("snapshot").unwrap_or("").to_owned();
            let position = a
                .get("position")
                .map(|s| page_number(s, "--position", false))
                .transpose()?;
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
                        b["position"] = (n - 1)
                            .checked_add(i * 100)
                            .ok_or_else(|| invalid("Invalid playlist position"))?
                            .into()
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
                snapshot = text(&api.required(method, &entries, body)?, "snapshot_id").to_owned();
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

fn library_search(api: &Api, a: &Args) -> Result<Value> {
    let needle = fold(a.arg(0)?);
    let mut hits = vec![];
    let mut collect = |x: &Value, k: &str, pl: Option<&Value>| {
        let name = text(x, "name");
        let (matches, label) = if matches!(k, "track" | "album") {
            let artists = items(x, "artists")
                .iter()
                .map(|v| text(v, "name"))
                .collect::<Vec<_>>();
            let mut blob = format!("{name} {}", artists.join(" "));
            if k == "track" {
                blob.push(' ');
                blob += text(&x["album"], "name")
            }
            (
                fold(&blob).contains(&needle),
                format!("{name} — {}", artists.join(", ")),
            )
        } else {
            (
                fold(name).contains(&needle)
                    || (k == "playlist" && fold(text(x, "description")).contains(&needle)),
                name.into(),
            )
        };
        if matches {
            let mut h = json!({"kind":k,"uri":x["uri"],"label":label});
            if let Some(p) = pl {
                h["where"] = p["name"].clone()
            }
            hits.push(h)
        }
    };
    let types = a
        .get("type")
        .unwrap_or("tracks,albums,artists,playlists")
        .split(',')
        .map(|s| s.trim_matches(js_space))
        .collect::<HashSet<_>>();
    for (k, title) in [
        ("tracks", "saved tracks"),
        ("albums", "saved albums"),
        ("artists", "followed artists"),
        ("playlists", "playlists"),
        ("shows", "saved shows"),
    ] {
        let nested = k == "playlists" && a.has("in-playlists");
        if !types.contains(k) && !nested {
            continue;
        }
        eprintln!("Fetching {title}…");
        let v = library_page(api, a, k, true)?;
        if types.contains(k) {
            for row in items(&v, "items") {
                collect(
                    row.get("item").unwrap_or(row),
                    k.trim_end_matches('s'),
                    None,
                )
            }
        }
        if nested {
            let me = api.get("/me")?;
            for p in items(&v, "items").iter().filter(|p| {
                p["collaborative"] == true || (me["id"].is_string() && p["ownerId"] == me["id"])
            }) {
                eprintln!("Searching playlist {}…", text(p, "name"));
                let path = format!("/playlists/{}/items", enc(text(p, "id")));
                let Ok((rows, _)) = page(api, a, &path, "entry", true) else {
                    continue;
                };
                for row in rows {
                    if row["track"].is_object() {
                        collect(&row["track"], "track", Some(p))
                    }
                }
            }
        }
    }
    Ok(json!({"query":a.arg(0)?,"hits":hits}))
}

#[test]
fn library_matching() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let worker = std::thread::spawn(move || {
        let track = json!({"name":"Example","uri":"spotify:track:demo","album":{"name":"Été"},"artists":[{"name":"A"},{"name":"B"}]});
        for (path, status, body) in [
            ("/me/tracks", 200, json!({"items":[{"track":track}]})),
            (
                "/me/playlists",
                200,
                json!({"items":[
                    {"id":"a","name":"Other","owner":{"id":"other"}},
                    {"id":"b","name":"Owned","description":"Été","uri":"spotify:playlist:b","owner":{"id":"me"}},
                    {"id":"c","name":"Shared","collaborative":true}
                ]}),
            ),
            ("/me", 200, json!({"id":"me"})),
            ("/playlists/b/items", 403, json!({"error":"forbidden"})),
            (
                "/playlists/c/items",
                200,
                json!({"items":[{"track":track},{"track":null}]}),
            ),
        ] {
            let req = server
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(req.url().split('?').next().unwrap(), path);
            req.respond(Response::from_string(body.to_string()).with_status_code(status))
                .unwrap();
        }
    });
    let args = Args::parse(
        &crate::catalog::load(),
        &[
            "spotify",
            "library",
            "search",
            "ETE",
            "--type",
            "tracks,playlists",
            "--in-playlists",
        ],
    )
    .unwrap();
    let result = library_search(
        &Api {
            base: &base,
            token: "fixture",
        },
        &args,
    )
    .unwrap();
    assert_eq!(
        result,
        json!({"query":"ETE","hits":[
            {"kind":"track","uri":"spotify:track:demo","label":"Example — A, B"},
            {"kind":"playlist","uri":"spotify:playlist:b","label":"Owned"},
            {"kind":"track","uri":"spotify:track:demo","label":"Example — A, B","where":"Shared"}
        ]})
    );
    worker.join().unwrap()
}
