use super::*;
use crate::google::response::{invalid_method, optional, present, rows};

pub(super) fn calendars(data: &Value) -> Result<()> {
    let list = rows(
        data,
        "items",
        "(await this.calendar.calendarList.list({\n        maxResults: Math.min(limit, 250)\n      })).data.items",
        r#"(cal) => ({
        id: required(cal.id, "ID in Google response"),
        summary: cal.summary || "",
        description: cal.description || void 0,
        accessRole: cal.accessRole || "",
        primary: cal.primary || !1,
        timeZone: cal.timeZone || void 0
      })"#,
    )?;
    for item in list {
        present(item, "cal.id")?;
        require_id(item)?;
    }
    Ok(())
}

pub(super) fn events(data: &Value) -> Result<()> {
    rows(
        data,
        "items",
        "response.data.items",
        "(event) => this.parseEvent(event)",
    )?
    .iter()
    .try_for_each(event)
}

pub(super) fn event(event: &Value) -> Result<()> {
    present(event, "event.id")?;
    require_id(event)?;
    for attendee in optional(
        &event["attendees"],
        "event.attendees",
        r#"(a) => ({
        email: required(a.email, "attendee email in Google response"),
        displayName: a.displayName || void 0,
        responseStatus: a.responseStatus || void 0,
        optional: a.optional || void 0,
        organizer: a.organizer || void 0,
        self: a.self || void 0,
        comment: a.comment || void 0
      })"#,
    )? {
        present(attendee, "a.email")?;
        require_field(&attendee["email"], "attendee email")?;
    }
    for reminder in optional(
        &event["reminders"]["overrides"],
        "event.reminders.overrides",
        r#"(r) => ({
          method: r.method,
          minutes: required(r.minutes, "reminder minutes in Google response")
        })"#,
    )? {
        present(reminder, "r.method")?;
        require_field(&reminder["minutes"], "reminder minutes")?;
    }
    for point in optional(
        &event["conferenceData"]["entryPoints"],
        "event.conferenceData.entryPoints",
        r#"(ep) => ({
          entryPointType: required(ep.entryPointType, "conference entry point type in Google response"),
          uri: required(ep.uri, "conference URI in Google response"),
          label: ep.label || void 0
        })"#,
    )? {
        present(point, "ep.entryPointType")?;
        require_field(&point["entryPointType"], "conference entry point type")?;
        require_field(&point["uri"], "conference URI")?;
    }
    Ok(())
}

pub(super) fn freebusy(data: &mut Value) -> Result<()> {
    present(data, "response.data.calendars")?;
    // Object.entries determines both the first validation failure and the
    // order of printed calendars. Normalize once before either operation.
    let Some(value) = data.get_mut("calendars") else {
        return Ok(());
    };
    if !value.is_object() {
        *value = js_object_fields(value).into_owned();
    }
    let calendars = value.as_object_mut().unwrap();
    if !calendars.keys().map(|k| js_index(k)).is_sorted() {
        let mut entries = std::mem::take(calendars).into_iter().collect::<Vec<_>>();
        entries.sort_by_key(|(k, _)| js_index(k));
        calendars.extend(entries);
    }
    for calendar in calendars.values() {
        for period in rows(
            calendar,
            "busy",
            "data.busy",
            r#"(b) => ({ start: required(b.start, "busy period start in Google response"), end: required(b.end, "busy period end in Google response") })"#,
        )? {
            present(period, "b.start")?;
            require_field(&period["start"], "busy period start")?;
            require_field(&period["end"], "busy period end")?;
        }
        for error in optional(
            &calendar["errors"],
            "data.errors",
            r#"(e) => ({ domain: e.domain || "", reason: e.reason || "" })"#,
        )? {
            present(error, "e.domain")?;
        }
    }
    Ok(())
}

pub(super) fn existing_emails(event: &Value) -> Result<std::collections::HashSet<String>> {
    let people = &event["attendees"];
    if js_truthy(people) && !people.is_array() {
        return Err(invalid_method(
            "existingAttendees.map",
            "(a) => a.email?.toLowerCase()",
        ));
    }
    let mut emails = std::collections::HashSet::new();
    for person in items(event, "attendees") {
        present(person, "a.email")?;
        match &person["email"] {
            Value::Null => (),
            Value::String(email) => {
                emails.insert(email.to_lowercase());
            }
            _ => return Err(invalid_method("a.email?.toLowerCase", "")),
        }
    }
    Ok(emails)
}

pub(super) fn self_index(event: &Value) -> Result<usize> {
    present(event, "event.data.attendees")?;
    let people = &event["attendees"];
    if people.as_str().is_some_and(|s| !s.is_empty()) || js_truthy(&people["length"]) {
        return Err(invalid_method(
            "event.data.attendees.findIndex",
            "(a) => a.self",
        ));
    }
    let rows = items(event, "attendees");
    if rows.is_empty() {
        return Err(invalid("Event has no attendees"));
    }
    for (i, p) in rows.iter().enumerate() {
        present(p, "a.self")?;
        if js_truthy(&p["self"]) {
            return Ok(i);
        }
    }
    Err(invalid("You are not an attendee of this event"))
}
