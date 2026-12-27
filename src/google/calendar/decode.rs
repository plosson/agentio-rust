// Recover fields from otherwise valid responses with unrepresentable
// metadata. Edit sources must still retain entire attendee objects so an
// RSVP or guest addition cannot overwrite fields that the CLI never prints.
use super::*;
use crate::google::response::RawObject;

#[derive(Clone, Copy)]
pub(in crate::google) enum View<'a> {
    Edit(&'a [&'a str]),
    Event,
    Events,
    FreeBusy,
}

impl View<'_> {
    fn time(self, raw: &serde_json::value::RawValue) -> Result<Value> {
        let fields = SdkFields::Calendar(self);
        fields.object(raw, |time| {
            fields.select(time, &["date", "dateTime", "timeZone"])
        })
    }

    fn event(self, row: &RawObject<'_>) -> Result<Value> {
        let fields = SdkFields::Calendar(self);
        let mut data = fields.select(
            row,
            &[
                "id",
                "summary",
                "location",
                "description",
                "eventType",
                "colorId",
                "visibility",
                "transparency",
                "recurrence",
                "hangoutLink",
                "htmlLink",
            ],
        )?;
        for key in ["start", "end"] {
            if let Some(raw) = row.get(key) {
                data[key] = self.time(raw)?;
            }
        }
        if let Some(raw) = row.get("attendees") {
            data["attendees"] = fields.rows(raw, |person| {
                fields.select(
                    person,
                    &["email", "responseStatus", "optional", "organizer", "self"],
                )
            })?;
        }
        if let Some(raw) = row.get("reminders") {
            data["reminders"] = fields.object(raw, |reminders| {
                let mut selected = fields.select(reminders, &["useDefault"])?;
                if let Some(rows) = reminders.get("overrides") {
                    selected["overrides"] =
                        fields.rows(rows, |entry| fields.select(entry, &["method", "minutes"]))?;
                }
                Ok(selected)
            })?;
        }
        if let Some(raw) = row.get("conferenceData") {
            data["conferenceData"] = fields.object(raw, |conference| {
                let mut selected = json!({});
                if let Some(rows) = conference.get("entryPoints") {
                    selected["entryPoints"] = fields.rows(rows, |entry| {
                        fields.select(entry, &["entryPointType", "uri"])
                    })?;
                }
                Ok(selected)
            })?;
        }
        Ok(data)
    }

    fn availability(self, row: &RawObject<'_>) -> Result<Value> {
        let fields = SdkFields::Calendar(self);
        let mut data = json!({});
        if let Some(rows) = row.get("busy") {
            data["busy"] = fields.rows(rows, |period| fields.select(period, &["start", "end"]))?;
        }
        if let Some(rows) = row.get("errors") {
            data["errors"] = fields.rows(rows, |err| fields.select(err, &["reason"]))?;
        }
        Ok(data)
    }

    pub(in crate::google) fn recover(self, object: &RawObject<'_>) -> Result<Value> {
        let fields = SdkFields::Calendar(self);
        match self {
            Self::Edit(keys) => {
                let mut data = json!({});
                for &key in keys {
                    if let Some(raw) = object.get(key) {
                        data[key] = match key {
                            "start" | "end" => self.time(raw)?,
                            // A PATCH replaces the attendees array. Never
                            // discard unknown fields when reusing it.
                            _ => parse_bounded(raw.get().as_bytes())
                                .map_err(|_| fields.decode_error())?,
                        };
                    }
                }
                Ok(data)
            }
            Self::Event => self.event(object),
            Self::Events => {
                let mut data = fields.select(object, &["nextPageToken"])?;
                if let Some(rows) = object.get("items") {
                    data["items"] = fields.rows(rows, |event| self.event(event))?;
                }
                Ok(data)
            }
            Self::FreeBusy => {
                let mut data = json!({});
                if let Some(raw) = object.get("calendars") {
                    data["calendars"] = if raw.get().starts_with('[') {
                        fields.rows(raw, |row| self.availability(row))?
                    } else {
                        fields.object(raw, |calendars| {
                            let mut result = json!({});
                            for (name, row) in calendars {
                                result[name] =
                                    fields.object(row, |entry| self.availability(entry))?;
                            }
                            Ok(result)
                        })?
                    };
                }
                Ok(data)
            }
        }
    }
}
