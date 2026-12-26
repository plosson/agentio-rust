//! SQLite BLOBs appear as Uint8Array objects in Bun's JSON output. Keep
//! the bytes compact until the entire script succeeds, including statements
//! after the displayed result set.
use super::*;
use sqlx::sqlite::SqliteRow;
use std::io::Write;

enum Cell {
    Scalar(Value),
    Blob(Vec<u8>),
}

#[derive(Default)]
pub(super) struct Rows {
    columns: Vec<(String, usize)>,
    rows: Vec<Vec<Cell>>,
}

impl Rows {
    pub fn push(&mut self, row: &SqliteRow) -> Result<()> {
        if self.rows.is_empty() {
            // Duplicate names keep their first position and last value.
            // Numeric properties precede the remaining names in JS.
            let mut positions = std::collections::HashMap::new();
            let mut columns = Vec::new();
            for (i, col) in row.columns().iter().enumerate() {
                let name = col.name();
                let index = *positions.entry(name).or_insert(columns.len());
                if index == columns.len() {
                    columns.push((name, i));
                } else {
                    columns[index].1 = i;
                }
            }
            columns.sort_by_key(|(name, _)| js_index(name));
            self.columns = columns
                .into_iter()
                .map(|(name, i)| (serde_json::to_string(name).unwrap(), i))
                .collect();
        }
        let mut cells = Vec::with_capacity(self.columns.len());
        for &(_, i) in &self.columns {
            let raw = row.try_get_raw(i).map_err(failure)?;
            cells.push(if !raw.is_null() && raw.type_info().name() == "BLOB" {
                Cell::Blob(row.try_get(i).map_err(failure)?)
            } else {
                Cell::Scalar(sqlite(row, i)?)
            });
        }
        self.rows.push(cells);
        Ok(())
    }

    pub fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        if self.rows.is_empty() {
            return out.write_all(b"[]");
        }
        out.write_all(b"[")?;
        for (r, cells) in self.rows.iter().enumerate() {
            if r > 0 {
                out.write_all(b",")?;
            }
            out.write_all(b"\n  {")?;
            for (i, ((name, _), cell)) in self.columns.iter().zip(cells).enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                write!(out, "\n    {name}: ")?;
                match cell {
                    Cell::Scalar(value) => out.write_all(js_json(value, false).as_bytes())?,
                    Cell::Blob(bytes) => {
                        out.write_all(b"{")?;
                        for (index, byte) in bytes.iter().enumerate() {
                            if index > 0 {
                                out.write_all(b",")?;
                            }
                            write!(out, "\n      \"{index}\": {byte}")?;
                        }
                        if !bytes.is_empty() {
                            out.write_all(b"\n    ")?;
                        }
                        out.write_all(b"}")?;
                    }
                }
            }
            out.write_all(b"\n  }")?;
        }
        out.write_all(b"\n]")
    }
}
