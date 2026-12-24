use super::*;
fn time(raw: &str) -> Result<i64> {
    let raw = raw.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(raw) {
        return Ok(d.timestamp_millis());
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis());
    }
    let bad = || invalid(format!("Invalid time: {raw}"));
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
        number(a.get("limit").unwrap_or("50"), false)?
            .min(50)
            .to_string(),
    )];
    for k in ["after", "before"] {
        if let Some(s) = a.get(k) {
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
    render(a, &json!({"items":rows}));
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
fn resolve(rows: &[Value], given: Option<&str>) -> Result<Option<String>> {
    let Some(name) = given else {
        return Ok(rows
            .iter()
            .find(|r| r["is_active"] == true)
            .and_then(|r| r["id"].as_str())
            .map(str::to_owned));
    };
    if rows.iter().any(|r| r["id"] == name) {
        return Ok(Some(name.into()));
    }
    let mut found = rows
        .iter()
        .filter(|r| text(r, "name").eq_ignore_ascii_case(name.trim()));
    let id = found
        .next()
        .and_then(|r| r["id"].as_str())
        .ok_or_else(|| Error("NO_ACTIVE_DEVICE", "Device not found".into()))?;
    if found.next().is_some() {
        return Err(invalid("Several devices match. Use a device ID."));
    }
    Ok(Some(id.into()))
}
fn millis(s: &str) -> Result<usize> {
    if let Some((m, sec)) = s.split_once(':') {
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
        let v = api.get("/me/player")?;
        let mut out = if v.is_null() {
            json!({"playing":false})
        } else {
            json!({"isPlaying":v["is_playing"]==true,"progressMs":v["progress_ms"],"shuffleState":v["shuffle_state"]==true,"repeatState":v["repeat_state"].as_str().unwrap_or("off"),"item":playable(&v["item"]),"currentlyPlayingType":v["currently_playing_type"]})
        };
        if v["device"].is_object() {
            out["device"] = device(&v["device"])
        }
        if v["context"].is_object() {
            out["context"] = json!({"type":v["context"]["type"],"uri":v["context"]["uri"]})
        }
        render(a, &out);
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
            &json!({"currentlyPlaying":playable(&v["currently_playing"]),"queue":rows}),
        );
        return Ok(());
    }
    if op != "player devices" {
        writable(ctx)?
    }
    let devices = api.get("/me/player/devices")?;
    let rows = items(&devices, "devices");
    if op == "player devices" {
        render(
            a,
            &json!({"devices":rows.iter().map(device).collect::<Vec<_>>() }),
        );
        return Ok(());
    }
    let transfer = op == "player transfer";
    let id = resolve(
        rows,
        if transfer {
            Some(a.arg(0)?)
        } else {
            a.get("device")
        },
    )?;
    let mut params = vec![];
    if let Some(s) = &id {
        params.push(("device_id", s.clone()))
    }
    let mut data = Value::Null;
    let mut method = "PUT";
    let mut msg = "OK".to_owned();
    let action = a.path[2].as_str();
    match action {
        "transfer" => {
            api.call(
                "PUT",
                "/me/player",
                json!({"device_ids":[id],"play":a.has("play")}),
            )?;
            eprintln!("OK");
            return Ok(());
        }
        "queue" => {
            for uri in uris(&a.pos, &["track", "episode"])? {
                params.insert(0, ("uri", uri));
                api.call("POST", &query("/me/player/queue", &params), Value::Null)?;
                params.remove(0);
            }
            eprintln!("OK");
            return Ok(());
        }
        "pause" => (),
        "next" | "previous" => method = "POST",
        "volume" => {
            let n = number(a.arg(0)?, true)?;
            if n > 100 {
                return Err(invalid("Expected volume 0–100"));
            }
            params.insert(0, ("volume_percent", n.to_string()));
            msg = format!("Volume {n}%")
        }
        "seek" => {
            let n = millis(a.arg(0)?)?;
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
                return Err(invalid("Invalid repeat state"));
            }
            params.insert(0, ("state", s.into()));
            msg = format!("Repeat {s}")
        }
        "play" => {
            if !a.pos.is_empty() {
                data["uris"] = json!(uris(&a.pos, &["track", "episode"])?)
            }
            if let Some(s) = a.get("context") {
                let (k, id) = reference(s, &["album", "playlist", "artist", "show"])?;
                data["context_uri"] = format!("spotify:{k}:{id}").into()
            }
            if let Some(s) = a.get("offset") {
                data["offset"] = if s.bytes().all(|b| b.is_ascii_digit()) {
                    json!({"position":number(s,false)?-1})
                } else {
                    let (k, id) = reference(s, &[])?;
                    json!({"uri":format!("spotify:{k}:{id}")})
                }
            }
            if let Some(s) = a.get("position") {
                data["position_ms"] = millis(s)?.into()
            }
        }
        _ => return Err(invalid("Invalid Spotify player command")),
    }
    api.call(
        method,
        &query(&format!("/me/player/{action}"), &params),
        data,
    )?;
    eprintln!("{msg}");
    Ok(())
}
