use super::*;

fn duration(v: &Value) -> String {
    let seconds = v.as_u64().unwrap_or(0) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}
fn names(v: &Value, key: &str) -> String {
    items(v, key)
        .iter()
        .map(|x| text(x, "name"))
        .collect::<Vec<_>>()
        .join(", ")
}
fn caption(v: &Value) -> String {
    let name = text(v, "name");
    if v["artists"].is_array() {
        format!("{name} — {}", names(v, "artists"))
    } else {
        name.into()
    }
}
fn owner(v: &Value) -> &str {
    ["ownerName", "ownerId"]
        .iter()
        .map(|k| text(v, k))
        .find(|x| !x.is_empty())
        .unwrap_or("?")
}
fn visibility(v: &Value) -> &str {
    if v["collaborative"] == true {
        "collaborative"
    } else if v["public"] == true {
        "public"
    } else {
        "private"
    }
}
fn yes(v: &Value) -> &str {
    if v == true { "yes" } else { "no" }
}
fn suffix(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!(" · {s}")
    }
}
fn label(k: &str, v: &Value, single: bool) -> String {
    let name = text(v, "name");
    let uri = text(v, "uri");
    let genres = items(v, "genres")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    let date = text(v, "releaseDate");
    let mut label = match k {
        "track" => format!(
            "{}{} · {}",
            caption(v),
            suffix(text(&v["album"], "name")),
            duration(&v["durationMs"])
        ),
        "album" if single => format!(
            "{} ({})",
            caption(v),
            if date.is_empty() { "?" } else { date }
        ),
        "album" => format!("{}{}", caption(v), suffix(date)),
        "artist" if !single => format!(
            "{name}{}",
            suffix(&genres[..genres.len().min(3)].join(", "))
        ),
        "playlist" if !single => format!(
            "{name} — {} (owner: {}, {})",
            v.get("totalItems")
                .map(|x| format!("{x} items"))
                .unwrap_or_default(),
            owner(v),
            visibility(v)
        ),
        "show" => format!("{name} — {}", text(v, "publisher")),
        "audiobook" if !single => format!("{name} — {}", names(v, "authors")),
        "episode" | "chapter" => {
            let mut s = format!("{name} · {}", duration(&v["durationMs"]));
            let resume = &v["resumePoint"]["resumePositionMs"];
            if !single && resume.as_u64().unwrap_or(0) > 0 {
                s += &format!(" (resume {})", duration(resume))
            }
            s
        }
        _ => name.into(),
    };
    label += &format!("  {uri}");
    if single {
        match k {
            "album" => {
                if let Some(n) = v.get("totalTracks") {
                    label += &format!("\nTracks: {n}")
                }
            }
            "artist" if !genres.is_empty() => label += &format!("\nGenres: {}", genres.join(", ")),
            "playlist" => {
                label += &format!(
                    "\nOwner: {}\nPublic: {}  Collaborative: {}",
                    owner(v),
                    yes(&v["public"]),
                    yes(&v["collaborative"])
                );
                for (key, prefix) in [("snapshotId", "Snapshot: "), ("description", "")] {
                    if !text(v, key).is_empty() {
                        label += &format!("\n{prefix}{}", text(v, key))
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
        v["id"].as_str().unwrap_or("?")
    )
}
fn lines(kind: &str, v: &Value, offset: usize, uris: bool) -> Vec<String> {
    let mut out = vec![];
    let mut emit = |line: String, id: &str| {
        if !uris {
            out.push(line)
        } else if !id.is_empty() {
            out.push(id.into())
        }
    };
    match kind {
        "account" => {
            for (key, prefix) in [
                ("displayName", "Display name: "),
                ("id", "User ID:      "),
                ("uri", "URI:          "),
                ("url", "URL:          "),
            ] {
                if key != "url" || !text(v, key).is_empty() {
                    emit(format!("{prefix}{}", text(v, key)), "")
                }
            }
            emit(format!("Read-only:    {}", yes(&v["readOnly"])), "");
            emit(
                format!(
                    "Scopes:       {}",
                    items(v, "scopes")
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
                "",
            );
            emit(format!("Authorized:   {}", text(v, "authorizedAt")), "");
            emit(
                format!("Sign-in expires: {}", text(v, "signInExpiresAt")),
                "",
            );
        }
        "status" => {
            if v["playing"] == false {
                emit("Nothing playing".into(), "");
                return out;
            }
            let item = &v["item"];
            let uri = text(item, "uri");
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
            emit(format!("{state}: {name}  {uri}"), uri);
            if !v["progressMs"].is_null() && item.get("durationMs").is_some() {
                emit(
                    format!(
                        "Progress: {} / {}",
                        duration(&v["progressMs"]),
                        duration(&item["durationMs"])
                    ),
                    "",
                );
            }
            if v["device"].is_object() {
                emit(format!("Device:   {}", device(&v["device"])), "")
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
                "",
            );
            let context = text(&v["context"], "uri");
            if !context.is_empty() {
                emit(format!("Context:  {context}"), "")
            }
        }
        "devices" => {
            if items(v, "devices").is_empty() {
                emit(
                    "No devices. Open Spotify on a phone, desktop, or web player.".into(),
                    "",
                )
            }
            for d in items(v, "devices") {
                let mut line = device(d);
                if d["isActive"] == true {
                    line += " [active]"
                }
                if !d["volumePercent"].is_null() {
                    line += &format!(" vol={}", d["volumePercent"])
                }
                emit(line, text(d, "id"))
            }
        }
        "queue" => {
            let now = &v["currentlyPlaying"];
            if now.is_object() {
                emit("Now:".into(), "");
                emit(
                    format!("  {}  {}", caption(now), text(now, "uri")),
                    text(now, "uri"),
                );
            }
            emit("Queue:".into(), "");
            for (i, item) in items(v, "queue").iter().enumerate() {
                emit(
                    format!(" {:2}. {}  {}", i + 1, caption(item), text(item, "uri")),
                    text(item, "uri"),
                )
            }
        }
        "hits" => {
            if items(v, "hits").is_empty() {
                emit("No matches".into(), "")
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
                        text(h, "uri")
                    ),
                    text(h, "uri"),
                )
            }
        }
        _ if v["items"].is_array() => {
            let rows = items(v, "items");
            let total = v["total"].as_u64().unwrap_or(rows.len() as u64) as usize;
            if kind == "entry" {
                let p = &v["playlist"];
                emit(
                    format!(
                        "{} — {total} items (owner: {}, {}) {}",
                        text(p, "name"),
                        owner(p),
                        visibility(p),
                        text(p, "uri")
                    ),
                    "",
                );
            } else if !text(v, "title").is_empty() {
                emit(text(v, "title").into(), "")
            }
            for (i, row) in rows.iter().enumerate() {
                let n = offset.saturating_add(i + 1);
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
                                "{n:2}. [{}] {}  {}",
                                text(row, stamp),
                                caption(item),
                                text(item, "uri")
                            ),
                            text(item, "uri"),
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
                            format!(" {n:2}. {s}"),
                            row["uri"].as_str().unwrap_or(text(item, "uri")),
                        );
                    }
                    _ => emit(
                        format!("{n:2}. {}", label(kind, row, false)),
                        text(row, "uri"),
                    ),
                }
            }
            let shown = offset.saturating_add(rows.len());
            if total > shown {
                emit(
                    format!("({} more — use --all or --offset {shown})", total - shown),
                    "",
                )
            }
        }
        _ => emit(label(kind, v, true), text(v, "uri")),
    }
    out
}
pub(super) fn render(a: &Args, kind: &str, v: &Value) {
    if a.has("json") {
        println!("{v:#}");
        return;
    }
    let offset =
        if a.path.get(1).is_some_and(|s| s == "search") || text(v, "title") == "Followed artists" {
            0
        } else {
            a.get("offset")
                .and_then(|s| page_number(s, "--offset", true).ok())
                .unwrap_or(0)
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
            let out = lines(
                text(f, "kind"),
                &f["data"],
                f["offset"].as_u64().unwrap() as usize,
                mode == "uris",
            );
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
