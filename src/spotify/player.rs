use super::*;
fn time(raw: &str) -> Result<i64> {
    let raw = raw.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(raw) {
        return Ok(d.timestamp_millis());
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis());
    }
    let bad = || {
        invalid(format!(
            "Invalid time: {raw}\nSuggestion: Use ISO 8601 (2026-01-01T00:00:00Z) or a relative value like 2h, 1d"
        ))
    };
    let (n, suffix) = raw
        .split_at_checked(raw.len().saturating_sub(1))
        .ok_or_else(bad)?;
    let scale = match suffix.to_lowercase().as_str() {
        "s" => 1000,
        "m" => 60000,
        "h" => 3600000,
        "d" => 86400000,
        "w" => 604800000,
        _ => return Err(bad()),
    };
    n.parse::<i64>()
        .ok()
        .filter(|n| *n >= 0)
        .and_then(|n| n.checked_mul(scale))
        .and_then(|ms| Utc::now().timestamp_millis().checked_sub(ms))
        .ok_or_else(bad)
}
pub(super) fn history(api: &Api, a: &Args) -> Result<()> {
    let mut params = vec![(
        "limit",
        page_number(a.get("limit").unwrap_or("50"), "--limit", false)?
            .min(50)
            .to_string(),
    )];
    for k in ["after", "before"] {
        if let Some(s) = a.get(k).filter(|s| !s.is_empty()) {
            params.push((k, time(s)?.to_string()))
        }
    }
    let v = api.get(&query("/me/player/recently-played", &params))?;
    let rows = items(&v, "items")
        .iter()
        .map(|x| {
            let mut row = json!({"playedAt":x["played_at"],"track":map(&x["track"],"track")});
            if x["context"]["uri"].is_string() {
                row["contextUri"] = x["context"]["uri"].clone()
            }
            row
        })
        .collect::<Vec<_>>();
    render(a, "history", &json!({"items":rows}));
    Ok(())
}
fn device(v: &Value) -> Value {
    json!({"id":v["id"],"name":v["name"],"type":v["type"],"isActive":v["is_active"]==true,"isRestricted":v["is_restricted"]==true,"volumePercent":v["volume_percent"]})
}
fn playable(v: &Value) -> Value {
    map(
        v,
        if v["type"] == "episode" {
            "episode"
        } else {
            "track"
        },
    )
}
fn resolve<'a>(rows: &'a [Value], given: Option<&str>) -> Result<Option<&'a Value>> {
    let Some(name) = given.filter(|s| !s.is_empty()) else {
        return Ok(rows.iter().find(|r| r["is_active"] == true));
    };
    let name = name.trim();
    if let Some(device) = rows.iter().find(|r| r["id"] == name) {
        return Ok(Some(device));
    }
    let needle = fold(name);
    let matches = rows
        .iter()
        .filter(|r| fold(text(r, "name")) == needle)
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Err(invalid(format!(
            "No device matches \"{name}\"\nSuggestion: Run: agentio spotify player devices"
        ))),
        [one] => Ok(Some(*one)),
        _ => {
            let list = matches
                .iter()
                .map(|d| {
                    format!(
                        "  {}  {}",
                        text(d, "name"),
                        d["id"].as_str().unwrap_or("(no id)")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Err(invalid(format!(
                "Several devices match \"{name}\":\n{list}\nSuggestion: Pass the device ID to disambiguate"
            )))
        }
    }
}
fn millis(s: &str) -> Result<usize> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return Err(invalid("Invalid playback position"));
    }
    if let Some((m, sec)) = s.split_once(':') {
        if sec.len() > 2 {
            return Err(invalid("Invalid playback position"));
        }
        let sec = number(sec, true)?;
        return number(m, true)?
            .checked_mul(60)
            .and_then(|n| n.checked_add(sec))
            .and_then(|n| n.checked_mul(1000))
            .ok_or_else(|| invalid("Invalid playback position"));
    }
    number(s, true)
}
pub(super) fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "player status" {
        let v = api.call("GET", "/me/player", Value::Null)?;
        let mut out = if v.is_null() {
            json!({"playing":false})
        } else {
            json!({"isPlaying":v["is_playing"]==true,"progressMs":v["progress_ms"],"shuffleState":v["shuffle_state"]==true,"repeatState":v["repeat_state"].as_str().unwrap_or("off")})
        };
        if v["device"].is_object() {
            out["device"] = device(&v["device"])
        }
        if v["context"].is_object() {
            out["context"] = json!({});
            for key in ["type", "uri"] {
                if let Some(value) = v["context"].get(key) {
                    out["context"][key] = value.clone()
                }
            }
        }
        if !v.is_null() {
            out["item"] = playable(&v["item"])
        }
        if let Some(t) = v.get("currently_playing_type") {
            out["currentlyPlayingType"] = t.clone()
        }
        render(a, "status", &out);
        return Ok(());
    }
    if op == "player queue" {
        let v = api.get("/me/player/queue")?;
        let rows = items(&v, "queue")
            .iter()
            .filter(|v| !v.is_null())
            .map(playable)
            .collect::<Vec<_>>();
        render(
            a,
            "queue",
            &json!({"currentlyPlaying":playable(&v["currently_playing"]),"queue":rows}),
        );
        return Ok(());
    }

    if op == "player devices" {
        let devices = api.get("/me/player/devices")?;
        let rows = items(&devices, "devices");
        render(
            a,
            "devices",
            &json!({"devices":rows.iter().map(device).collect::<Vec<_>>() }),
        );
        return Ok(());
    }
    writable(ctx)?;
    let mut queue = vec![];
    let mut params = vec![];
    let mut data = Value::Null;
    let mut method = "PUT";
    let mut msg = "OK".to_owned();
    let control = |method: &str, path: &str, data: Value| {
        api.call(method, path, data)
            .map_err(|err| errors::enrich(api, err))
    };
    let action = a.path[2].as_str();
    match action {
        "transfer" => (),
        "queue" => queue = uris(&a.pos, &["track", "episode"])?,
        "pause" => (),
        "next" | "previous" => method = "POST",
        "volume" => {
            let n = page_number(a.arg(0)?, "volume", true)?;
            if n > 100 {
                return Err(invalid("Volume must be 0-100"));
            }
            params.insert(0, ("volume_percent", n.to_string()));
            msg = format!("Volume {n}")
        }
        "seek" => {
            let raw = a.arg(0)?;
            let n = millis(raw).map_err(|_| invalid(format!("Invalid position: {raw}")))?;
            params.insert(0, ("position_ms", n.to_string()));
            msg = format!("Seeked to {}:{:02}", n / 60000, n / 1000 % 60)
        }
        "shuffle" => {
            let s = a.arg(0)?;
            if !matches!(s, "on" | "off") {
                return Err(invalid("shuffle state must be on or off"));
            }
            params.insert(0, ("state", (s == "on").to_string()));
            msg = format!("Shuffle {s}")
        }
        "repeat" => {
            let s = a.arg(0)?;
            if !matches!(s, "off" | "track" | "context") {
                return Err(invalid("repeat state must be off, track, or context"));
            }
            params.insert(0, ("state", s.into()));
            msg = format!("Repeat {s}")
        }
        "play" => (),
        _ => return Err(invalid("Invalid Spotify player command")),
    }
    let devices = api.get("/me/player/devices")?;
    let rows = items(&devices, "devices");
    let transfer = op == "player transfer";
    let target = resolve(
        rows,
        if transfer {
            Some(a.arg(0)?)
        } else {
            a.get("device")
        },
    )?;
    let id = target
        .and_then(|d| d["id"].as_str())
        .filter(|s| !s.is_empty());
    if action == "play" && a.get("device").is_some_and(|s| !s.is_empty()) && id.is_none() {
        return Err(Error(
            "NO_ACTIVE_DEVICE",
            "Resolved device has no ID".into(),
        ));
    }
    if let Some(s) = id {
        params.push(("device_id", s.to_string()))
    }
    match action {
        "play" => {
            if !a.pos.is_empty() {
                data["uris"] = json!(uris(&a.pos, &["track", "episode"])?)
            }
            if let Some(s) = a.get("context").filter(|s| !s.is_empty()) {
                let (k, id) = reference(s, &["album", "playlist", "artist", "show"])?;
                data["context_uri"] = format!("spotify:{k}:{id}").into()
            }
            if let Some(s) = a.get("offset").filter(|s| !s.is_empty()) {
                data["offset"] = if s.bytes().all(|b| b.is_ascii_digit()) {
                    json!({"position":page_number(s,"--offset",false)?-1})
                } else {
                    let (k, id) = reference(s, &[])?;
                    json!({"uri":format!("spotify:{k}:{id}")})
                }
            }
            if let Some(s) = a.get("position").filter(|s| !s.is_empty()) {
                data["position_ms"] = millis(s)
                    .map_err(|_| invalid(format!("Invalid --position: {s}")))?
                    .into()
            }
        }
        "transfer" => {
            if id.is_none() {
                return Err(invalid("Device has no ID"));
            }
            control(
                "PUT",
                "/me/player",
                json!({"device_ids":[id],"play":a.has("play")}),
            )?;
            eprintln!(
                "Transferred to {}",
                target.map(|d| text(d, "name")).unwrap_or_default()
            );
            return Ok(());
        }
        "queue" => {
            let count = queue.len();
            for uri in queue {
                params.insert(0, ("uri", uri));
                control("POST", &query("/me/player/queue", &params), Value::Null)?;
                params.remove(0);
            }
            eprintln!("Queued {count} item(s)");
            return Ok(());
        }
        _ => (),
    }
    control(
        method,
        &query(&format!("/me/player/{action}"), &params),
        data,
    )?;
    eprintln!("{msg}");
    Ok(())
}
