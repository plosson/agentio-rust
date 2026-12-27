use super::*;
use chrono::{Days, Utc};

fn reminders(a: &Args) -> Result<Vec<Value>> {
    let mut list = Vec::new();
    for spec in a.flags.get("reminder").into_iter().flatten() {
        let mut parts = spec.split(':');
        let method = parts.next().unwrap_or_default();
        let minutes = parts.next().unwrap_or_default();
        if !matches!(method, "popup" | "email") || minutes.is_empty() {
            return Err(invalid(format!(
                "Invalid reminder format: {spec}\nSuggestion: Use format: method:minutes (e.g., popup:30)"
            )));
        }
        list.push(json!({"method":method,"minutes":decimal_number(minutes)}));
    }
    Ok(list)
}

fn valid_time_zone(zone: &str) -> bool {
    zone.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && zone.split('/').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-+".contains(&c))
        })
        && !zone.eq_ignore_ascii_case("Factory")
        && dates::zone_data(zone).is_some()
}

// The reference checks these before resolving the profile or reading credentials.
pub fn prepare(a: &mut Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("create" | "update") => {
            prepare_description(a, "description", a.path[1] == "create")?;
            if a.has("attendee") && a.has("add-attendee") {
                return Err(invalid("Cannot use both --attendee and --add-attendee"));
            }
            reminders(a)?;
            if let Some(raw) = a.get("timezone")
                && !valid_time_zone(raw.trim_matches(js_space))
            {
                return Err(invalid(format!(
                    "\"{raw}\" is not an IANA time zone name\nSuggestion: Use a name such as Europe/Brussels, America/New_York or UTC (not an offset like +01:00)"
                )));
            }
        }
        Some("respond") => {
            let status = a.get("status").unwrap_or_default();
            let normalized = status.to_ascii_lowercase();
            if !matches!(normalized.as_str(), "accepted" | "declined" | "tentative") {
                return Err(invalid(format!(
                    "Invalid status: {status}\nSuggestion: Use: accepted, declined, or tentative"
                )));
            }
            a.flags.insert("status".into(), vec![normalized]);
        }
        Some("freebusy")
            if a.arg(0)?
                .split(',')
                .all(|s| s.trim_matches(js_space).is_empty()) =>
        {
            return Err(invalid("At least one calendar ID is required"));
        }
        _ => (),
    }
    Ok(())
}

fn range(a: &Args, search: bool) -> Result<(Option<String>, Option<String>)> {
    #[cfg(test)]
    let now = std::env::var("GOOGLE_CALENDAR_NOW")
        .ok()
        .map(|s| s.parse::<chrono::DateTime<Utc>>().unwrap())
        .unwrap_or_else(Utc::now);
    #[cfg(not(test))]
    let now = Utc::now();
    let now = dates::local_instant(now);
    let invalid_date = || Error("UNKNOWN_ERROR", "Invalid Date".into());
    let iso = |t: chrono::DateTime<chrono::FixedOffset>| {
        dates::iso_millis(t.timestamp_millis()).ok_or_else(invalid_date)
    };
    let local = |d| dates::local_datetime(d).ok_or_else(invalid_date);
    if a.has("today") || a.has("tomorrow") {
        let day = now.date_naive() + Days::new(u64::from(a.has("tomorrow") && !a.has("today")));
        let start = local(day.and_time(chrono::NaiveTime::MIN))?;
        let end = local(start.naive_local() + Days::new(1))?;
        return Ok((Some(iso(start)?), Some(iso(end)?)));
    }
    if let Some(n) = a.get("days").filter(|s| !s.is_empty()) {
        let days = decimal_number(n);
        if days.is_nan() || days <= 0. {
            return Ok((None, None));
        }
        if days > 100_000_000. {
            return Err(invalid_date());
        }
        // Keep ordinary ranges in their actual time zone rules. For far
        // future dates, retain one full cycle for projected DST rules and
        // restore skipped cycles only after resolving the local wall time.
        let days = days as i64;
        let cycles = (days / dates::CYCLE_DAYS - 1).max(0);
        let remaining = days - cycles * dates::CYCLE_DAYS;
        let date = now
            .naive_local()
            .checked_add_days(Days::new(remaining as u64))
            .ok_or_else(invalid_date)?;
        let end = local(date)?.timestamp_millis() + cycles * dates::CYCLE_MS;
        return Ok((
            Some(iso(now)?),
            Some(dates::iso_millis(end).ok_or_else(invalid_date)?),
        ));
    }
    let bound = |flag, default| match a.get(flag).filter(|v| !v.is_empty()) {
        Some(value) => Ok(Some(value.to_owned())),
        None if search => local(default).and_then(iso).map(Some),
        None => Ok(None),
    };
    Ok((
        bound("from", now.naive_local() - Days::new(30))?,
        bound("to", now.naive_local() + Days::new(90))?,
    ))
}

fn dt(v: &Value) -> String {
    if js_truthy(&v["dateTime"]) {
        js_label(&v["dateTime"])
    } else {
        field_or(v, "date", "")
    }
}
fn title(v: &Value) -> String {
    field_or(v, "summary", "(no title)")
}
fn print_list(v: &Value, calendars: bool) -> Result<()> {
    let rows = items(v, "items");
    if rows.is_empty() {
        println!(
            "{}",
            if calendars {
                "No calendars found"
            } else {
                "No events found"
            }
        );
        return Ok(());
    }
    println!(
        "{} ({})\n",
        if calendars { "Calendars" } else { "Events" },
        rows.len()
    );
    for (i, e) in rows.iter().enumerate() {
        if calendars {
            println!(
                "[{}] {}{}\n    ID: {}\n    Role: {}",
                i + 1,
                field_or(e, "summary", ""),
                if js_truthy(&e["primary"]) {
                    " [primary]"
                } else {
                    ""
                },
                js_field(e, "id"),
                field_or(e, "accessRole", "")
            );
            optional_field(e, "timeZone", "    Timezone");
            if js_truthy(&e["description"]) {
                println!(
                    "    > {}",
                    super::response::preview(&e["description"], 80, "cal.description")?
                );
            }
        } else {
            println!(
                "[{}] {}\n    {}\n    Start: {}\n    End: {}",
                i + 1,
                js_field(e, "id"),
                title(e),
                dt(&e["start"]),
                dt(&e["end"])
            );
            optional_field(e, "location", "    Location");
            let n = items(e, "attendees").len();
            if n > 0 {
                println!("    Attendees: {n}");
            }
            optional_field(e, "hangoutLink", "    Meet");
        }
        println!();
    }
    if !calendars && js_truthy(&v["nextPageToken"]) {
        println!(
            "(more results available, use --page {})",
            js_field(v, "nextPageToken")
        );
    }
    Ok(())
}
fn print_event(e: &Value, created: bool) -> Result<()> {
    if created {
        println!("Event created");
    }
    println!("ID: {}\nSummary: {}", js_field(e, "id"), title(e));
    if !created && e["eventType"] != "default" {
        optional_field(e, "eventType", "Type");
    }
    println!("Start: {}\nEnd: {}", dt(&e["start"]), dt(&e["end"]));
    if !created {
        optional_field(&e["start"], "timeZone", "Timezone");
        for (k, label) in [
            ("location", "Location"),
            ("description", "Description"),
            ("colorId", "Color"),
        ] {
            optional_field(e, k, label);
        }
        if e["visibility"] != "default" {
            optional_field(e, "visibility", "Visibility");
        }
        if e["transparency"] == "transparent" {
            println!("Show as: free");
        }
        let attendees = items(e, "attendees");
        if !attendees.is_empty() {
            println!("\nAttendees ({}):", attendees.len());
            for person in attendees {
                let mut suffix = String::new();
                for (field, s) in [
                    ("optional", " (optional)"),
                    ("organizer", " [organizer]"),
                    ("self", " [you]"),
                ] {
                    if js_truthy(&person[field]) {
                        suffix.push_str(s);
                    }
                }
                println!(
                    "  {} - {}{suffix}",
                    js_field(person, "email"),
                    field_or(person, "responseStatus", "unknown")
                );
            }
        }
        let rules = items(e, "recurrence");
        if !rules.is_empty() {
            println!("Recurrence: {}", js_join(rules, "; "));
        } else if e["recurrence"].as_str().is_some_and(|s| !s.is_empty())
            || js_truthy(&e["recurrence"]["length"])
        {
            let err = super::response::invalid_method("event.recurrence.join", r#""; ""#);
            return Err(Error("UNKNOWN_ERROR", err.1));
        }
        let r = &e["reminders"];
        if js_truthy(&r["useDefault"]) {
            println!("Reminders: (calendar default)");
        } else if !items(r, "overrides").is_empty() {
            println!(
                "Reminders: {}",
                items(r, "overrides")
                    .iter()
                    .map(|r| format!("{}:{}m", js_field(r, "method"), js_field(r, "minutes")))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    optional_field(e, "hangoutLink", "Meet");
    if !created {
        for item in items(&e["conferenceData"], "entryPoints") {
            if item["entryPointType"] == "video" {
                println!("Video: {}", js_field(item, "uri"));
            }
        }
    }
    optional_field(e, "htmlLink", "Link");
    Ok(())
}
mod decode;
mod edit;
pub(super) use decode::View;
mod response;

fn write_error(operation: &str, error: Error) -> Error {
    match error {
        Error("API_ERROR", msg) => {
            Error("API_ERROR", format!("Failed to {operation} event: {msg}"))
        }
        other => other,
    }
}

struct CalendarApi<'a> {
    client: &'a Client<'a>,
    op: &'a str,
    event_id: Option<&'a str>,
}
impl CalendarApi<'_> {
    fn call(&self, method: &str, path: &str, payload: impl services::JsonBody) -> Result<Value> {
        let fields = match self.op {
            "calendars" => SdkFields::Items(&[
                "id",
                "summary",
                "primary",
                "accessRole",
                "timeZone",
                "description",
            ]),
            "events" | "search" => SdkFields::Calendar(View::Events),
            "get" | "create" | "update" | "respond" => SdkFields::Calendar(View::Event),
            "freebusy" => SdkFields::Calendar(View::FreeBusy),
            _ => SdkFields::All,
        };
        let reply = self
            .client
            .request_decoded(method, path, payload, fields)
            .map_err(|(_, _, e)| e);
        self.checked(method, reply)
    }
    fn edit_source(&self, path: &str, fields: &[&str]) -> Result<edit::Source> {
        let reply = self
            .client
            .request_decoded("GET", path, Value::Null, SdkFields::JsonSource)
            .map_err(|(_, _, e)| e);
        let source = self.checked("GET", reply)?;
        edit::Source::read(&source, fields).map_err(|e| {
            write_error(
                if self.op == "respond" {
                    "respond to"
                } else {
                    "update"
                },
                e,
            )
        })
    }
    fn checked(&self, method: &str, reply: Result<Value>) -> Result<Value> {
        reply
            .and_then(|mut data| {
                // Update and RSVP read the raw event to build a patch.
                // Only parse the event returned by the final write.
                match (self.op, method) {
                    ("calendars", _) => response::calendars(&data)?,
                    ("events" | "search", _) => response::events(&data)?,
                    ("get", _) | ("create", "POST") | ("update" | "respond", "PATCH") => {
                        response::event(&data)?
                    }
                    ("freebusy", _) => response::freebusy(&mut data)?,
                    _ => {}
                }
                Ok(data)
            })
            .map_err(|Error(code, msg)| {
                if matches!(code, "UNKNOWN_ERROR" | Error::LABELLED_UNKNOWN)
                    && matches!(self.op, "update" | "respond")
                {
                    return Error(code, msg);
                }
                if code == "NOT_FOUND"
                    && let Some(id) = self.event_id
                {
                    return Error("NOT_FOUND", format!("Event not found: {id}"));
                }
                let prefix = match self.op {
                    "create" => "Failed to create event",
                    "update" => "Failed to update event",
                    "delete" => "Failed to delete event",
                    "respond" => "Failed to respond to event",
                    _ => "Calendar API error",
                };
                Error("API_ERROR", format!("{prefix}: {msg}"))
            })
    }
    fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, Value::Null)
    }
}

fn calendar_zone(client: &CalendarApi, calendar: &str, id: &str) -> Result<Value> {
    const HINT: &str = "\nSuggestion: Pass --timezone <IANA name>, e.g. --timezone Europe/Brussels";
    let read = |path: &str, field: &str, expression: &str| -> Result<Option<Value>> {
        let data = client
            .client
            .get_fields(path, &[field])
            .and_then(|data| {
                // Only a missing or falsy field triggers the account fallback.
                // A null response must stop the write.
                super::response::present(&data, expression)?;
                Ok(data)
            })
            .map_err(|Error(code, msg)| {
                if code == "NOT_FOUND" {
                    Error("NOT_FOUND", format!("Calendar not found: {id}"))
                } else {
                    Error(
                        "API_ERROR",
                        format!("Could not read the time zone of calendar {id}: {msg}{HINT}"),
                    )
                }
            })?;
        Ok(js_truthy(&data[field]).then(|| data[field].clone()))
    };
    if let Some(zone) = read(calendar, "timeZone", "calendar.data.timeZone")? {
        return Ok(zone);
    }
    read("/users/me/settings/timezone", "value", "setting.data.value")?
        .ok_or_else(|| Error("API_ERROR", format!("Calendar {id} has no time zone{HINT}")))
}

fn event_body(
    client: &CalendarApi,
    a: &Args,
    calendar: &str,
    calendar_id: &str,
    path: &str,
    create: bool,
) -> Result<edit::Body> {
    let mut body = json!({});
    for (flag, k) in [
        ("summary", "summary"),
        ("location", "location"),
        ("description", "description"),
        ("color", "colorId"),
        ("visibility", "visibility"),
    ] {
        if let Some(v) = a.get(flag)
            && !(v.is_empty() && (flag == "visibility" || (create && flag == "color")))
        {
            body[k] = v.into();
        }
    }
    match a.get("show-as") {
        Some("free") => body["transparency"] = "transparent".into(),
        Some("busy") => body["transparency"] = "opaque".into(),
        _ => (),
    }
    let all_day = a.has("all-day");
    let start = a.get("from").filter(|v| create || !v.is_empty());
    let end = a.get("to").filter(|v| create || !v.is_empty());
    let mut tz = a
        .get("timezone")
        .map(|s| Value::from(s.trim_matches(js_space)));
    let needs_current = a.has("add-attendee")
        || a.has("rrule")
        || (tz.is_some() && (start.is_none() || end.is_none()))
        || (!all_day && (start.is_some() || end.is_some()) && tz.is_none());
    let mut source = if !create && needs_current {
        // Only a merge reuses existing attendees. A time-only edit must
        // still work when unrelated guest metadata exceeds the JSON limit.
        let mut fields = Vec::new();
        if a.has("add-attendee") {
            fields.push("attendees");
        }
        if tz.is_none() && !all_day {
            fields.extend(["start", "end", "recurrence"]);
        } else if tz.is_some() {
            if start.is_none() {
                fields.push("start");
            }
            if end.is_none() {
                fields.push("end");
            }
        }
        client.edit_source(path, &fields)?
    } else {
        edit::Source::default()
    };
    let current = &source.data;
    let rules = &current["recurrence"];
    let recurring = a.has("rrule")
        || rules.as_array().is_some_and(|v| !v.is_empty())
        || rules.as_str().is_some_and(|v| !v.is_empty())
        || js_truthy(&rules["length"]);
    let timed = [start, end].into_iter().flatten().any(|s| s.contains('T'));
    if tz.is_none() && !all_day && recurring && (!create || timed) {
        tz = Some(match &current["start"]["timeZone"] {
            zone if js_truthy(zone) => zone.clone(),
            _ => calendar_zone(client, calendar, calendar_id)?,
        });
    }
    for (input, k) in [(start, "start"), (end, "end")] {
        if let Some(v) = input.map(|s| s.trim_matches(js_space)) {
            if all_day || !v.contains('T') {
                body[k] = json!({"date":v.split('T').next().unwrap()});
            } else {
                body[k] = json!({"dateTime":v});
                if let Some(zone) = &tz {
                    body[k]["timeZone"] = zone.clone();
                }
            }
        } else if let Some(zone) = &tz
            && js_truthy(&current[k]["dateTime"])
        {
            body[k] = json!({"dateTime":current[k]["dateTime"],"timeZone":zone});
        }
    }
    if let Some(rules) = a.flags.get("rrule") {
        body["recurrence"] = json!(rules);
    }
    if let Some(emails) = a.flags.get("attendee") {
        body["attendees"] = json!(
            emails
                .iter()
                .map(|email| json!({"email":email}))
                .collect::<Vec<_>>()
        );
    }
    if let Some(emails) = a.flags.get("add-attendee") {
        let existing = response::existing_emails(current).map_err(|e| write_error("update", e))?;
        for email in emails {
            if !existing.contains(&email.to_lowercase()) {
                source.add(email)?;
            }
        }
    }
    if a.has("reminder") {
        body["reminders"] = json!({"useDefault":false,"overrides":reminders(a)?});
    }
    if a.has("with-meet") {
        body["conferenceData"] = json!({"createRequest":{"requestId":format!("agentio-{}",chrono::Utc::now().timestamp_millis()),"conferenceSolutionKey":{"type":"hangoutsMeet"}}});
    }
    if a.has("add-attendee") {
        source.patch(body)
    } else {
        Ok(edit::Body::Event(body))
    }
}
pub fn run(ctx: &Context) -> Result<()> {
    execute(
        ctx,
        &Client::new(ctx, "https://www.googleapis.com/calendar/v3"),
    )
}
pub(super) fn execute(ctx: &Context, client: &Client) -> Result<()> {
    let a = ctx.args;
    let op = ctx.op();
    let client = &CalendarApi {
        client,
        op: &op,
        event_id: a.pos.get(1).map(String::as_str),
    };
    // Only events and create use a falsy positional ID as the primary
    // calendar. Never redirect a required event target to another calendar.
    let id = match op.as_str() {
        "search" => a.get("calendar").unwrap_or("primary"),
        "events" | "create" => a
            .pos
            .first()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("primary"),
        "get" | "update" | "respond" | "delete" => a.arg(0)?,
        _ => "primary",
    };
    let calendar = format!("/calendars/{}", enc(id));
    let events = format!("{calendar}/events");
    let path = if let Some(e) = a.pos.get(1) {
        format!("{events}/{}", enc(e))
    } else {
        events.clone()
    };
    let mut params = vec![];
    match op.as_str() {
        "calendars" => print_list(
            &client.get(&format!(
                "/users/me/calendarList?maxResults={}",
                limit(a, 100, 250)
            ))?,
            true,
        )?,
        "events" | "search" => {
            let search = op == "search";
            let (start, end) = range(a, search)?;
            params.extend([
                ("singleEvents", "true".into()),
                ("orderBy", "startTime".into()),
                ("maxResults", limit(a, if search { 25 } else { 10 }, 250)),
            ]);
            if let Some(v) = start {
                params.push(("timeMin", v));
            }
            if let Some(v) = end {
                params.push(("timeMax", v));
            }
            if let Some(q) = if search {
                Some(a.arg(0)?)
            } else {
                a.get("query")
            }
            .filter(|q| !q.is_empty())
            {
                params.push(("q", q.into()));
            }
            print_list(&client.get(&query(&events, &params))?, false)?;
        }
        "get" => print_event(&client.get(&path)?, false)?,
        "create" | "update" | "delete" => {
            ctx.writable(&format!("{op} event"))?;
            params.push(("sendUpdates", a.get("send-updates").unwrap_or("all").into()));
            if op == "delete" {
                client.call("DELETE", &query(&path, &params), Value::Null)?;
                println!("Event deleted\nCalendar: {id}\nEvent ID: {}", a.arg(1)?);
            } else {
                let create = op == "create";
                let body = event_body(client, a, &calendar, id, &path, create)?;
                if a.has("with-meet") {
                    params.push(("conferenceDataVersion", "1".into()));
                }
                print_event(
                    &client.call(
                        if create { "POST" } else { "PATCH" },
                        &query(&path, &params),
                        body,
                    )?,
                    create,
                )?;
            }
        }
        "respond" => {
            ctx.writable("respond to event")?;
            let status = a
                .get("status")
                .filter(|s| matches!(*s, "accepted" | "declined" | "tentative"))
                .ok_or_else(|| invalid("Invalid response status"))?;
            let current = client.edit_source(&path, &["attendees"])?;
            let index =
                response::self_index(&current.data).map_err(|e| write_error("respond to", e))?;
            let person = &current.data["attendees"][index];
            if js_truthy(&person["organizer"]) {
                return Err(invalid(
                    "Cannot respond to your own event (you are the organizer)",
                ));
            }
            let body = current.respond(index, status, a.get("comment"))?;
            let event = client.call("PATCH", &path, body)?;
            println!("Response updated: {status}\nEvent: {}", title(&event));
            optional_field(&event, "htmlLink", "Link");
        }
        "freebusy" => {
            let ids = a
                .arg(0)?
                .split(',')
                .map(|s| s.trim_matches(js_space))
                .filter(|s| !s.is_empty())
                .map(|id| json!({"id":id}))
                .collect::<Vec<_>>();
            if ids.is_empty() {
                return Err(invalid("At least one calendar ID is required"));
            }
            let out = client.call(
                "POST",
                "/freeBusy",
                json!({"timeMin":a.get("from"),"timeMax":a.get("to"),"items":ids}),
            )?;
            let Some(cal) = out["calendars"].as_object().filter(|c| !c.is_empty()) else {
                println!("No free/busy data");
                return Ok(());
            };
            println!("Free/Busy Information\n");
            for (id, v) in cal {
                println!("Calendar: {id}");
                for e in items(v, "errors") {
                    println!("  Error: {}", field_or(e, "reason", ""));
                }
                let busy = items(v, "busy");
                if busy.is_empty() {
                    println!("  (no busy periods)");
                }
                for period in busy {
                    println!(
                        "  Busy: {} - {}",
                        js_field(period, "start"),
                        js_field(period, "end")
                    );
                }
                println!();
            }
        }
        _ => return Err(invalid("Unknown Calendar operation")),
    }
    Ok(())
}
