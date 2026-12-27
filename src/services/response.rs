//! Keep normal replies intact for Bun-compatible parsing and diagnostics.
//! Large unrelated fields must not hide a rotated grant or a completed write.
use super::fields::{Fields as Selection, Shape};
use crate::{
    cli::{Error, Result},
    services,
};
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::io::{BufReader, Read};
use zeroize::Zeroizing;

type Bytes = Zeroizing<Vec<u8>>;

pub(crate) fn read(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
    fields: &[&str],
) -> Result<Bytes> {
    if fields.is_empty() {
        return services::response_bytes(body, limit, source);
    }
    read_object(body, limit, source, fields)
}

/// For oversized objects, an empty selection validates an acknowledgement
/// without retaining any fields. Small bodies still reach the normal parser.
pub(crate) fn read_object(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
    fields: &[&str],
) -> Result<Bytes> {
    // Bound the decoded wire data as well as the projected object. A single
    // selected string or field name can allocate before its length is known.
    let mut reader = body.with_config().limit(limit * 4).reader();
    let mut prefix = Bytes::default();
    reader
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut prefix)
        .map_err(|e| services::response_read_error(e.into(), source))?;
    if prefix.len() as u64 <= limit {
        return Ok(prefix);
    }
    // Replay the prefix locally, never the request. Consume the entire object
    // and trailing whitespace before letting a caller use any selected value.
    let bytes = prefix.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&prefix);
    let input = BufReader::new(bytes.chain(reader));
    project(input, fields, limit as usize).map_err(|e| {
        if let Some(kind) = e.io_error_kind() {
            return services::response_read_error(std::io::Error::from(kind).into(), source);
        }
        // Do not surface token endpoint data in a parse diagnostic.
        Error(
            "API_ERROR",
            format!("{source} response exceeds {limit} bytes"),
        )
    })
}

/// Select the fields the command consumes, even when the response fits
/// in memory but unrelated metadata exceeds the ordinary decoder's limits.
/// Read and validate to EOF before accepting an ID. Never repeat the write.
pub(crate) fn receipt(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
    fields: Selection,
) -> Option<serde_json::Value> {
    let names: Vec<_> = fields.iter().map(|(key, _)| *key).collect();
    let bytes = read(body, limit, source, &names).ok()?;
    if bytes.is_empty() {
        return Some(serde_json::Value::Null);
    }
    let text = services::fetch_text(&bytes);
    Shape::Object(fields)
        .read(text.trim_start_matches([' ', '\t', '\r', '\n']))
        .ok()
}

struct Fields<'a> {
    names: &'a [&'a str],
    limit: usize,
}

impl<'de> Visitor<'de> for Fields<'_> {
    type Value = Bytes;

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("a provider response object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Bytes, M::Error> {
        let mut out = Bytes::new(vec![b'{']);
        while let Some(key) = map.next_key::<String>()? {
            if !self.names.contains(&key.as_str()) {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            // Preserve explicit nulls, numeric spelling and duplicate-key order.
            let value = map.next_value::<Box<RawValue>>()?;
            if out.len() > 1 {
                out.push(b',');
            }
            serde_json::to_writer(&mut *out, &key).map_err(serde::de::Error::custom)?;
            out.push(b':');
            if value.get().len() >= self.limit.saturating_sub(out.len()) {
                return Err(serde::de::Error::custom("selected data exceeds limit"));
            }
            out.extend_from_slice(value.get().as_bytes());
        }
        out.push(b'}');
        Ok(out)
    }
}

fn project(input: impl Read, names: &[&str], limit: usize) -> serde_json::Result<Bytes> {
    let mut decoder = serde_json::Deserializer::from_reader(input);
    let data = (&mut decoder).deserialize_map(Fields { names, limit })?;
    decoder.end()?;
    Ok(data)
}

#[test]
fn oversized_responses_require_a_complete_object_and_bounded_fields() {
    let extract = |raw: &str| {
        let mut body = ureq::Body::builder().data(raw.as_bytes().to_vec());
        read(&mut body, 32, "Spotify", &["id"])
    };
    let ordinary = r#"{ "id": 0, "other": true }"#;
    assert_eq!(*extract(ordinary).unwrap(), ordinary.as_bytes());
    let prefix = "\u{feff}{\"extra\":[1e400,{\"padding\":\"abcdefghijklmnopqrstuvwxyz\"}],";
    let selected = extract(&format!(r#"{prefix}"id":null,"\u0069d":2}}"#)).unwrap();
    assert_eq!(*selected, br#"{"id":null,"id":2}"#);
    for tail in [
        r#""id":1"#,
        r#""id":1}{}"#,
        r#""id":1,"ignore":[}"#,
        r#""id":"abcdefghijklmnopqrstuvwxyz"}"#,
    ] {
        assert!(extract(&format!("{prefix}{tail}")).is_err());
    }
    assert!(extract(&format!(r#"{{"id":1,"extra":"{}"}}"#, "x".repeat(130))).is_err());
}
