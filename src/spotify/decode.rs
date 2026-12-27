// Preserve the plugin's distinction between optional arrays (missing/null
// means empty), invalid arrays, and missing required catalog objects.
use super::*;

/// A receipt or a device list can carry unrelated fields beyond the normal
/// decoder's depth or string limits. Validate the entire JSON before using
/// any result, especially a snapshot needed by the next playlist batch.
pub(super) fn selection(method: &str, path: &str) -> Option<services::fields::Shape> {
    use services::fields::Shape::*;
    let path = path.split('?').next().unwrap_or(path);
    Some(match (method, path) {
        ("GET", "/me") => Object(&[
            ("id", Keep),
            ("display_name", Keep),
            ("uri", Keep),
            ("external_urls", Object(&[("spotify", Keep)])),
        ]),
        ("GET", "/me/player/devices") => Object(&[(
            "devices",
            Rows(&[
                ("id", Keep),
                ("name", Keep),
                ("type", Keep),
                ("is_active", Keep),
                ("is_restricted", Keep),
                ("volume_percent", Keep),
            ]),
        )]),
        ("POST", "/me/playlists") => Object(&[("name", Keep), ("uri", Keep)]),
        ("POST" | "PUT" | "DELETE", path)
            if path.starts_with("/playlists/") && path.ends_with("/items") =>
        {
            Object(&[("snapshot_id", Keep)])
        }
        ("PUT" | "POST" | "DELETE", path)
            if path == "/me/library" || path.starts_with("/me/player") =>
        {
            Acknowledgement
        }
        ("PUT" | "COVER", path) if path.starts_with("/playlists/") => Acknowledgement,
        _ => return None,
    })
}

pub(super) fn response(
    shape: Option<services::fields::Shape>,
    raw: &str,
) -> serde_json::Result<Value> {
    json_for_output(raw).or_else(|error| {
        let Some(shape) = shape else {
            return Err(error);
        };
        shape
            .read(raw.trim_start_matches([' ', '\t', '\r', '\n']))
            .map_err(|_| error)
    })
}

pub(super) fn required<'a>(value: Option<&'a Value>, expression: &str) -> Result<&'a Value> {
    let kind = match value {
        Some(Value::Null) => "null",
        None => "undefined",
        Some(value) => return Ok(value),
    };
    Err(Error(
        "UNKNOWN_ERROR",
        format!("{kind} is not an object (evaluating '{expression}')"),
    ))
}

pub(super) enum Array {
    Page,
    Following,
    Search,
    Queue,
    Devices,
    History,
    Artists,
    Authors,
}
impl Array {
    pub(super) fn read(self, value: &Value) -> Result<&[Value]> {
        match value {
            Value::Null => return Ok(&[]),
            Value::Array(values) => return Ok(values),
            _ => {}
        }
        // Bun includes the failed map expression in its public JSON diagnostics.
        let (source, callback) = match self {
            Self::Page => ("(raw.items ?? [])", "map"),
            Self::Following => ("(raw.artists?.items ?? [])", "asArtist"),
            Self::Search => ("page", "(item) => this.mapSearchItem(t, item)"),
            Self::Queue => ("(raw.queue ?? [])", "asPlayable"),
            Self::Devices => (
                r#"((await this.request("GET", "/me/player/devices")).devices ?? [])"#,
                "asDevice",
            ),
            Self::History => (
                r#"((await this.request("GET", `/me/player/recently-played?${params}`)).items ?? [])"#,
                "(item) => ({\n      playedAt: item.played_at,\n      track: asTrack(item.track),\n      contextUri: item.context?.uri\n    })",
            ),
            Self::Authors => ("(b.authors ?? [])", "(a) => a.name"),
            Self::Artists => (
                "(raw.artists ?? [])",
                "(a) => ({ id: a.id, name: a.name, uri: a.uri })",
            ),
        };
        Err(Error(
            "UNKNOWN_ERROR",
            format!(
                "{source}.map is not a function. (In '{source}.map({callback})', '{source}.map' is undefined)"
            ),
        ))
    }
}

pub(super) fn devices(raw: &Value) -> Result<&[Value]> {
    let rows = Array::Devices.read(&raw["devices"])?;
    for item in rows {
        required(Some(item), "raw.id")?;
    }
    Ok(rows)
}

fn metadata(v: &Value) -> Value {
    let mut out = json!({});
    for k in ["id", "name", "uri"] {
        if let Some(x) = v.get(k) {
            out[k] = x.clone()
        }
    }
    out
}
pub(super) fn catalog(raw: Option<&Value>, k: &str) -> Result<Value> {
    let v = required(raw, "raw.id")?;
    let mut out = metadata(v);
    let keys = match k {
        "track" => "duration_ms artists album explicit track_number disc_number is_local",
        "artist" => "genres images",
        "album" => "artists release_date total_tracks images album_type",
        "playlist" => {
            "description public collaborative owner_id owner_name snapshot_id total_items images"
        }
        "show" => "publisher description total_episodes images",
        "episode" => "description duration_ms release_date show resume_point",
        "audiobook" => "authors narrators description total_chapters images",
        "chapter" => "chapter_number duration_ms description",
        _ => "",
    };
    for key in keys.split_whitespace() {
        let field = match key {
            "duration_ms" => Some(
                v.get(key)
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or(json!(0)),
            ),
            "artists" => {
                let artists = Array::Artists
                    .read(&v[key])?
                    .iter()
                    .map(|artist| required(Some(artist), "a.id").map(metadata))
                    .collect::<Result<Vec<_>>>()?;
                Some(Value::Array(artists))
            }
            "album" | "show" => v.get(key).filter(|v| js_truthy(v)).map(metadata),
            "owner_id" => v["owner"].get("id").cloned(),
            "owner_name" => v["owner"].get("display_name").cloned(),
            "total_items" => v["tracks"]
                .get("total")
                .filter(|v| !v.is_null())
                .or_else(|| v["items"].get("total"))
                .cloned(),
            "resume_point" => v.get(key).filter(|v| js_truthy(v)).map(|point| {
                let mut value = json!({});
                if let Some(full) = point.get("fully_played") {
                    value["fullyPlayed"] = full.clone()
                }
                if let Some(ms) = point.get("resume_position_ms") {
                    value["resumePositionMs"] = ms.clone()
                }
                value
            }),
            "description" if k == "playlist" && v[key].is_null() => None,
            _ => v.get(key).cloned(),
        };
        if let Some(val) = field {
            let mut parts = key.split('_');
            let mut camel = parts.next().unwrap().to_owned();
            for p in parts {
                camel.push_str(&p[..1].to_uppercase());
                camel.push_str(&p[1..])
            }
            out[camel] = val
        }
    }
    Ok(out)
}
