//! Keep normal replies intact for Bun-compatible parsing and diagnostics.
//! Large unrelated fields must not hide a rotated grant or a completed write.
use super::fields::{Fields as Selection, Shape};
use crate::{
    cli::{Error, Result},
    services,
};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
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
    let reader = body.with_config().limit(limit * 4).reader();
    read_selected(reader, limit, source, Pick::Named(fields))
}

/// Apply the same nested selection as Shape::read before enforcing the
/// retained-data budget. A single selected page can contain huge unused
/// fields on its rows, even if the outer envelope has no extra fields.
pub(crate) fn read_fields(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
    fields: Selection,
) -> Result<Bytes> {
    let reader = body.with_config().limit(limit * 4).reader();
    read_fields_from(reader, limit, source, fields)
}

/// Project top-level arrays with the same wire and retained-data limits as objects.
pub(crate) fn read_rows(
    body: &mut ureq::Body,
    limit: u64,
    source: &str,
    fields: Selection,
) -> Result<Bytes> {
    let reader = body.with_config().limit(limit * 4).reader();
    read_selected(reader, limit, source, Pick::Rows(fields))
}

/// Allow a provider to inspect bytes that projection will discard.
/// The reader must enforce the decoded wire limit before projection.
pub(crate) fn read_fields_from(
    reader: impl Read,
    limit: u64,
    source: &str,
    fields: Selection,
) -> Result<Bytes> {
    read_selected(reader, limit, source, Pick::Object(fields))
}

fn read_selected(
    mut reader: impl Read,
    limit: u64,
    source: &str,
    fields: Pick<'_>,
) -> Result<Bytes> {
    // Bound the decoded wire data as well as the projected object. A single
    // selected string or field name can allocate before its length is known.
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
    let bytes = read_fields(body, limit, source, fields).ok()?;
    if bytes.is_empty() {
        return Some(serde_json::Value::Null);
    }
    let text = services::fetch_text(&bytes);
    Shape::Object(fields)
        .read(text.trim_start_matches([' ', '\t', '\r', '\n']))
        .ok()
}

#[derive(Clone, Copy)]
enum Pick<'a> {
    Named(&'a [&'a str]),
    Object(Selection),
    Rows(Selection),
    Whole,
}

impl Pick<'_> {
    fn field(self, key: &str) -> Option<Self> {
        match self {
            Self::Named(names) => names.contains(&key).then_some(Self::Whole),
            Self::Object(fields) => {
                fields
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, shape)| match shape {
                        Shape::Object(inner) => Self::Object(inner),
                        Shape::Rows(inner) => Self::Rows(inner),
                        _ => Self::Whole,
                    })
            }
            // Preserve a wrong-shaped collection for normal validation.
            Self::Rows(_) | Self::Whole => Some(Self::Whole),
        }
    }
}

struct Fields<'a> {
    pick: Pick<'a>,
    limit: usize,
}

impl<'de> DeserializeSeed<'de> for Fields<'_> {
    type Value = Bytes;

    fn deserialize<D: Deserializer<'de>>(self, decoder: D) -> std::result::Result<Bytes, D::Error> {
        if matches!(self.pick, Pick::Whole) {
            // Preserve numeric spelling and UTF-16 escapes on selected leaves.
            let value: Box<RawValue> = serde::Deserialize::deserialize(decoder)?;
            let text: Box<str> = value.into();
            return Ok(Bytes::new(text.into_string().into_bytes()));
        }
        decoder.deserialize_any(self)
    }
}

fn append<E: serde::de::Error>(
    out: &mut Bytes,
    value: Bytes,
    limit: usize,
) -> std::result::Result<(), E> {
    if value.len() >= limit.saturating_sub(out.len()) {
        return Err(E::custom("selected data exceeds limit"));
    }
    out.extend_from_slice(&value);
    Ok(())
}

impl<'de> Visitor<'de> for Fields<'_> {
    type Value = Bytes;

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("a provider response object or collection")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> std::result::Result<Bytes, M::Error> {
        let mut out = Bytes::new(vec![b'{']);
        while let Some(key) = map.next_key::<String>()? {
            let Some(pick) = self.pick.field(&key) else {
                map.next_value::<IgnoredAny>()?;
                continue;
            };
            if out.len() > 1 {
                out.push(b',');
            }
            serde_json::to_writer(&mut *out, &key).map_err(serde::de::Error::custom)?;
            out.push(b':');
            let value = map.next_value_seed(Fields {
                pick,
                limit: self.limit.saturating_sub(out.len()),
            })?;
            append(&mut out, value, self.limit)?;
        }
        out.push(b'}');
        Ok(out)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> std::result::Result<Bytes, S::Error> {
        let mut out = Bytes::new(vec![b'[']);
        let pick = match self.pick {
            Pick::Rows(fields) => Pick::Object(fields),
            _ => Pick::Whole,
        };
        while let Some(value) = seq.next_element_seed(Fields {
            pick,
            limit: self.limit.saturating_sub(out.len()),
        })? {
            if out.len() > 1 {
                out.push(b',');
            }
            append(&mut out, value, self.limit)?;
        }
        out.push(b']');
        Ok(out)
    }

    // Keep nulls and unexpected scalar types distinct from missing fields.
    fn visit_unit<E>(self) -> std::result::Result<Bytes, E> {
        Ok(Bytes::new(b"null".to_vec()))
    }
    fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<Bytes, E> {
        serde_json::to_vec(value).map(Bytes::new).map_err(E::custom)
    }
    fn visit_bool<E>(self, value: bool) -> std::result::Result<Bytes, E> {
        Ok(Bytes::new(value.to_string().into_bytes()))
    }
    fn visit_u64<E>(self, value: u64) -> std::result::Result<Bytes, E> {
        Ok(Bytes::new(value.to_string().into_bytes()))
    }
    fn visit_i64<E>(self, value: i64) -> std::result::Result<Bytes, E> {
        Ok(Bytes::new(value.to_string().into_bytes()))
    }
    fn visit_f64<E>(self, value: f64) -> std::result::Result<Bytes, E> {
        Ok(Bytes::new(value.to_string().into_bytes()))
    }
}

fn project(input: impl Read, pick: Pick<'_>, limit: usize) -> serde_json::Result<Bytes> {
    let mut decoder = serde_json::Deserializer::from_reader(input);
    let visitor = Fields { pick, limit };
    let data = match pick {
        Pick::Rows(_) => (&mut decoder).deserialize_seq(visitor)?,
        _ => (&mut decoder).deserialize_map(visitor)?,
    };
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

#[test]
fn nested_projection_keeps_rows_and_checks_the_complete_envelope() {
    use Shape::{Keep, Object, Rows};
    const FIELDS: Selection = &[
        (
            "files",
            Rows(&[("id", Keep), ("owner", Object(&[("name", Keep)]))]),
        ),
        ("cursor", Keep),
    ];
    let read = |s: &str| {
        let mut body = ureq::Body::builder().data(s.as_bytes().to_vec());
        read_fields(&mut body, 128, "Slack", FIELDS)
    };
    let padding = "x".repeat(145);
    let response = format!(
        r#"{{"files":[{{"owner":{{"extra":"{padding}","name":"Ada"}},"id":2,"id":1e2}},null,3,"x",false],"cursor":"more"}}"#
    );
    assert_eq!(
        *read(&response).unwrap(),
        br#"{"files":[{"owner":{"name":"Ada"},"id":2,"id":1e2},null,3,"x",false],"cursor":"more"}"#
    );
    assert!(read(&response.replace("extra", "name")).is_err());
    assert!(read(&response.replace("Ada", "Ada\\x")).is_err());
    assert!(read(&response.replace(&padding, &format!("{padding}\\x"))).is_err());
    assert!(read(&format!("{response} null")).is_err());
    assert!(read(&response[..response.len() - 1]).is_err());
    let wrong = format!(r#"{{"extra":"{padding}","files":{{"unexpected":1}}}}"#);
    assert_eq!(*read(&wrong).unwrap(), br#"{"files":{"unexpected":1}}"#);
    let repeated = format!(r#"{{"files":[{}]}}"#, vec![r#"{"id":1}"#; 20].join(","));
    assert!(read(&repeated).is_err());
}

#[test]
fn oversized_arrays_validate_all_rows_and_trailing_data() {
    let extract = |raw: &str| {
        let mut body = ureq::Body::builder().data(raw.as_bytes().to_vec());
        read_rows(&mut body, 48, "Spotify", &[("url", Shape::Display)])
    };
    let row = r#"{"extra":"abcdefghijklmnopqrstuvwxyz","url":"cover"}"#;
    let valid = format!("[{row},null,{row}]");
    assert_eq!(
        *extract(&valid).unwrap(),
        br#"[{"url":"cover"},null,{"url":"cover"}]"#
    );
    for raw in [
        format!("[{row},"),
        format!("[{row},{{\"ignored\":[}}]"),
        format!("{valid}[]"),
        format!("[{row},{row},{row}]"),
        format!("[{{\"url\":\"{}\"}}]", "x".repeat(200)),
        row.to_owned(),
    ] {
        assert!(extract(&raw).is_err());
    }
}
