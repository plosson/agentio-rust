//! Calendar PATCH replaces the entire guest list. Keep the provider's JSON
//! for each attendee alongside the few fields needed to identify guests.
use super::*;
use crate::google::response::RawObject;
use crate::services::fields::Shape;
use serde_json::value::{RawValue, to_raw_value};

fn invalid_edit(_: serde_json::Error) -> Error {
    Error(
        "API_ERROR",
        "Could not decode the Google response needed for this edit".into(),
    )
}

#[derive(Default)]
pub(super) struct Source {
    pub data: Value,
    guests: Vec<Box<RawValue>>,
}

impl Source {
    pub fn read(source: &Value, keys: &[&str]) -> Result<Self> {
        let raw = source
            .as_str()
            .ok_or_else(|| SdkFields::JsonSource.decode_error())?
            .trim_start();
        if !raw.starts_with('{') {
            return Ok(Self {
                data: parse_bounded(raw.as_bytes()).map_err(invalid_edit)?,
                ..Self::default()
            });
        }
        let object: RawObject<'_> = serde_json::from_str(raw).map_err(invalid_edit)?;
        let mut data = json!({});
        let mut guests = vec![];
        let fields = SdkFields::Object(keys);
        for &key in keys {
            let Some(value) = object.get(key) else {
                continue;
            };
            data[key] = match key {
                // Bun checks recurrence.length and uses the start zone for
                // both endpoints. No rule text or end zone enters the patch.
                "recurrence" => Shape::Length.read(value.get()).map_err(invalid_edit)?,
                "start" => fields.object(value, |time| {
                    fields.select(time, &["dateTime", "timeZone"])
                })?,
                "end" => fields.object(value, |time| fields.select(time, &["dateTime"]))?,
                "attendees" if value.get().starts_with('[') => {
                    let rows: Vec<&RawValue> =
                        serde_json::from_str(value.get()).map_err(invalid_edit)?;
                    let mut people = Vec::with_capacity(rows.len());
                    for row in rows {
                        people.push(fields.object(row, |person| {
                            fields.select(person, &["email", "self", "organizer"])
                        })?);
                        // Preserve isolated UTF-16 escapes. Bun stringifies
                        // overflowing numbers as null. Deeper, already validated
                        // metadata can pass through without a recursive tree.
                        let guest = match JsonDocument::parse(row.get(), false) {
                            Ok(doc) => {
                                RawValue::from_string(doc.render(false)).map_err(invalid_edit)?
                            }
                            Err(_) => row.to_owned(),
                        };
                        guests.push(guest);
                    }
                    Value::Array(people)
                }
                _ => parse_bounded(value.get().as_bytes()).map_err(invalid_edit)?,
            };
        }
        Ok(Self { data, guests })
    }

    pub fn add(&mut self, email: &str) -> Result<()> {
        self.guests.push(
            to_raw_value(&json!({"email":email,"responseStatus":"needsAction"}))
                .map_err(invalid_edit)?,
        );
        Ok(())
    }

    pub fn respond(mut self, index: usize, status: &str, comment: Option<&str>) -> Result<Body> {
        let mut guest: indexmap::IndexMap<String, Box<RawValue>> =
            serde_json::from_str(self.guests[index].get()).map_err(invalid_edit)?;
        guest.insert(
            "responseStatus".into(),
            to_raw_value(status).map_err(invalid_edit)?,
        );
        if let Some(text) = comment.filter(|s| !s.is_empty()) {
            guest.insert("comment".into(), to_raw_value(text).map_err(invalid_edit)?);
        }
        self.guests[index] = to_raw_value(&guest).map_err(invalid_edit)?;
        self.patch(json!({}))
    }

    pub fn patch(self, body: Value) -> Result<Body> {
        let mut fields = indexmap::IndexMap::new();
        let Value::Object(object) = body else {
            return Err(SdkFields::JsonSource.decode_error());
        };
        for (name, value) in object {
            fields.insert(name, to_raw_value(&value).map_err(invalid_edit)?);
        }
        fields.insert(
            "attendees".into(),
            to_raw_value(&self.guests).map_err(invalid_edit)?,
        );
        Ok(Body::Patch(
            serde_json::to_string(&fields).map_err(invalid_edit)?,
        ))
    }
}

pub(super) enum Body {
    Event(Value),
    Patch(String),
}

impl services::JsonBody for Body {
    fn json_body(&self) -> Option<String> {
        match self {
            Self::Event(value) => value.json_body(),
            Self::Patch(text) => Some(text.clone()),
        }
    }
}
