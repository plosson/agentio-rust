use super::*;

// Keep the provider's UTF-16 identity until we know whether a field will
// be compared, printed, included in a query or sent back in JSON.
pub(super) fn read(api: &Api, path: &str) -> Result<JsonDocument> {
    let doc = api.send("GET", path, None, |shape, raw| {
        JsonDocument::project(raw, |safe| decode::response(shape, safe))
    })?;
    if doc.value.is_null() && path != "/me/player" {
        return Err(Error(
            "API_ERROR",
            format!("Spotify returned an empty response for GET {path}"),
        ));
    }
    Ok(doc)
}

fn time(input: &str) -> Result<String> {
    let raw = input.trim_matches(js_space);
    let bad = || {
        invalid(format!(
            "Invalid time: {input}\nSuggestion: Use ISO 8601 (2026-01-01T00:00:00Z) or a relative value like 2h, 1d"
        ))
    };
    if let Some((unit, digits)) = raw.as_bytes().split_last()
        && !digits.is_empty()
        && digits.iter().all(u8::is_ascii_digit)
    {
        let scale = match unit.to_ascii_lowercase() {
            b's' => Some(1000.),
            b'm' => Some(60000.),
            b'h' => Some(3600000.),
            b'd' => Some(86400000.),
            b'w' => Some(604800000.),
            _ => None,
        };
        if let Some(scale) = scale {
            return Ok(decimal_string(
                Utc::now().timestamp_millis() as f64 - decimal_number(raw) * scale,
            ));
        }
    }
    crate::cli::dates::date_millis(raw)
        .map(|ms| ms.to_string())
        .ok_or_else(bad)
}
pub(super) fn history(api: &Api, a: &Args) -> Result<()> {
    let mut params = vec![(
        "limit",
        page_number(a.get("limit").unwrap_or("50"), "--limit", false)?
            .min(50.)
            .to_string(),
    )];
    for k in ["after", "before"] {
        if let Some(s) = a.get(k).filter(|s| !s.is_empty()) {
            params.push((k, time(s)?))
        }
    }
    let doc = read(api, &query("/me/player/recently-played", &params))?;
    let v = &doc.value;
    let rows = decode::Array::History
        .read(&v["items"])?
        .iter()
        .map(|x| {
            decode::required(Some(x), "item.played_at")?;
            let mut row = json!({});
            if let Some(at) = x.get("played_at") {
                row["playedAt"] = at.clone();
            }
            row["track"] = decode::catalog(x.get("track"), "track")?;
            if let Some(uri) = x.pointer("/context/uri") {
                row["contextUri"] = uri.clone()
            }
            Ok(row)
        })
        .collect::<Result<Vec<_>>>()?;
    output::player(a, &doc, "history", &json!({"items":rows}))
}
fn device(v: &Value) -> Value {
    let mut result = json!({"id":v["id"]});
    for field in ["name", "type"] {
        if let Some(value) = v.get(field) {
            result[field] = value.clone();
        }
    }
    result["isActive"] = js_truthy(&v["is_active"]).into();
    result["isRestricted"] = js_truthy(&v["is_restricted"]).into();
    result["volumePercent"] = v["volume_percent"].clone();
    result
}
fn playable(v: &Value) -> Result<Value> {
    if !js_truthy(v) {
        return Ok(Value::Null);
    }
    decode::catalog(
        Some(v),
        if v["type"] == "episode" {
            "episode"
        } else {
            "track"
        },
    )
}
fn resolve<'a>(rows: &'a [Value], given: Option<&str>) -> Result<Option<&'a Value>> {
    let Some(name) = given.filter(|s| !s.is_empty()) else {
        return Ok(rows.iter().find(|r| js_truthy(&r["is_active"])));
    };
    let name = name.trim_matches(js_space);
    if let Some(device) = rows.iter().find(|r| r["id"] == name) {
        return Ok(Some(device));
    }
    let matches = matching_names(rows, name)?;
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
                        if d["id"].is_null() {
                            "(no id)".to_owned()
                        } else {
                            js_label(&d["id"])
                        }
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
fn millis(s: &str) -> Option<f64> {
    let s = s.trim_matches(js_space);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if let Some((m, sec)) = s.split_once(':') {
        return (digits(m) && digits(sec) && sec.len() <= 2)
            .then(|| (decimal_number(m) * 60. + decimal_number(sec)) * 1000.);
    }
    digits(s).then(|| decimal_number(s))
}
pub(super) fn execute(ctx: &Context, api: &Api) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    if op == "player status" {
        let doc = read(api, "/me/player")?;
        let v = &doc.value;
        if !js_truthy(v) {
            return render(a, "status", &json!({"playing":false}));
        }
        let repeat = if v["repeat_state"].is_null() {
            Value::from("off")
        } else {
            v["repeat_state"].clone()
        };
        let mut out = json!({
            "isPlaying": js_truthy(&v["is_playing"]),
            "progressMs": v["progress_ms"],
            "shuffleState": js_truthy(&v["shuffle_state"]),
            "repeatState": repeat,
        });
        if js_truthy(&v["device"]) {
            out["device"] = device(&v["device"])
        }
        if js_truthy(&v["context"]) {
            out["context"] = json!({});
            for key in ["type", "uri"] {
                if let Some(value) = v["context"].get(key) {
                    out["context"][key] = value.clone()
                }
            }
        }
        out["item"] = playable(&v["item"])?;
        if let Some(t) = v.get("currently_playing_type") {
            out["currentlyPlayingType"] = t.clone()
        }
        return output::player(a, &doc, "status", &out);
    }
    if op == "player queue" {
        let doc = read(api, "/me/player/queue")?;
        let v = &doc.value;
        let current = playable(&v["currently_playing"])?;
        let mut rows = vec![];
        for item in decode::Array::Queue.read(&v["queue"])? {
            let item = playable(item)?;
            if !item.is_null() {
                rows.push(item);
            }
        }
        return output::player(
            a,
            &doc,
            "queue",
            &json!({"currentlyPlaying":current,"queue":rows}),
        );
    }

    if op == "player devices" {
        let devices = read(api, "/me/player/devices")?;
        let rows = decode::devices(&devices.value)?;
        return output::player(
            a,
            &devices,
            "devices",
            &json!({"devices":rows.iter().map(device).collect::<Vec<_>>() }),
        );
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
            if n > 100. {
                return Err(invalid("Volume must be 0-100"));
            }
            let n = decimal_string(n);
            params.insert(0, ("volume_percent", n.clone()));
            msg = format!("Volume {n}")
        }
        "seek" => {
            let raw = a.arg(0)?;
            let n = millis(raw).ok_or_else(|| invalid(format!("Invalid position: {raw}")))?;
            params.insert(0, ("position_ms", decimal_string(n)));
            msg = format!("Seeked to {}", output::format_duration(n))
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
    let devices = read(api, "/me/player/devices")?;
    let rows = decode::devices(&devices.value)?;
    let transfer = op == "player transfer";
    let target = resolve(
        rows,
        if transfer {
            Some(a.arg(0)?)
        } else {
            a.get("device")
        },
    )
    .map_err(|Error(code, msg)| Error(code, devices.display(&msg)))?;
    let id = target.and_then(|d| d.get("id")).filter(|v| js_truthy(v));
    if action == "play" && a.get("device").is_some_and(|s| !s.is_empty()) && id.is_none() {
        return Err(Error(
            "NO_ACTIVE_DEVICE",
            "Resolved device has no ID".into(),
        ));
    }
    let component = matches!(action, "pause" | "next" | "previous");
    if let Some(id) = id
        && !transfer
    {
        let (label, lossy) = devices.display_with_loss(&js_label(id));
        if component && lossy {
            return Err(Error(
                "UNKNOWN_ERROR",
                "String contained an illegal UTF-16 sequence.".into(),
            ));
        }
        params.push(("device_id", label));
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
                    json!({"position":wire_integer(page_number(s,"--offset",false)?-1.)})
                } else {
                    let (k, id) = reference(s, &[])?;
                    json!({"uri":format!("spotify:{k}:{id}")})
                }
            }
            if let Some(s) = a.get("position").filter(|s| !s.is_empty()) {
                data["position_ms"] = wire_integer(
                    millis(s).ok_or_else(|| invalid(format!("Invalid --position: {s}")))?,
                )
            }
        }
        "transfer" => {
            if id.is_none() {
                return Err(invalid("Device has no ID"));
            }
            let body = devices.render_part(&json!({"device_ids":[id],"play":a.has("play")}), false);
            api.send("PUT", "/me/player", Some(&body), decode::response)
                .map_err(|err| errors::enrich(api, err))?;
            eprintln!(
                "Transferred to {}",
                target
                    .map(|d| devices.display(&js_field(d, "name")))
                    .unwrap_or_default()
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
    // These three controls use encodeURIComponent in the Bun client.
    // The other controls use URLSearchParams, which encodes spaces as +.
    let path = format!("/me/player/{action}");
    let path = if component && let Some(("device_id", id)) = params.first() {
        format!("{path}?device_id={}", services::encode_component(id))
    } else {
        query(&path, &params)
    };
    control(method, &path, data)?;
    eprintln!("{msg}");
    Ok(())
}
