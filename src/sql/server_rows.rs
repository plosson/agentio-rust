//! Keep binary columns compact while the driver finishes reading all results.
//! A late error must not leave a partial success payload on stdout.
use super::*;
use serde::{Serialize, Serializer, ser::SerializeStruct};

pub(super) type Record = indexmap::IndexMap<String, Cell>;

pub(super) enum Rows {
    Single(Vec<Record>),
    Multiple(Vec<Vec<Record>>),
}

impl Rows {
    pub fn write(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        Ok(match self {
            Self::Single(rows) => serde_json::to_writer_pretty(out, &Table(rows, 2)),
            Self::Multiple(sets) => {
                let tables = sets.iter().map(|rows| Table(rows, 3)).collect::<Vec<_>>();
                serde_json::to_writer_pretty(out, &tables)
            }
        }?)
    }
}

pub(super) enum Cell {
    Json(Value),
    Escaped(JsonDocument),
    Buffer(Vec<u8>),
    Array(Vec<Cell>),
}

impl Cell {
    // PostgreSQL json preserves escape sequences that are not representable
    // as Rust strings. Keep the encoding local to that one column.
    pub fn document(raw: &str) -> serde_json::Result<Self> {
        match json_for_output(raw) {
            Ok(value) => Ok(Self::Json(value)),
            Err(_) if raw.contains(r"\u") => JsonDocument::parse(raw, false).map(Self::Escaped),
            Err(error) => Err(error),
        }
    }
}

// Raw JSON fragments need the indentation of the containing result set.
// SQL arrays add one more level for each dimension.
struct Table<'a>(&'a [Record], usize);
struct RowView<'a>(&'a Record, usize);
struct CellView<'a>(&'a Cell, usize);

impl Serialize for Table<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|row| RowView(row, self.1)))
    }
}

impl Serialize for RowView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.0
                .iter()
                .map(|(key, cell)| (key, CellView(cell, self.1))),
        )
    }
}

impl Serialize for CellView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            Cell::Escaped(doc) => serde_json::value::RawValue::from_string(doc.render_at(self.1))
                .map_err(serde::ser::Error::custom)?
                .serialize(serializer),
            Cell::Buffer(bytes) => {
                let mut object = serializer.serialize_struct("Buffer", 2)?;
                object.serialize_field("type", "Buffer")?;
                object.serialize_field("data", bytes)?;
                object.end()
            }
            Cell::Array(items) => {
                serializer.collect_seq(items.iter().map(|item| CellView(item, self.1 + 1)))
            }
            Cell::Json(value) => JsValue(value).serialize(serializer),
        }
    }
}

// serde handles the surrounding indentation (including nested result sets).
// Preserve JSON.stringify's key order and number spelling inside JSON columns.
struct JsValue<'a>(&'a Value);

impl Serialize for JsValue<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            Value::Array(items) => serializer.collect_seq(items.iter().map(JsValue)),
            Value::Object(map) => {
                let mut fields: Vec<_> = map.iter().map(|(k, v)| (k, JsValue(v))).collect();
                fields.sort_by_key(|(k, _)| js_index(k));
                serializer.collect_map(fields)
            }
            Value::Number(n) => {
                let text = decimal_string(n.as_f64().unwrap());
                serde_json::value::RawValue::from_string(text)
                    .map_err(serde::ser::Error::custom)?
                    .serialize(serializer)
            }
            other => other.serialize(serializer),
        }
    }
}

#[test]
fn binary_results_are_written_incrementally() {
    // Match the exact pretty JSON while bounding the largest individual write.
    struct Check<'a>(&'a [u8]);
    impl std::io::Write for Check<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            assert!(bytes.len() <= 1024);
            self.0 = self.0.strip_prefix(bytes).expect("unexpected SQL output");
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let bytes = (0..=255u8).cycle().take(16384).collect::<Vec<_>>();
    let details = json!({"a":[1e-6,1e21,9007199254740993_u64],"3":true,"1":null});
    let reference = json!([[{"data":[{"type":"Buffer","data":bytes},null],"details":details}],[]]);
    let expected = js_json(&reference, true);
    let mut row = Record::new();
    row.insert(
        "data".into(),
        Cell::Array(vec![Cell::Buffer(bytes), Cell::Json(Value::Null)]),
    );
    row.insert("details".into(), Cell::Json(details));
    let mut check = Check(expected.as_bytes());
    Rows::Multiple(vec![vec![row], vec![]])
        .write(&mut check)
        .unwrap();
    assert!(check.0.is_empty());
}

#[test]
fn json_column_escapes_are_local_to_each_cell() {
    let raw = r#"{"\udfff":"\ud800","1":"\u0000d800","s":"\\ud800","n":1e400}"#;
    let mut row = Record::new();
    row.insert(
        "data".into(),
        Cell::Array(vec![Cell::document(raw).unwrap()]),
    );
    row.insert("plain".into(), Cell::Json(json!("\0d800")));
    let mut out = Vec::new();
    Rows::Multiple(vec![vec![row]]).write(&mut out).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        r#"[
  [
    {
      "data": [
        {
          "1": "\u0000d800",
          "\udfff": "\ud800",
          "s": "\\ud800",
          "n": null
        }
      ],
      "plain": "\u0000d800"
    }
  ]
]"#
    );
    for invalid in [r#"{"s":"\ud800""#, r#"["\udfff",]"#, r#""\u123""#] {
        assert!(Cell::document(invalid).is_err());
    }
}
