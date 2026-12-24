use super::*;
use chrono::{Days, Local, SecondsFormat};
use std::io::IsTerminal;

// Commander passes strings through to JavaScript's parseInt(value, 10).
fn decimal(value: &str) -> Option<i64> {
    let v = value.trim_start();
    let sign = usize::from(v.starts_with(['+', '-']));
    let digits = v[sign..].bytes().take_while(u8::is_ascii_digit).count();
    v[..sign + digits].parse().ok()
}

fn limit(a: &Args, default: i64) -> String {
    match a.get("limit") {
        None => default.to_string(),
        Some(s) => decimal(s)
            .map(|n| n.min(250).to_string())
            .unwrap_or_else(|| "NaN".into()),
    }
}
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
        list.push(json!({"method":method,"minutes":decimal(minutes)}));
    }
    Ok(list)
}

// The reference checks these before resolving the profile or reading credentials.
pub fn validate(a: &Args) -> Result<()> {
    match a.path.get(1).map(String::as_str) {
        Some("create" | "update") => {
            if a.has("attendee") && a.has("add-attendee") {
                return Err(invalid("Cannot use both --attendee and --add-attendee"));
            }
            reminders(a)?;
            if let Some(raw) = a.get("timezone") {
                let zone = raw.trim();
                if !zone.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    || !zone.split('/').all(|segment| {
                        !segment.is_empty()
                            && segment
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"_-+".contains(&c))
                    })
                    || jiff_tzdb::get(zone).is_none()
                {
                    return Err(invalid(format!(
                        "\"{raw}\" is not an IANA time zone name\nSuggestion: Use a name such as Europe/Brussels, America/New_York or UTC (not an offset like +01:00)"
                    )));
                }
            }
        }
        Some("respond") => {
            let status = a.get("status").unwrap_or_default();
            if !matches!(status, "accepted" | "declined" | "tentative") {
                return Err(invalid(format!(
                    "Invalid status: {status}\nSuggestion: Use: accepted, declined, or tentative"
                )));
            }
        }
        Some("freebusy") if a.arg(0)?.split(',').all(|s| s.trim().is_empty()) => {
            return Err(invalid("At least one calendar ID is required"));
        }
        _ => (),
    }
    Ok(())
}

fn range(a: &Args, search: bool) -> Result<(Option<String>, Option<String>)> {
    let now = Local::now();
    let iso = |t: chrono::DateTime<Local>| t.to_utc().to_rfc3339_opts(SecondsFormat::Millis, true);
    if a.has("today") || a.has("tomorrow") {
        use chrono::TimeZone;
        let day = now.date_naive() + Days::new(u64::from(a.has("tomorrow") && !a.has("today")));
        let midnight = |d: chrono::NaiveDate| {
            Local
                .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
                .earliest()
                .map(iso)
        };
        return Ok((midnight(day), midnight(day + Days::new(1))));
    }
    if let Some(n) = a.get("days").filter(|s| !s.is_empty()) {
        let Some(days) = decimal(n).filter(|n| *n > 0) else {
            return Ok((None, None));
        };
        let days = days as u64;
        let end = now
            .checked_add_days(Days::new(days))
            .ok_or_else(|| invalid("Date out of range"))?;
        return Ok((Some(iso(now)), Some(iso(end))));
    }
    let from = a
        .get("from")
        .filter(|v| !v.is_empty())
        .map(String::from)
        .or_else(|| search.then(|| iso(now - Days::new(30))));
    let to = a
        .get("to")
        .filter(|v| !v.is_empty())
        .map(String::from)
        .or_else(|| search.then(|| iso(now + Days::new(90))));
    Ok((from, to))
}
fn dt(v: &Value) -> &str {
    v["dateTime"].as_str().unwrap_or_else(|| text(v, "date"))
}
fn title(v: &Value) -> &str {
    v["summary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("(no title)")
}
fn print_list(v: &Value, calendars: bool) {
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
        return;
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
                text(e, "summary"),
                if e["primary"] == true {
                    " [primary]"
                } else {
                    ""
                },
                text(e, "id"),
                text(e, "accessRole")
            );
            opt(e, "timeZone", "    Timezone");
            let desc = text(e, "description");
            if !desc.is_empty() {
                println!(
                    "    > {}{}",
                    String::from_utf16_lossy(&desc.encode_utf16().take(80).collect::<Vec<_>>()),
                    if desc.encode_utf16().count() > 80 {
                        "..."
                    } else {
                        ""
                    }
                );
            }
        } else {
            println!(
                "[{}] {}\n    {}\n    Start: {}\n    End: {}",
                i + 1,
                text(e, "id"),
                title(e),
                dt(&e["start"]),
                dt(&e["end"])
            );
            opt(e, "location", "    Location");
            let n = items(e, "attendees").len();
            if n > 0 {
                println!("    Attendees: {n}");
            }
            opt(e, "hangoutLink", "    Meet");
        }
        println!();
    }
    if !calendars && let Some(p) = v["nextPageToken"].as_str().filter(|v| !v.is_empty()) {
        println!("(more results available, use --page {p})");
    }
}
fn print_event(e: &Value, created: bool) {
    if created {
        println!("Event created");
    }
    println!("ID: {}\nSummary: {}", text(e, "id"), title(e));
    if !created && e["eventType"] != "default" {
        opt(e, "eventType", "Type");
    }
    println!("Start: {}\nEnd: {}", dt(&e["start"]), dt(&e["end"]));
    if !created {
        opt(&e["start"], "timeZone", "Timezone");
        for (k, label) in [
            ("location", "Location"),
            ("description", "Description"),
            ("colorId", "Color"),
        ] {
            opt(e, k, label);
        }
        if e["visibility"] != "default" {
            opt(e, "visibility", "Visibility");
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
                    if person[field] == true {
                        suffix.push_str(s);
                    }
                }
                println!(
                    "  {} - {}{suffix}",
                    text(person, "email"),
                    person["responseStatus"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .unwrap_or("unknown")
                );
            }
        }
        let rules = items(e, "recurrence")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        if !rules.is_empty() {
            println!("Recurrence: {}", rules.join("; "));
        }
        let r = &e["reminders"];
        if r["useDefault"] == true {
            println!("Reminders: (calendar default)");
        } else if !items(r, "overrides").is_empty() {
            println!(
                "Reminders: {}",
                items(r, "overrides")
                    .iter()
                    .map(|r| format!("{}:{}m", text(r, "method"), r["minutes"]))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    opt(e, "hangoutLink", "Meet");
    if !created {
        for item in items(&e["conferenceData"], "entryPoints") {
            if item["entryPointType"] == "video" {
                opt(item, "uri", "Video");
            }
        }
    }
    opt(e, "htmlLink", "Link");
}
struct CalendarApi<'a> {
    client: &'a Client<'a>,
    op: &'a str,
    event_id: Option<&'a str>,
}
impl CalendarApi<'_> {
    fn request(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        let mut response = services::request_raw(
            method,
            &format!("{}{path}", self.client.base),
            Some(self.client.token),
            payload,
        )?;
        let status = response.status();
        if status.as_u16() == 204 {
            return Ok(Value::Null);
        }
        let data = response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_json::<Value>();
        if !status.is_success() {
            let message = data
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(String::from))
                .filter(|s| !s.is_empty() && !s.contains(self.client.token))
                .unwrap_or_else(|| format!("Service returned HTTP {}", status.as_u16()));
            return Err(Error(
                if status.as_u16() == 404 {
                    "NOT_FOUND"
                } else {
                    "API_ERROR"
                },
                message,
            ));
        }
        data.map_err(|_| Error("API_ERROR", "Invalid JSON response".into()))
    }
    fn call(&self, method: &str, path: &str, payload: Value) -> Result<Value> {
        self.request(method, path, payload)
            .map_err(|Error(code, msg)| {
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

fn calendar_zone(client: &CalendarApi, calendar: &str, id: &str) -> Result<String> {
    const HINT: &str = "\nSuggestion: Pass --timezone <IANA name>, e.g. --timezone Europe/Brussels";
    let read = |path: &str, field: &str| -> Result<Option<String>> {
        let data = client
            .request("GET", path, Value::Null)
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
        Ok(data[field]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(String::from))
    };
    if let Some(zone) = read(calendar, "timeZone")? {
        return Ok(zone);
    }
    read("/users/me/settings/timezone", "value")?
        .ok_or_else(|| Error("API_ERROR", format!("Calendar {id} has no time zone{HINT}")))
}

fn event_body(
    client: &CalendarApi,
    a: &Args,
    calendar: &str,
    path: &str,
    create: bool,
) -> Result<Value> {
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
    if (!a.has("description") || (create && a.get("description") == Some("")))
        && !std::io::stdin().is_terminal()
    {
        let desc = std::io::read_to_string(std::io::stdin())?;
        if !desc.trim().is_empty() {
            body["description"] = desc.trim().into();
        }
    }
    match a.get("show-as") {
        Some("free") => body["transparency"] = "transparent".into(),
        Some("busy") => body["transparency"] = "opaque".into(),
        _ => (),
    }
    let all_day = a.has("all-day");
    let start = a.get("from").filter(|v| !v.is_empty());
    let end = a.get("to").filter(|v| !v.is_empty());
    let mut tz = a.get("timezone").map(|s| s.trim().to_owned());
    let needs_current = a.has("add-attendee")
        || a.has("rrule")
        || (tz.is_some() && (start.is_none() || end.is_none()))
        || (!all_day && (start.is_some() || end.is_some()) && tz.is_none());
    let current = if !create && needs_current {
        client.get(path)?
    } else {
        Value::Null
    };
    let recurring = a.has("rrule") || !items(&current, "recurrence").is_empty();
    let timed = [start, end].into_iter().flatten().any(|s| s.contains('T'));
    if tz.is_none() && !all_day && recurring && (!create || timed) {
        tz = Some(
            match current["start"]["timeZone"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                Some(zone) => zone.to_owned(),
                None => calendar_zone(
                    client,
                    calendar,
                    a.pos
                        .first()
                        .map(String::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("primary"),
                )?,
            },
        );
    }
    for (input, k) in [(start, "start"), (end, "end")] {
        if let Some(v) = input.map(str::trim) {
            if all_day || !v.contains('T') {
                body[k] = json!({"date":v.split('T').next().unwrap()});
            } else {
                body[k] = json!({"dateTime":v});
                if let Some(zone) = &tz {
                    body[k]["timeZone"] = zone.clone().into();
                }
            }
        } else if let Some(zone) = &tz
            && let Some(v) = current[k]["dateTime"].as_str().filter(|s| !s.is_empty())
        {
            body[k] = json!({"dateTime":v,"timeZone":zone});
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
        let mut people = items(&current, "attendees").to_vec();
        for email in emails {
            if !items(&current, "attendees")
                .iter()
                .any(|e| text(e, "email").to_lowercase() == email.to_lowercase())
            {
                people.push(json!({"email":email,"responseStatus":"needsAction"}));
            }
        }
        body["attendees"] = people.into();
    }
    if a.has("reminder") {
        body["reminders"] = json!({"useDefault":false,"overrides":reminders(a)?});
    }
    if a.has("with-meet") {
        body["conferenceData"] = json!({"createRequest":{"requestId":format!("agentio-{}",chrono::Utc::now().timestamp_millis()),"conferenceSolutionKey":{"type":"hangoutsMeet"}}});
    }
    Ok(body)
}
pub fn run(ctx: &Context) -> Result<()> {
    execute(
        ctx,
        &Client::new(ctx, "https://www.googleapis.com/calendar/v3")?,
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
    let id = if op == "search" {
        a.get("calendar")
    } else {
        a.pos.first().map(String::as_str)
    }
    .filter(|s| !s.is_empty())
    .unwrap_or("primary");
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
                limit(a, 100)
            ))?,
            true,
        ),
        "events" | "search" => {
            let search = op == "search";
            let (start, end) = range(a, search)?;
            params.extend([
                ("singleEvents", "true".into()),
                ("orderBy", "startTime".into()),
                ("maxResults", limit(a, if search { 25 } else { 10 })),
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
            print_list(&client.get(&query(&events, &params))?, false);
        }
        "get" => print_event(&client.get(&path)?, false),
        "create" | "update" | "delete" => {
            ctx.writable(&format!("{op} event"))?;
            params.push(("sendUpdates", a.get("send-updates").unwrap_or("all").into()));
            if op == "delete" {
                client.call("DELETE", &query(&path, &params), Value::Null)?;
                println!("Event deleted\nCalendar: {id}\nEvent ID: {}", a.arg(1)?);
            } else {
                let create = op == "create";
                let body = event_body(client, a, &calendar, &path, create)?;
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
                );
            }
        }
        "respond" => {
            ctx.writable("respond to event")?;
            let status = a
                .get("status")
                .filter(|s| matches!(*s, "accepted" | "declined" | "tentative"))
                .ok_or_else(|| invalid("Invalid response status"))?;
            let mut people = client.get(&path)?["attendees"].take();
            if people.as_array().is_none_or(Vec::is_empty) {
                return Err(invalid("Event has no attendees"));
            }
            let person = people
                .as_array_mut()
                .and_then(|rows| rows.iter_mut().find(|p| p["self"] == true))
                .ok_or_else(|| invalid("You are not an attendee of this event"))?;
            if person["organizer"] == true {
                return Err(invalid(
                    "Cannot respond to your own event (you are the organizer)",
                ));
            }
            person["responseStatus"] = status.into();
            if let Some(comment) = a.get("comment").filter(|v| !v.is_empty()) {
                person["comment"] = comment.into();
            }
            let event = client.call("PATCH", &path, json!({"attendees":people}))?;
            println!("Response updated: {status}\nEvent: {}", title(&event));
            opt(&event, "htmlLink", "Link");
        }
        "freebusy" => {
            let ids = a
                .arg(0)?
                .split(',')
                .map(str::trim)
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
                    opt(e, "reason", "  Error");
                }
                let busy = items(v, "busy");
                if busy.is_empty() {
                    println!("  (no busy periods)");
                }
                for period in busy {
                    println!(
                        "  Busy: {} - {}",
                        text(period, "start"),
                        text(period, "end")
                    );
                }
                println!();
            }
        }
        _ => return Err(invalid("Unknown Calendar operation")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Docker fixture subprocess for the Calendar comparison"]
    fn fixture() {
        let Ok(input) = std::env::var("GCAL_CASE") else {
            return;
        };
        let args: Vec<String> = serde_json::from_str(&input).unwrap();
        let args = Args::parse(
            &crate::catalog::load(),
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .unwrap();
        let ctx = Context {
            args: &args,
            service: "gcal",
            profile: "demo",
            read_only: false,
            credentials: &json!({"access_token":"synthetic-calendar-token"}),
        };
        let base = std::env::var("GCAL_FIXTURE").unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        let client = Client::new(&ctx, &base).unwrap();
        println!("BEGIN OUTPUT");
        if let Err(Error(code, msg)) = validate(&args).and_then(|_| execute(&ctx, &client)) {
            println!("{code}: {msg}");
        }
        println!("END OUTPUT");
    }
    #[test]
    #[ignore = "Docker with the Bun reference"]
    fn compare_bun_calendar() {
        let status = std::process::Command::new("bun")
            .arg("tests/calendar.ts")
            .env("RUST_TEST_BIN", std::env::current_exe().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
    }
}
