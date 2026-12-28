use super::*;

fn duration(v: &Value) -> String {
    format_duration(v.as_f64().unwrap_or_default())
}
pub(super) fn format_duration(ms: f64) -> String {
    if !ms.is_finite() || ms <= 0. {
        return "0:00".into();
    }
    let seconds = (ms / 1000.).floor();
    format!(
        "{}:{:02}",
        decimal_string((seconds / 60.).floor()),
        (seconds % 60.) as u8
    )
}
pub(super) fn names(v: &Value, key: &str, separator: &str) -> String {
    items(v, key)
        .iter()
        .map(|x| {
            if x["name"].is_null() {
                String::new()
            } else {
                js_label(&x["name"])
            }
        })
        .collect::<Vec<_>>()
        .join(separator)
}
fn caption(v: &Value) -> String {
    let name = js_field(v, "name");
    if v["artists"].is_array() {
        format!("{name} — {}", names(v, "artists", ", "))
    } else {
        name
    }
}
pub(super) fn optional_label(value: &Value) -> String {
    if js_truthy(value) {
        js_label(value)
    } else {
        String::new()
    }
}
fn owner(v: &Value) -> String {
    ["ownerName", "ownerId"]
        .iter()
        .map(|k| &v[k])
        .find(|value| js_truthy(value))
        .map(js_label)
        .unwrap_or_else(|| "?".into())
}
fn visibility(v: &Value) -> &str {
    if js_truthy(&v["collaborative"]) {
        "collaborative"
    } else if js_truthy(&v["public"]) {
        "public"
    } else {
        "private"
    }
}
fn yes(v: &Value) -> &str {
    if js_truthy(v) { "yes" } else { "no" }
}
fn suffix(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!(" · {s}")
    }
}
// These fields are read only by the text formatter. Preserve them as
// received in JSON, and avoid dereferencing them in URI-only mode.
fn genres(value: &Value, single: bool) -> Result<Option<String>> {
    if let Some(rows) = value.as_array() {
        let shown = if single {
            rows.as_slice()
        } else {
            &rows[..rows.len().min(3)]
        };
        return Ok((!shown.is_empty()).then(|| js_join(shown, ", ")));
    }
    let string = value.as_str().is_some_and(|s| !s.is_empty());
    if !string && !js_truthy(&value["length"]) {
        return Ok(None);
    }
    let (method, args) = if single {
        ("a.genres.join", r#"", ""#)
    } else if string {
        ("a.genres.slice(0, 3).join", r#"", ""#)
    } else {
        ("a.genres.slice", "0, 3")
    };
    Err(Error(
        "UNKNOWN_ERROR",
        format!("{method} is not a function. (In '{method}({args})', '{method}' is undefined)"),
    ))
}

fn list_label(kind: &str, row: &Value) -> Result<String> {
    let extra = match kind {
        "artist" => genres(&row["genres"], false)?
            .map(|s| format!(" · {s}"))
            .unwrap_or_default(),
        "audiobook" => {
            for author in decode::Array::Authors.read(&row["authors"])? {
                decode::required(Some(author), "a.name")?;
            }
            format!(" — {}", names(row, "authors", ", "))
        }
        _ => return Ok(label(kind, row, false)),
    };
    Ok(format!(
        "{}{extra}  {}",
        js_field(row, "name"),
        js_field(row, "uri")
    ))
}

fn label(k: &str, v: &Value, single: bool) -> String {
    let name = js_field(v, "name");
    let uri = js_field(v, "uri");
    let date = optional_label(&v["releaseDate"]);
    let mut label = match k {
        "track" => format!(
            "{}{} · {}",
            caption(v),
            suffix(&optional_label(&v["album"]["name"])),
            duration(&v["durationMs"])
        ),
        "album" if single => format!(
            "{} ({})",
            caption(v),
            if date.is_empty() { "?" } else { &date }
        ),
        "album" => format!("{}{}", caption(v), suffix(&date)),
        "playlist" if !single => format!(
            "{name} — {} (owner: {}, {})",
            v.get("totalItems")
                .map(|x| format!("{} items", js_label(x)))
                .unwrap_or_default(),
            owner(v),
            visibility(v)
        ),
        "show" => format!("{name} — {}", optional_label(&v["publisher"])),
        "episode" | "chapter" => {
            let mut s = format!("{name} · {}", duration(&v["durationMs"]));
            let resume = &v["resumePoint"]["resumePositionMs"];
            if !single && k == "episode" && js_truthy(resume) {
                s += &format!(" (resume {})", duration(resume))
            }
            s
        }
        _ => name,
    };
    label += &format!("  {uri}");
    if single {
        match k {
            "album" => {
                if let Some(n) = v.get("totalTracks") {
                    label += &format!("\nTracks: {}", js_label(n))
                }
            }
            "playlist" => {
                label += &format!(
                    "\nOwner: {}\nPublic: {}  Collaborative: {}",
                    owner(v),
                    yes(&v["public"]),
                    yes(&v["collaborative"])
                );
                for (key, prefix) in [("snapshotId", "Snapshot: "), ("description", "")] {
                    if js_truthy(&v[key]) {
                        label += &format!("\n{prefix}{}", js_label(&v[key]))
                    }
                }
                label += "\n(use: agentio spotify playlist items … for contents)";
            }
            _ => (),
        }
    }
    label
}
pub(super) fn device(v: &Value) -> Result<String> {
    for key in ["name", "type", "id"] {
        check_interpolation(&v[key])?;
    }
    Ok(format!(
        "{} ({}) id={}",
        js_field(v, "name"),
        js_field(v, "type"),
        if v["id"].is_null() {
            "?".to_owned()
        } else {
            js_label(&v["id"])
        }
    ))
}
// A legacy grant can lack scopes. The text view prints the identity
// before reading them, while the JSON view preserves the stored fields.
pub(super) fn account(v: &Value, mut emit: impl FnMut(String)) -> Result<()> {
    for (key, prefix) in [
        ("displayName", "Display name: "),
        ("id", "User ID:      "),
        ("uri", "URI:          "),
        ("url", "URL:          "),
    ] {
        if key != "url" || js_truthy(&v[key]) {
            check_interpolation(&v[key])?;
            emit(format!("{prefix}{}", js_field(v, key)))
        }
    }
    emit(format!("Read-only:    {}", yes(&v["readOnly"])));
    let scopes = decode::required(v.get("scopes"), "credentials.scopes.join")?;
    let scopes = scopes.as_array().ok_or_else(|| Error("UNKNOWN_ERROR",
        r#"credentials.scopes.join is not a function. (In 'credentials.scopes.join(" ")', 'credentials.scopes.join' is undefined)"#.into()
    ))?;
    check_interpolation(&v["scopes"])?;
    emit(format!("Scopes:       {}", js_join(scopes, " ")));
    emit(format!("Authorized:   {}", js_field(v, "authorizedAt")));
    emit(format!(
        "Sign-in expires: {}",
        js_field(v, "signInExpiresAt")
    ));
    Ok(())
}

// Emit each row immediately so a later formatting error retains prior output.
fn lines(
    kind: &str,
    v: &Value,
    offset: f64,
    uris: bool,
    mut write: impl FnMut(String),
) -> Result<()> {
    let mut emit = |line: String, id: Option<String>| {
        if !uris {
            write(line)
        } else if let Some(id) = id {
            write(id)
        }
    };
    // Only some commands filter empty URIs. Lists preserve one line per result.
    let present = |id: &Value| js_truthy(id).then(|| inspect::bun_console(id));
    let uri_line = |row: &Value| {
        row.get("uri")
            .map_or_else(|| "undefined".to_owned(), inspect::bun_console)
    };
    match kind {
        "status" => {
            if v["playing"] == false {
                emit("Nothing playing".into(), None);
                return Ok(());
            }
            let item = &v["item"];
            let uri = item
                .get("uri")
                .filter(|u| !u.is_null())
                .map(js_label)
                .unwrap_or_default();
            let name = if item.is_null() {
                "(unknown)".into()
            } else {
                caption(item)
            };
            let state = if v["isPlaying"] == true {
                "Playing"
            } else {
                "Paused"
            };
            emit(format!("{state}: {name}  {uri}"), present(&item["uri"]));
            if !v["progressMs"].is_null() && item.get("durationMs").is_some() {
                emit(
                    format!(
                        "Progress: {} / {}",
                        duration(&v["progressMs"]),
                        duration(&item["durationMs"])
                    ),
                    None,
                );
            }
            if !uris && v["device"].is_object() {
                emit(format!("Device:   {}", device(&v["device"])?), None)
            }
            emit(
                format!(
                    "Shuffle:  {}   Repeat: {}",
                    if v["shuffleState"] == true {
                        "on"
                    } else {
                        "off"
                    },
                    js_field(v, "repeatState")
                ),
                None,
            );
            let context = &v["context"]["uri"];
            if js_truthy(context) {
                emit(format!("Context:  {}", js_label(context)), None)
            }
        }
        "devices" => {
            if items(v, "devices").is_empty() {
                emit(
                    "No devices. Open Spotify on a phone, desktop, or web player.".into(),
                    None,
                )
            }
            for d in items(v, "devices") {
                if uris {
                    emit(String::new(), present(&d["id"]));
                    continue;
                }
                check_interpolation(&d["volumePercent"])?;
                let mut line = device(d)?;
                if d["isActive"] == true {
                    line += " [active]"
                }
                if !d["volumePercent"].is_null() {
                    line += &format!(" vol={}", js_label(&d["volumePercent"]))
                }
                emit(line, None)
            }
        }
        "queue" => {
            let now = &v["currentlyPlaying"];
            if now.is_object() {
                emit("Now:".into(), None);
                emit(
                    format!("  {}  {}", caption(now), js_field(now, "uri")),
                    present(&now["uri"]),
                );
            }
            emit("Queue:".into(), None);
            for (i, item) in items(v, "queue").iter().enumerate() {
                emit(
                    format!(" {:2}. {}  {}", i + 1, caption(item), js_field(item, "uri")),
                    Some(uri_line(item)),
                )
            }
        }
        "hits" => {
            if items(v, "hits").is_empty() {
                emit("No matches".into(), None)
            }
            for h in items(v, "hits") {
                if uris {
                    emit(String::new(), Some(uri_line(h)));
                    continue;
                }
                check_interpolation(&h["uri"])?;
                let extra = if js_truthy(&h["where"]) {
                    format!(" (in {})", js_field(h, "where"))
                } else {
                    String::new()
                };
                emit(
                    format!(
                        "{}: {}{extra}  {}",
                        text(h, "kind"),
                        text(h, "label"),
                        js_field(h, "uri")
                    ),
                    None,
                )
            }
        }
        _ if v["items"].is_array() => {
            let rows = items(v, "items");
            let total = &v["total"];
            if kind == "entry" {
                if !uris {
                    check_interpolation(total)?;
                }
                let p = &v["playlist"];
                emit(
                    format!(
                        "{} — {} items (owner: {}, {}) {}",
                        js_field(p, "name"),
                        js_label(total),
                        owner(p),
                        visibility(p),
                        js_field(p, "uri")
                    ),
                    None,
                );
            } else if !text(v, "title").is_empty() {
                emit(text(v, "title").into(), None)
            }
            for (i, row) in rows.iter().enumerate() {
                let n = decimal_string(offset + i as f64 + 1.);
                match kind {
                    "saved" | "history" => {
                        let (key, stamp) = if kind == "saved" {
                            ("item", "addedAt")
                        } else {
                            ("track", "playedAt")
                        };
                        let item = &row[key];
                        emit(
                            format!(
                                "{n:>2}. [{}] {}  {}",
                                js_field(row, stamp),
                                caption(item),
                                js_field(item, "uri")
                            ),
                            Some(uri_line(item)),
                        )
                    }
                    "entry" => {
                        let k = if row["track"].is_object() {
                            "track"
                        } else {
                            "episode"
                        };
                        let item = &row[k];
                        let s = if item.is_object() {
                            label(k, item, true)
                        } else {
                            "(unavailable item)".into()
                        };
                        emit(
                            format!(" {n:>2}. {s}"),
                            present(&row["uri"]).or_else(|| present(&item["uri"])),
                        );
                    }
                    _ if uris => emit(String::new(), Some(uri_line(row))),
                    _ => emit(
                        format!("{n:>2}. {}", list_label(kind, row)?),
                        Some(uri_line(row)),
                    ),
                }
            }
            if uris {
                return Ok(());
            }
            check_interpolation(total)?;
            let remaining = provider_number(total) - offset - rows.len() as f64;
            if remaining > 0. {
                let shown = decimal_string(offset + rows.len() as f64);
                emit(
                    format!(
                        "({} more — use --all or --offset {shown})",
                        decimal_string(remaining)
                    ),
                    None,
                )
            }
        }
        _ => {
            emit(label(kind, v, true), present(&v["uri"]));
            if !uris
                && kind == "artist"
                && let Some(s) = genres(&v["genres"], true)?
            {
                emit(format!("Genres: {s}"), None);
            }
        }
    }
    Ok(())
}
pub(super) fn document(a: &Args, doc: &JsonDocument, kind: &str, value: &Value) -> Result<()> {
    if a.has("json") {
        println!("{}", doc.render_part(value, true));
        return Ok(());
    }
    lines(kind, value, offset(a, value), a.has("uris-only"), |line| {
        println!("{}", doc.display(&line))
    })
}

fn offset(a: &Args, v: &Value) -> f64 {
    if a.path.get(1).is_some_and(|s| s == "search") || text(v, "title") == "Followed artists" {
        0.
    } else {
        a.get("offset")
            .and_then(|s| page_number(s, "--offset", true).ok())
            .unwrap_or(0.)
    }
}

#[test]
#[ignore = "uses the pinned Bun source in the Docker development image"]
fn compare_bun() {
    let result = std::process::Command::new("bun")
        .arg("tests/spotify.ts")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let fixtures: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(items(&fixtures, "examples").len(), 28);
    for f in items(&fixtures, "examples") {
        for mode in ["uris", "text"] {
            let mut out = vec![];
            if text(f, "kind") == "account" {
                if mode == "text" {
                    account(&f["data"], |line| out.push(line)).unwrap();
                }
            } else {
                lines(
                    text(f, "kind"),
                    &f["data"],
                    f["offset"].as_f64().unwrap(),
                    mode == "uris",
                    |line| out.push(line),
                )
                .unwrap();
            }
            let actual = out.into_iter().map(|line| line + "\n").collect::<String>();
            assert_eq!(actual, text(f, mode), "{mode} for {f}");
        }
    }
    assert_eq!(items(&fixtures, "mappings").len(), 8);
    for f in items(&fixtures, "mappings") {
        assert_eq!(
            detail(f["raw"].clone(), text(f, "kind")).unwrap(),
            f["expected"],
            "{f}"
        );
    }
    for f in items(&fixtures, "errors") {
        let err = errors::api(
            f["status"].as_u64().unwrap() as u16,
            "GET",
            text(f, "path"),
            &mut ureq::Body::builder().data(text(f, "raw").as_bytes().to_vec()),
            32 * 1024 * 1024,
            None,
        );
        assert_eq!(err.0, text(f, "code"));
        assert_eq!(err.1, text(f, "message"));
    }
}
