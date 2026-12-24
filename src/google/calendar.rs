use super::*;
use chrono::{Days, Local, SecondsFormat};
use std::io::IsTerminal;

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
    if let Some(n) = a.get("days") {
        let days = n
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("Invalid --days"))?;
        let end = now
            .checked_add_days(Days::new(days))
            .ok_or_else(|| invalid("Date out of range"))?;
        return Ok((Some(iso(now)), Some(iso(end))));
    }
    let from = a
        .get("from")
        .map(String::from)
        .or_else(|| search.then(|| iso(now - Days::new(30))));
    let to = a
        .get("to")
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
                title(e),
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
                    desc.chars().take(80).collect::<String>(),
                    if desc.chars().count() > 80 { "..." } else { "" }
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
    if !calendars && let Some(p) = v["nextPageToken"].as_str() {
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
                    person["responseStatus"].as_str().unwrap_or("unknown")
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
fn event_body(
    client: &Client,
    a: &Args,
    calendar: &str,
    path: &str,
    create: bool,
) -> Result<Value> {
    let mut body = json!({});
    if a.has("attendee") && a.has("add-attendee") {
        return Err(invalid("Cannot use both --attendee and --add-attendee"));
    }
    for (flag, k) in [
        ("summary", "summary"),
        ("location", "location"),
        ("description", "description"),
        ("color", "colorId"),
        ("visibility", "visibility"),
    ] {
        if let Some(v) = a.get(flag) {
            body[k] = v.into();
        }
    }
    if !a.has("description") && !std::io::stdin().is_terminal() {
        let desc = std::io::read_to_string(std::io::stdin())?;
        if !desc.trim().is_empty() {
            body["description"] = desc.trim().into();
        }
    }
    if let Some(show) = a.get("show-as") {
        body["transparency"] = match show {
            "free" => "transparent",
            "busy" => "opaque",
            _ => return Err(invalid("Invalid --show-as")),
        }
        .into();
    }
    let timed = !a.has("all-day")
        && ["from", "to"]
            .iter()
            .any(|k| a.get(k).is_some_and(|s| s.contains('T')));
    let current =
        if !create && (a.has("add-attendee") || a.has("rrule") || a.has("timezone") || timed) {
            client.get(path)?
        } else {
            Value::Null
        };
    let mut tz = a.get("timezone").map(str::to_string);
    if let Some(zone) = &tz
        && (zone.is_empty()
            || zone.starts_with('/')
            || zone.contains("..")
            || !zone
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"/_-+".contains(&c)))
    {
        return Err(invalid("Invalid IANA timezone"));
    }
    if tz.is_none()
        && !a.has("all-day")
        && (a.has("rrule") || !items(&current, "recurrence").is_empty())
        && (timed || current["start"]["dateTime"].is_string())
    {
        tz = current["start"]["timeZone"].as_str().map(String::from);
        if tz.is_none() {
            tz = client.get(calendar)?["timeZone"].as_str().map(String::from);
        }
        if tz.is_none() {
            tz = client.get("/users/me/settings/timezone")?["value"]
                .as_str()
                .map(String::from);
        }
        if tz.is_none() {
            return Err(config("Missing time zone for recurrence"));
        }
    }
    for (key, k) in [("from", "start"), ("to", "end")] {
        if let Some(v) = a
            .get(key)
            .or_else(|| tz.as_ref().and_then(|_| current[k]["dateTime"].as_str()))
        {
            if a.has("all-day") || v.parse::<chrono::NaiveDate>().is_ok() {
                body[k] = json!({"date":v.split('T').next().unwrap()});
            } else {
                body[k] = json!({"dateTime":v});
                if let Some(zone) = &tz {
                    body[k]["timeZone"] = zone.clone().into();
                }
            }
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
            if !people
                .iter()
                .any(|e| text(e, "email").eq_ignore_ascii_case(email))
            {
                people.push(json!({"email":email,"responseStatus":"needsAction"}));
            }
        }
        body["attendees"] = people.into();
    }
    if let Some(specs) = a.flags.get("reminder") {
        let mut reminders = vec![];
        for spec in specs {
            let (m, n) = spec
                .split_once(':')
                .filter(|(m, _)| matches!(*m, "email" | "popup"))
                .ok_or_else(|| invalid("Invalid reminder"))?;
            reminders.push(json!({"method":m,"minutes":n.parse::<u32>().map_err(|_|invalid("Invalid reminder minutes"))?}));
        }
        body["reminders"] = json!({"useDefault":false,"overrides":reminders});
    }
    if a.has("with-meet") {
        body["conferenceData"] = json!({"createRequest":{"requestId":format!("agentio-{}",crate::crypto::random_key()),"conferenceSolutionKey":{"type":"hangoutsMeet"}}});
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
    let id = if op == "search" {
        a.get("calendar")
    } else {
        a.pos.first().map(String::as_str)
    }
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
                enc(a.get("limit").unwrap_or("100"))
            ))?,
            true,
        ),
        "events" | "search" => {
            let search = op == "search";
            let (start, end) = range(a, search)?;
            params.extend([
                ("singleEvents", "true".into()),
                ("orderBy", "startTime".into()),
                (
                    "maxResults",
                    a.get("limit")
                        .unwrap_or(if search { "25" } else { "10" })
                        .into(),
                ),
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
            } {
                params.push(("q", q.into()));
            }
            print_list(&client.get(&query(&events, &params))?, false);
        }
        "get" => print_event(&client.get(&path)?, false),
        "create" | "update" | "delete" => {
            ctx.writable(&op)?;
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
            if let Some(comment) = a.get("comment") {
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
            let cal = out["calendars"]
                .as_object()
                .ok_or_else(|| config("Missing calendars"))?;
            if cal.is_empty() {
                println!("No free/busy data");
                return Ok(());
            }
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
