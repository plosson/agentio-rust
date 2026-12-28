use super::*;
fn paging(a: &Args) -> Result<(Option<usize>, f64)> {
    let limit = a
        .get("limit")
        .map(|s| page_number(s, "--limit", false))
        .transpose()?;
    let offset = page_number(a.get("offset").unwrap_or("0"), "--offset", true)?;
    Ok((limit.map(|n| n as usize), offset))
}
const ALL_ITEMS_CAP: usize = 10_000;
fn pages(
    api: &Api,
    a: &Args,
    path: &str,
    k: &str,
    all: bool,
    doc: &mut JsonDocument,
) -> Result<(Vec<Value>, Value)> {
    let max = if k == "entry" { 100 } else { 50 };
    let range = if path.starts_with("/me/top/") {
        let raw = a.get("range").unwrap_or("medium");
        let normalized = raw.to_lowercase();
        let range = normalized.strip_suffix("_term").unwrap_or(&normalized);
        if !matches!(range, "short" | "medium" | "long") {
            return Err(invalid(format!(
                "Unknown range: {raw}\nSuggestion: Use short, medium, or long"
            )));
        }
        Some(format!("{range}_term"))
    } else {
        None
    };
    let (requested, mut offset) = if all { (None, 0.) } else { paging(a)? };
    let limit = if all || a.has("all") {
        ALL_ITEMS_CAP
    } else {
        requested.unwrap_or(max)
    };
    let mut rows = vec![];
    let mut total = Value::Null;
    let following = path == "/me/following";
    let mut after: Option<String> = None;
    let mut capped = false;
    while rows.len() < limit {
        let n = max.min(limit - rows.len());
        let mut params = vec![("limit", n.to_string())];
        if following {
            params.insert(0, ("type", "artist".into()));
            if let Some(after) = &after {
                params.push(("after", after.clone()))
            }
        } else {
            params.push(("offset", decimal_string(offset)))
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
        if let Some(range) = &range {
            params.insert(0, ("time_range", range.clone()))
        }
        let url = query(path, &params);
        let response = doc.take_projected(api.document(&url)?);
        let v = if following {
            &response["artists"]
        } else {
            &response
        };
        let entries = if following {
            decode::Array::Following
        } else {
            decode::Array::Page
        }
        .read(&v["items"])?;
        if !following && !v["total"].is_null() {
            total = v["total"].clone();
        }
        for item in entries {
            let row = match (k, path) {
                ("entry", _) => {
                    decode::required(Some(item), "raw.track")?;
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
                    if js_truthy(t) {
                        row[kind] = decode::catalog(Some(t), kind)?;
                    }
                    if let Some(uri) = t.get("uri") {
                        row["uri"] = uri.clone()
                    }
                    row
                }
                ("track", _) if path.starts_with("/albums/") => {
                    // Album tracks are spread into a new object without the album field.
                    let empty = json!({});
                    let mut track =
                        decode::catalog(Some(if item.is_null() { &empty } else { item }), "track")?;
                    if let Some(fields) = track.as_object_mut() {
                        fields.shift_remove("album");
                    }
                    track
                }
                (_, "/me/tracks") => {
                    decode::required(Some(item), "raw.added_at")?;
                    let mut row = json!({});
                    if let Some(at) = item.get("added_at") {
                        row["addedAt"] = at.clone();
                    }
                    row["item"] = decode::catalog(item.get("track"), "track")?;
                    row
                }
                (_, "/me/albums" | "/me/shows" | "/me/episodes" | "/me/audiobooks") => {
                    decode::required(Some(item), "raw.added_at")?;
                    let nested = item.get(k);
                    let value = if k == "audiobook" && item[k].is_null() {
                        Some(item)
                    } else {
                        nested
                    };
                    decode::catalog(value, k)?
                }
                _ => decode::catalog(Some(item), k)?,
            };
            rows.push(row);
        }
        offset += entries.len() as f64;
        if entries.is_empty() {
            break;
        }
        if following {
            let cursor = &v["cursors"]["after"];
            if !js_truthy(cursor) {
                break;
            }
            // The cursor is opaque and can repeat. Every nonempty page
            // advances the item count, bounded even for an explicit --limit.
            if rows.len() >= ALL_ITEMS_CAP {
                capped = true;
                break;
            }
            // Bun converts the cursor only when building the next request.
            if rows.len() >= limit {
                break;
            }
            check_interpolation(cursor)?;
            let raw = js_label(cursor);
            after = Some(doc.display(&raw))
        } else if entries.len() < n || rows.len() >= limit {
            break;
        } else if js_truthy(&total) {
            check_interpolation(&total)?;
            if offset >= provider_number(&total) {
                break;
            }
        }
    }
    if capped || ((all || a.has("all")) && rows.len() >= ALL_ITEMS_CAP) {
        eprintln!("Warning: --all stopped at {ALL_ITEMS_CAP} items")
    }
    if following {
        total = rows.len().min(limit).into()
    } else if !js_truthy(&total) {
        total = rows.len().into()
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
        (format!("/{group}s/{}/{child}", path_id(&id)?), title.into())
    };
    let mut doc = JsonDocument::from(Value::Null);
    let (rows, total) = pages(api, a, &path, child.trim_end_matches('s'), false, &mut doc)?;
    output::document(
        a,
        &doc,
        child.trim_end_matches('s'),
        &json!({"title":title,"total":total,"items":rows}),
    )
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
    if offset + left as f64 > 1000. {
        return Err(invalid(
            "Spotify search offset + limit cannot exceed 1000\nSuggestion: Use a smaller --offset or --limit",
        ));
    }
    let mut doc = JsonDocument::from(Value::Null);
    let mut collected = std::collections::HashMap::<&str, Vec<Value>>::new();
    while left > 0 {
        let n = left.min(10);
        let mut params = vec![
            ("q", q.into()),
            ("type", types.join(",")),
            ("limit", n.to_string()),
            ("offset", decimal_string(offset)),
        ];
        if let Some(m) = a.get("market").filter(|s| !s.is_empty()) {
            params.push(("market", m.into()))
        }
        let v = doc.take_projected(api.document(&query("/search", &params))?);
        let mut got = 0;
        for &k in &types {
            let rows = decode::Array::Search.read(&v[format!("{k}s")]["items"])?;
            got = got.max(rows.len());
            let group = collected.entry(k).or_default();
            for row in rows {
                group.push(if valid_type(k) && k != "chapter" {
                    decode::catalog(Some(row), k)?
                } else {
                    row.clone()
                });
            }
        }
        if got < n {
            break;
        }
        offset += n as f64;
        left -= n
    }
    let groups = types
        .iter()
        .map(|k| json!({"type":k,"items":collected[k]}))
        .collect::<Vec<_>>();
    if a.has("json") {
        println!(
            "{}",
            doc.render_part(&json!({"query":q,"results":groups}), true)
        )
    } else {
        for mut g in groups {
            let k = text(&g, "type").to_owned();
            if !valid_type(&k) || k == "chapter" {
                continue;
            }
            g["title"] = format!("{}{}s", k[..1].to_uppercase(), &k[1..]).into();
            g["total"] = items(&g, "items").len().into();
            output::document(a, &doc, &k, &g)?
        }
    }
    Ok(())
}
fn playlist_metadata(api: &Api, doc: &mut JsonDocument, path: &str) -> Result<Value> {
    let value = doc.take_projected(api.document(path)?);
    decode::catalog(Some(&value), "playlist")
}

fn playlist_id(api: &Api, doc: &mut JsonDocument, input: &str) -> Result<Value> {
    let structured = |value: &str| {
        ["spotify:", "http://", "https://"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
    };
    let name = input.trim_matches(js_space);
    let bare = bare_id(name);
    let stub =
        |kind: &str, id: &str| json!({"id":id,"name":id,"uri":format!("spotify:{kind}:{id}")});
    if structured(input) || bare {
        let (kind, id) = reference(input, &["playlist"])?;
        match playlist_metadata(api, doc, &format!("/playlists/{}", path_id(&id)?)) {
            Ok(v) => return Ok(v),
            Err(_) if structured(input) => return Ok(stub(&kind, &id)),
            Err(_) => (),
        }
    }
    let (rows, _) = pages(
        api,
        &Args::default(),
        "/me/playlists",
        "playlist",
        true,
        doc,
    )?;
    // Bun retries structured identifiers after trimming during the name
    // lookup. A malformed reference can still be an actual playlist name.
    if (bare || structured(name))
        && let Ok((kind, id)) = reference(name, &["playlist"])
    {
        return Ok(rows
            .into_iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| stub(&kind, &id)));
    }
    let matches = matching_names(&rows, name)?;
    match matches.len() {
        0 => Err(invalid(format!(
            "No playlist matches \"{name}\"\nSuggestion: Run: agentio spotify playlist list"
        ))),
        1 => Ok(matches[0].clone()),
        _ => {
            for playlist in &matches {
                check_interpolation(&playlist["uri"])?;
            }
            let list = matches
                .iter()
                .map(|p| format!("  {}  {}", js_field(p, "name"), js_field(p, "uri")))
                .collect::<Vec<_>>()
                .join("\n");
            let list = doc.display(&list);
            Err(invalid(format!(
                "Several playlists match \"{name}\":\n{list}\nSuggestion: Pass the playlist URI or ID to disambiguate"
            )))
        }
    }
}
// Spotify normally returns one boolean per URI. Bun spreads the response
// into a single list across batches, then checks each element for truthiness.
// Read raw array elements so nested objects and overflowing numbers do not
// need to round-trip through a JSON output formatter.
fn membership(raw: &str, remaining: usize) -> serde_json::Result<Value> {
    use serde::de::{Deserializer, SeqAccess, Visitor};
    use serde_json::value::RawValue;

    struct Flags(usize);
    impl<'de> Visitor<'de> for Flags {
        type Value = Value;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of Spotify membership flags")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> std::result::Result<Value, S::Error> {
            let mut flags = Vec::new();
            while let Some(item) = seq.next_element::<&RawValue>()? {
                if flags.len() < self.0 {
                    let truthy = match item.get() {
                        "null" | "false" | "\"\"" => false,
                        "true" => true,
                        number if matches!(number.as_bytes()[0], b'-' | b'0'..=b'9') => {
                            number.parse::<f64>().is_ok_and(|n| n != 0.)
                        }
                        _ => true,
                    };
                    flags.push(Value::Bool(truthy));
                }
            }
            Ok(Value::Array(flags))
        }
    }

    if raw
        .trim_start_matches([' ', '\t', '\r', '\n'])
        .starts_with('[')
    {
        let mut decoder = serde_json::Deserializer::from_str(raw);
        let flags = decoder.deserialize_seq(Flags(remaining))?;
        decoder.end()?;
        return Ok(flags);
    }
    // A string is also iterable, one entry per Unicode code point.
    let other: &RawValue = serde_json::from_str(raw)?;
    match other.get() {
        "null" => Ok(Value::Null),
        text if text.starts_with('"') => JsonDocument::for_display(text),
        _ => Ok(Value::Bool(false)), // non-iterable
    }
}

fn library_change(api: &Api, op: &str, uris: &[String]) -> Result<()> {
    let mut flags = Vec::new();
    for chunk in uris.chunks(40) {
        let params = [("uris", chunk.join(","))];
        if op == "contains" {
            let path = query("/me/library/contains", &params);
            let remaining = uris.len() - flags.len();
            let reply = api.send("GET", &path, None, |_, raw| membership(raw, remaining))?;
            match Api::nonempty("GET", &path, reply)? {
                Value::Array(a) => flags.extend(a.iter().map(js_truthy)),
                Value::String(s) => flags.extend(s.chars().take(remaining).map(|_| true)),
                _ => {
                    return Err(Error(
                        "UNKNOWN_ERROR",
                        "Spread syntax requires ...iterable[Symbol.iterator] to be a function"
                            .into(),
                    ));
                }
            }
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
fn library_page(api: &Api, a: &Args, k: &str, all: bool, doc: &mut JsonDocument) -> Result<Value> {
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
    let (rows, total) = pages(api, a, &path, k.trim_end_matches('s'), all, doc)?;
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
            let mut doc = JsonDocument::from(Value::Null);
            let result = library_page(api, a, kind, false, &mut doc)?;
            output::document(a, &doc, view, &result)?
        }
        "search" => {
            let doc = library_search(api, a)?;
            output::document(a, &doc, "hits", &doc.value)?
        }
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
// Math.round breaks ties towards positive infinity, including negative lengths.
fn m3u_seconds(ms: &Value) -> String {
    let seconds = provider_number(ms) / 1000.;
    let rounded = if seconds.fract() == -0.5 {
        seconds.ceil()
    } else {
        seconds.round()
    };
    decimal_string(rounded)
}

fn csv_name<'a>(value: &'a Value, expression: &str) -> Result<&'a str> {
    value.as_str().ok_or_else(|| Error("UNKNOWN_ERROR",format!(
        r#"{expression}.replace is not a function. (In '{expression}.replace(/"/g, '""')', '{expression}.replace' is undefined)"#
    )))
}

fn artist_names(row: &Value, separator: &str) -> Result<String> {
    for artist in items(row, "artists") {
        check_interpolation(&artist["name"])?;
    }
    Ok(output::names(row, "artists", separator))
}

fn export(doc: &JsonDocument, pl: &Value, rows: &[Value], fmt: &str) -> Result<()> {
    match fmt {
        "json" => {
            println!(
                "{}",
                doc.render_part(&json!({"playlist":pl,"items":rows}), true)
            );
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
        // CSV joins artists before interpolating the row. M3U converts the
        // duration first and prints the URI as a separate console argument.
        if fmt == "csv" {
            let artists = artist_names(t, "; ")?;
            let uri = interpolate_field(t, "uri")?;
            let name = csv_name(decode::required(t.get("name"), "t.name.replace")?, "t.name")?;
            let album = &t["album"]["name"];
            let album = if js_truthy(album) {
                csv_name(album, r#"(t.album?.name || "")"#)?
            } else {
                ""
            };
            let ms = interpolate_field(t, "durationMs")?;
            println!(
                "{}",
                doc.display(&format!(
                    "\"{uri}\",\"{}\",\"{}\",\"{}\",{ms}",
                    name.replace('"', "\"\""),
                    artists.replace('"', "\"\""),
                    album.replace('"', "\"\"")
                ))
            )
        } else {
            check_interpolation(&t["durationMs"])?;
            let seconds = m3u_seconds(&t["durationMs"]);
            let artists = artist_names(t, ", ")?;
            let name = interpolate_field(t, "name")?;
            let uri = output::uri_line(t);
            println!(
                "{}",
                doc.display(&format!("#EXTINF:{seconds},{artists} - {name}\n{uri}"))
            )
        }
    }
    Ok(())
}
// Owner IDs come from separate JSON responses. Only primitives can be
// strictly equal, and an omitted field is distinct from an explicit null.
fn owned_by(playlist: &Value, me: &Value) -> bool {
    let owner = playlist.get("ownerId");
    match (owner, me.get("id")) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
        (Some(Value::Object(_) | Value::Array(_)), _) => false,
        (a, b) => a == b,
    }
}

// A receipt can contain an opaque snapshot for the next removal batch.
// Serialize each body once, restoring provider strings before sending it.
fn playlist_write(
    api: &Api,
    doc: &mut JsonDocument,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<Value> {
    let bytes = doc.render_part(body, false);
    let response = api.projected(method, path, Some(&bytes))?;
    Ok(doc.take_projected(response))
}

// Convert a resolved ID only when the operation needs a path. Unfollow
// uses the URI instead, and a declined replacement never uses either.
pub(super) fn playlist_path(doc: &JsonDocument, playlist: &Value) -> Result<String> {
    check_interpolation(&playlist["id"])?;
    let id = js_field(playlist, "id");
    let id = path_id(&id).map_err(|Error(code, msg)| Error(code, doc.display(&msg)))?;
    Ok(format!("/playlists/{id}"))
}

pub(super) fn playlist(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = a.path[2].as_str();
    let mut doc = JsonDocument::from(Value::Null);
    if matches!(op, "list" | "find") {
        let me = if op == "list" {
            paging(a)?;
            doc.take_projected(api.owner()?)
        } else {
            eprintln!("Fetching playlists…");
            Value::Null
        };
        let (mut rows, total) = pages(api, a, "/me/playlists", "playlist", op == "find", &mut doc)?;
        if op == "find" {
            let needle = fold(a.arg(0)?);
            let mut found = Vec::new();
            for p in rows {
                if playlist_matches(&doc, &p, &needle)? {
                    found.push(p)
                }
            }
            rows = found;
        } else {
            rows.retain(|p| {
                (!a.has("owned") || owned_by(p, &me))
                    && (!a.has("collaborative") || js_truthy(&p["collaborative"]))
            });
        }
        let title = if op == "list" {
            "Playlists".to_owned()
        } else {
            format!("Playlists matching \"{}\"", a.arg(0)?)
        };
        return output::document(
            a,
            &doc,
            "playlist",
            &json!({"title":title,"total":if op=="list"{total}else{rows.len().into()},"items":rows}),
        );
    }
    if !matches!(op, "items" | "get" | "export" | "cover") {
        writable(ctx)?
    }
    if op == "create" {
        let body = json!({
            "name":a.arg(0)?,
            "description":a.get("description").unwrap_or(""),
            "public":a.has("public")&&!a.has("collaborative"),
            "collaborative":a.has("collaborative")
        });
        let v = playlist_write(api, &mut doc, "POST", "/me/playlists", &body)?;
        check_interpolation(&v["name"])?;
        check_interpolation(&v["uri"])?;
        println!(
            "Created {}  {}",
            doc.display(&js_field(&v, "name")),
            doc.display(&js_field(&v, "uri"))
        );
        return Ok(());
    }
    let pl = playlist_id(api, &mut doc, a.arg(0)?)?;
    let mut list = if matches!(op, "add" | "replace" | "remove") {
        uris(&a.pos[1..], &["track", "episode"])?
            .into_iter()
            .map(|s| doc.input_string(s))
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    if matches!(op, "replace" | "delete") && !a.has("yes") {
        check_interpolation(&pl["name"])?;
        let name = doc.display(&js_field(&pl, "name"));
        let question = if op == "replace" {
            format!(
                "Replace all items in \"{name}\" with {} URI(s)?",
                list.len()
            )
        } else {
            format!("Unfollow playlist \"{name}\"? (Spotify cannot truly delete playlists)")
        };
        // Reading the URI list drained stdin. Bun prints the prompt, then
        // exits without an answer. Never reuse playlist data as consent.
        if op == "replace" && a.pos[1..] == ["-"] {
            eprint!("{question} (y/n): ");
            return Ok(());
        }
        if !crate::cli::confirm(&question)? {
            eprintln!("Cancelled");
            return Ok(());
        }
    }
    match op {
        "get" => {
            let path = playlist_path(&doc, &pl)?;
            let full = playlist_metadata(api, &mut doc, &path)?;
            output::document(a, &doc, "playlist", &full)?
        }
        "items" | "export" => {
            let path = playlist_path(&doc, &pl)?;
            let entries = format!("{path}/items");
            let (rows, total) = pages(api, a, &entries, "entry", op == "export", &mut doc)?;
            if op == "export" {
                return export(
                    &doc,
                    &pl,
                    &rows,
                    &a.get("format").unwrap_or("json").to_lowercase(),
                );
            }
            let pl = playlist_metadata(api, &mut doc, &path).unwrap_or(pl);
            output::document(
                a,
                &doc,
                "entry",
                &json!({"playlist":pl,"total":total,"items":rows}),
            )?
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
            let path = playlist_path(&doc, &pl)?;
            playlist_write(api, &mut doc, "PUT", &path, &body)?;
            check_interpolation(&pl["uri"])?;
            println!("Updated {}", doc.display(&js_field(&pl, "uri")))
        }
        "delete" => {
            // Array.join uses empty fields for null and undefined, even
            // though the confirmation prints the original value.
            check_interpolation(&pl["uri"])?;
            let uri = doc.display(&js_field(&pl, "uri"));
            let target = if pl["uri"].is_null() {
                String::new()
            } else {
                uri.clone()
            };
            library_change(api, "remove", &[target])?;
            println!(
                "Unfollowed {uri} (Spotify has no real delete — the playlist was removed from your library)"
            )
        }
        "cover" => return cover::run(ctx, api, &doc, &pl),
        "reorder" => {
            let mut body = json!({
                "range_start": wire_integer(page_number(a.get("from").unwrap_or(""),"--from",false)? - 1.),
                "insert_before": wire_integer(page_number(a.get("to").unwrap_or(""),"--to",false)? - 1.),
                "range_length": wire_integer(page_number(a.get("count").unwrap_or("1"),"--count",false)?),
            });
            if let Some(s) = a.get("snapshot").filter(|s| !s.is_empty()) {
                body["snapshot_id"] = s.into()
            }
            let entries = format!("{}/items", playlist_path(&doc, &pl)?);
            let v = playlist_write(api, &mut doc, "PUT", &entries, &body)?;
            check_interpolation(&v["snapshot_id"])?;
            println!(
                "Reordered. snapshot_id={}",
                doc.display(&js_field(&v, "snapshot_id"))
            )
        }
        "add" | "replace" | "remove" | "dedupe" => {
            let items_path = |doc: &JsonDocument| {
                playlist_path(doc, &pl).map(|path| format!("{path}/items"))
            };
            if op == "dedupe" || a.has("skip-duplicates") {
                let entries = items_path(&doc)?;
                let (rows, _) = pages(api, a, &entries, "entry", true, &mut doc)?;
                let mut seen = HashSet::new();
                let mut numbers = HashSet::new();
                // JavaScript Set compares primitives by type and value. Each
                // JSON object or array is a distinct reference, even if equal.
                for row in &rows {
                    let uri = &row["uri"];
                    if !js_truthy(uri) || uri.is_array() || uri.is_object() {
                        continue;
                    }
                    // JSON.parse represents all numbers as doubles. Both
                    // signs of zero were already excluded as falsy above.
                    let first = match uri.as_f64() {
                        Some(n) => numbers.insert(n.to_bits()),
                        None => seen.insert(uri),
                    };
                    if !first && op == "dedupe" {
                        list.push(uri.clone());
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
                            println!("{}", doc.display(&js_label(&u)))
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
            let mut snapshot = a.get("snapshot").map(Value::from);
            let mut position = a
                .get("position")
                .map(|s| page_number(s, "--position", false).map(|n| n - 1.))
                .transpose()?;
            let entries = items_path(&doc)?;
            for (i, chunk) in list.chunks(100).enumerate() {
                let (method, body) = if matches!(op, "remove" | "dedupe") {
                    let mut b =
                        json!({"tracks":chunk.iter().map(|s|json!({"uri":s})).collect::<Vec<_>>()});
                    if let Some(value) = snapshot.as_ref().filter(|v| js_truthy(v)) {
                        b["snapshot_id"] = value.clone()
                    }
                    ("DELETE", b)
                } else {
                    let mut b = json!({"uris":chunk});
                    if let Some(n) = &mut position {
                        b["position"] = wire_integer(*n);
                        *n += chunk.len() as f64;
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
                let response = playlist_write(api, &mut doc, method, &entries, &body)?;
                snapshot = response.get("snapshot_id").cloned();
                // Only the initial replacement PUT defaults a nullish snapshot
                // to an empty string. Subsequent batches are ordinary additions.
                if method == "PUT" && snapshot.as_ref().is_none_or(Value::is_null) {
                    snapshot = Some(Value::from(""));
                }
            }
            // Intermediate snapshots travel as JSON. Only the final receipt
            // needs to support JavaScript string interpolation.
            let snapshot = if let Some(value) = snapshot {
                check_interpolation(&value)?;
                js_label(&value)
            } else {
                "undefined".into()
            };
            let snapshot = doc.display(&snapshot);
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

fn playlist_matches(doc: &JsonDocument, row: &Value, needle: &str) -> Result<bool> {
    Ok(doc.for_matching(folded_name(row)?).contains(needle)
        || (js_truthy(&row["description"])
            && doc
                .for_matching(fold_field(&row["description"])?)
                .contains(needle)))
}

fn library_search(api: &Api, a: &Args) -> Result<JsonDocument> {
    let mut doc = JsonDocument::from(Value::Null);
    let needle = fold(a.arg(0)?);
    let mut hits = vec![];
    let mut collect = |doc: &JsonDocument, x: &Value, k: &str, pl: Option<&Value>| -> Result<()> {
        let name = js_field(x, "name");
        let (matches, label) = if matches!(k, "track" | "album") {
            check_interpolation(&x["name"])?;
            let mut blob = format!("{name} {}", artist_names(x, " ")?);
            if k == "track" {
                blob.push(' ');
                check_interpolation(&x["album"]["name"])?;
                blob += &output::optional_label(&x["album"]["name"])
            }
            (
                doc.for_matching(fold(&blob)).contains(&needle),
                format!("{name} — {}", output::names(x, "artists", ", ")),
            )
        } else if k == "playlist" {
            (playlist_matches(doc, x, &needle)?, name)
        } else {
            (doc.for_matching(folded_name(x)?).contains(&needle), name)
        };
        if matches {
            let mut h = json!({"kind":k});
            if let Some(uri) = x.get("uri") {
                h["uri"] = uri.clone()
            }
            h["label"] = label.into();
            if let Some(name) = pl.and_then(|p| p.get("name")) {
                h["where"] = name.clone()
            }
            hits.push(h)
        }
        Ok(())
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
        let v = library_page(api, a, k, true, &mut doc)?;
        if types.contains(k) {
            for row in items(&v, "items") {
                collect(
                    &doc,
                    row.get("item").unwrap_or(row),
                    k.trim_end_matches('s'),
                    None,
                )?
            }
        }
        if nested {
            let me = doc.take_projected(api.owner()?);
            for p in items(&v, "items")
                .iter()
                .filter(|p| js_truthy(&p["collaborative"]) || owned_by(p, &me))
            {
                check_interpolation(&p["name"])?;
                eprintln!("Searching playlist {}…", doc.display(&js_field(p, "name")));
                if !can_interpolate(&p["id"]) {
                    continue;
                }
                let id = js_field(p, "id");
                let Ok(id) = path_id(&id) else {
                    continue;
                };
                let path = format!("/playlists/{id}/items");
                let Ok((rows, _)) = pages(api, a, &path, "entry", true, &mut doc) else {
                    continue;
                };
                for row in rows {
                    // Bun catches failures per playlist. Keep earlier hits and
                    // resume with the next playlist after a bad track label.
                    if row["track"].is_object()
                        && collect(&doc, &row["track"], "track", Some(p)).is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
    doc.value = json!({"query":a.arg(0)?,"hits":hits});
    Ok(doc)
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
            agent: services::http_agent(None),
            base: &base,
            token: "fixture".into(),
            json_errors: false,
        },
        &args,
    )
    .unwrap();
    assert_eq!(
        result.value,
        json!({"query":"ETE","hits":[
            {"kind":"track","uri":"spotify:track:demo","label":"Example — A, B"},
            {"kind":"playlist","uri":"spotify:playlist:b","label":"Owned"},
            {"kind":"track","uri":"spotify:track:demo","label":"Example — A, B","where":"Shared"}
        ]})
    );
    worker.join().unwrap()
}
