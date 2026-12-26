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
fn label(k: &str, v: &Value, single: bool) -> String {
    let name = js_field(v, "name");
    let uri = js_field(v, "uri");
    let genres = items(v, "genres");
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
        "artist" if !single => format!(
            "{name}{}",
            suffix(&js_join(&genres[..genres.len().min(3)], ", "))
        ),
        "playlist" if !single => format!(
            "{name} — {} (owner: {}, {})",
            v.get("totalItems")
                .map(|x| format!("{} items", js_label(x)))
                .unwrap_or_default(),
            owner(v),
            visibility(v)
        ),
        "show" => format!("{name} — {}", optional_label(&v["publisher"])),
        "audiobook" if !single => format!("{name} — {}", names(v, "authors", ", ")),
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
            "artist" if !genres.is_empty() => {
                label += &format!("\nGenres: {}", js_join(genres, ", "))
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
pub(super) fn device(v: &Value) -> String {
    format!(
        "{} ({}) id={}",
        js_field(v, "name"),
        js_field(v, "type"),
        if v["id"].is_null() {
            "?".to_owned()
        } else {
            js_label(&v["id"])
        }
    )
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
            emit(format!("{prefix}{}", js_field(v, key)))
        }
    }
    emit(format!("Read-only:    {}", yes(&v["readOnly"])));
    let scopes = decode::required(v.get("scopes"), "credentials.scopes.join")?;
    let scopes = scopes.as_array().ok_or_else(|| Error("UNKNOWN_ERROR",
        r#"credentials.scopes.join is not a function. (In 'credentials.scopes.join(" ")', 'credentials.scopes.join' is undefined)"#.into()
    ))?;
    emit(format!("Scopes:       {}", js_join(scopes, " ")));
    emit(format!("Authorized:   {}", js_field(v, "authorizedAt")));
    emit(format!(
        "Sign-in expires: {}",
        js_field(v, "signInExpiresAt")
    ));
    Ok(())
}

fn lines(kind: &str, v: &Value, offset: f64, uris: bool) -> Vec<String> {
    let mut out = vec![];
    let mut emit = |line: String, id: Option<String>| {
        if !uris {
            out.push(line)
        } else if let Some(id) = id {
            out.push(id)
        }
    };
    // Only some commands filter empty URIs. Lists preserve one line per result.
    let present = |id: &Value| js_truthy(id).then(|| js_label(id));
    match kind {
        "status" => {
            if v["playing"] == false {
                emit("Nothing playing".into(), None);
                return out;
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
            if v["device"].is_object() {
                emit(format!("Device:   {}", device(&v["device"])), None)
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
                let mut line = device(d);
                if d["isActive"] == true {
                    line += " [active]"
                }
                if !d["volumePercent"].is_null() {
                    line += &format!(" vol={}", js_label(&d["volumePercent"]))
                }
                emit(line, present(&d["id"]))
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
                    Some(js_field(item, "uri")),
                )
            }
        }
        "hits" => {
            if items(v, "hits").is_empty() {
                emit("No matches".into(), None)
            }
            for h in items(v, "hits") {
                let location = text(h, "where");
                let extra = if location.is_empty() {
                    String::new()
                } else {
                    format!(" (in {location})")
                };
                emit(
                    format!(
                        "{}: {}{extra}  {}",
                        text(h, "kind"),
                        text(h, "label"),
                        js_field(h, "uri")
                    ),
                    Some(js_field(h, "uri")),
                )
            }
        }
        _ if v["items"].is_array() => {
            let rows = items(v, "items");
            let total = &v["total"];
            if kind == "entry" {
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
                            Some(js_field(item, "uri")),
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
                    _ => emit(
                        format!("{n:>2}. {}", label(kind, row, false)),
                        Some(js_field(row, "uri")),
                    ),
                }
            }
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
        _ => emit(label(kind, v, true), present(&v["uri"])),
    }
    out
}
pub(super) fn render(a: &Args, kind: &str, v: &Value) {
    if a.has("json") {
        println!("{}", js_json(v, true));
        return;
    }
    let offset =
        if a.path.get(1).is_some_and(|s| s == "search") || text(v, "title") == "Followed artists" {
            0.
        } else {
            a.get("offset")
                .and_then(|s| page_number(s, "--offset", true).ok())
                .unwrap_or(0.)
        };
    for line in lines(kind, v, offset, a.has("uris-only")) {
        println!("{line}")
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
            let out = if text(f, "kind") == "account" {
                let mut out = vec![];
                if mode == "text" {
                    account(&f["data"], |line| out.push(line)).unwrap();
                }
                out
            } else {
                lines(
                    text(f, "kind"),
                    &f["data"],
                    f["offset"].as_f64().unwrap(),
                    mode == "uris",
                )
            };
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
            text(f, "raw"),
        );
        assert_eq!(err.0, text(f, "code"));
        assert_eq!(err.1, text(f, "message"));
    }
}
