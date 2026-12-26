use chrono::{DateTime, Datelike, Days, Timelike, Utc};

// A Gregorian cycle preserves month, day, and weekday. JavaScript dates
// reach beyond chrono's year range in both directions.
pub(crate) const CYCLE_DAYS: i64 = 146_097;
pub(crate) const CYCLE_MS: i64 = CYCLE_DAYS * 86_400_000;
pub(crate) const DATE_LIMIT_MS: i64 = 100_000_000 * 86_400_000;

pub(crate) fn iso_millis(ms: i64) -> Option<String> {
    if !(-DATE_LIMIT_MS..=DATE_LIMIT_MS).contains(&ms) {
        return None;
    }
    let cycles = ms.div_euclid(CYCLE_MS);
    let date = DateTime::<Utc>::from_timestamp_millis(ms.rem_euclid(CYCLE_MS))?;
    let year = i64::from(date.year()) + cycles * 400;
    let iso = date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let suffix = &iso[4..];
    Some(if (0..10000).contains(&year) {
        format!("{year:04}{suffix}")
    } else {
        format!("{year:+07}{suffix}")
    })
}

#[test]
fn javascript_date_limits() {
    for (ms, expected) in [
        (-DATE_LIMIT_MS, "-271821-04-20T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (0, "1970-01-01T00:00:00.000Z"),
        (253402300800000, "+010000-01-01T00:00:00.000Z"),
        (DATE_LIMIT_MS, "+275760-09-13T00:00:00.000Z"),
    ] {
        assert_eq!(iso_millis(ms).as_deref(), Some(expected));
        assert_eq!(absolute_time(expected), Some(ms));
    }
    assert_eq!(
        absolute_time("+275760-09-13T01:00:00+01:00"),
        Some(DATE_LIMIT_MS)
    );
    for raw in [
        "+275760-09-13T00:00:00.001Z",
        "-271821-04-19T23:59:59.999Z",
        "-000000-01-01",
        "+10000-01-01",
    ] {
        assert_eq!(absolute_time(raw), None);
    }
    assert!(iso_millis(DATE_LIMIT_MS + 1).is_none());
    assert!(iso_millis(-DATE_LIMIT_MS - 1).is_none());
}

pub(crate) fn option(raw: &str, flag: &str) -> super::Result<DateTime<Utc>> {
    date_millis(raw)
        .and_then(DateTime::from_timestamp_millis)
        .ok_or_else(|| {
            super::invalid(format!(
                "Invalid {flag} date: {raw}\nSuggestion: Use YYYY-MM-DD or an ISO 8601 timestamp"
            ))
        })
}

/// Imported timestamps and provider results may use legacy calendar dates
/// or the string emitted by JavaScript Date.toString().
pub(crate) fn date_millis(raw: &str) -> Option<i64> {
    absolute_time(raw).or_else(|| {
        let input = raw.trim_matches(super::js_space);
        let input = input
            .strip_suffix(')')
            .and_then(|s| s.split_once(" ("))
            .map_or(input, |(date, _)| date);
        let (input, offset) = legacy_zone(input);
        let (calendar, time) = match input.rsplit_once(' ') {
            Some((date, marker))
                if marker.eq_ignore_ascii_case("am") || marker.eq_ignore_ascii_case("pm") =>
            {
                let (date, clock) = date.rsplit_once(' ')?;
                let time = ["%I:%M:%S%.f %p", "%I:%M %p"].iter().find_map(|fmt| {
                    chrono::NaiveTime::parse_from_str(&format!("{clock} {marker}"), fmt).ok()
                })?;
                (date, time)
            }
            Some((date, clock)) if clock.contains(':') => {
                let time = ["%H:%M:%S%.f", "%H:%M"]
                    .iter()
                    .find_map(|fmt| chrono::NaiveTime::parse_from_str(clock, fmt).ok())?;
                (date, time)
            }
            _ => (input, chrono::NaiveTime::MIN),
        };
        if time.nanosecond() >= 1_000_000_000 {
            return None;
        }
        // US locale output separates the date and clock with a comma.
        let calendar = calendar.strip_suffix(',').unwrap_or(calendar);
        let year_first = calendar.find(['/', '-', '.']) == Some(4);
        let formats: &[&str] = if year_first {
            &["%Y/%m/%d", "%Y-%m-%d", "%Y.%m.%d"]
        } else {
            &[
                "%m/%d/%Y",
                "%m-%d-%Y",
                "%m.%d.%Y",
                "%d-%b-%Y",
                "%d-%B-%Y",
                "%b-%d-%Y",
                "%a, %d %b %Y",
                "%B %d, %Y",
                "%B %d %Y",
                "%b %d %Y",
                "%d %B %Y",
                "%b %d, %Y",
                "%d %b %Y",
                "%a %b %d %Y",
            ]
        };
        let mut date = formats
            .iter()
            .find_map(|format| chrono::NaiveDate::parse_from_str(calendar, format).ok())?;
        // JavaScript's legacy parser uses a 1950–2049 window.
        if !year_first && (0..100).contains(&date.year()) {
            let century = if date.year() < 50 { 2000 } else { 1900 };
            date = date.with_year(date.year() + century)?;
        }
        let dt = date.and_time(time);
        Some(if let Some(offset) = offset {
            dt.and_utc().timestamp_millis() - offset
        } else {
            local_datetime(dt)?.timestamp_millis()
        })
    })
}

// Legacy JS dates accept the North American abbreviations as fixed
// offsets, regardless of daylight saving rules on the local machine.
fn legacy_zone(input: &str) -> (&str, Option<i64>) {
    let Some((date, suffix)) = input.rsplit_once(' ') else {
        return (input, None);
    };
    // A legacy clock may carry its offset directly (04:30:00+0530).
    // Only split the last whitespace-delimited clock, so ISO timestamps
    // with T still require the complete offset in absolute_time.
    let (date, suffix) = if let Some(i) = suffix.find(['+', '-', 'Z', 'z'])
        && suffix[..i].contains(':')
    {
        input.split_at(input.len() - suffix.len() + i)
    } else {
        (date, suffix)
    };
    let zone = suffix.to_ascii_uppercase();
    let hours = match zone.as_str() {
        "GMT" | "UTC" | "Z" => 0,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => {
            let raw = zone
                .strip_prefix("GMT")
                .or_else(|| zone.strip_prefix("UTC"))
                .unwrap_or(&zone);
            if raw.starts_with(['+', '-'])
                && raw.len() <= 3
                && raw[1..].bytes().all(|b| b.is_ascii_digit())
                && let Ok(hours) = raw.parse::<i64>()
            {
                return (date, Some(hours * 3_600_000));
            }
            return match raw.parse::<chrono::FixedOffset>() {
                Ok(offset) => (date, Some(i64::from(offset.local_minus_utc()) * 1000)),
                Err(_) => (input, None),
            };
        }
    };
    (date, Some(hours * 3_600_000))
}

// Date-only ISO values use UTC. Local date-times use the host time zone,
// while Z and explicit offsets describe an instant regardless of local time.
pub(crate) fn absolute_time(raw: &str) -> Option<i64> {
    use chrono::{NaiveDate, NaiveTime};
    if let Ok(date) = DateTime::parse_from_rfc2822(raw) {
        return Some(date.timestamp_millis());
    }
    let strict = raw.contains(['T', 't']);
    let trimmed = raw.trim_matches(super::js_space);
    if strict && raw != trimmed {
        return None;
    }
    let (date, clock) = trimmed
        .split_once(['T', 't', ' '])
        .map_or((trimmed, None), |(d, t)| (d, Some(t)));
    let utc_suffix = clock.is_none() && date.ends_with(['Z', 'z']);
    let date = if utc_suffix {
        &date[..date.len() - 1]
    } else {
        date
    };
    // Map signed six-digit ISO years into a Gregorian cycle on the
    // same side of modern time, then apply TimeClip after the UTC offset.
    if date.starts_with(['+', '-']) {
        let signed = date.get(..7)?;
        let suffix = trimmed.get(7..)?;
        if signed == "-000000"
            || !signed[1..].bytes().all(|b| b.is_ascii_digit())
            || (!suffix.is_empty() && !suffix.starts_with(['-', 'T', 't', ' ', 'Z', 'z']))
        {
            return None;
        }
        let year = signed.parse::<i64>().ok()?;
        let cycle = year.div_euclid(400);
        let cycles = cycle - cycle.clamp(0, 24);
        let normalized = format!("{:04}{suffix}", year - cycles * 400);
        let ms = absolute_time(&normalized)? + cycles * CYCLE_MS;
        return (ms.abs() <= DATE_LIMIT_MS).then_some(ms);
    }
    let mut fields = date.split('-');
    let year = fields.next()?;
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let month = fields.next().unwrap_or("01");
    let day = fields.next().unwrap_or("01");
    let padded = month.len() == 2 && day.len() == 2;
    if (strict && !padded)
        || [month, day]
            .iter()
            .any(|v| v.len() > 2 || !v.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let month = month.parse().ok()?;
    let day: u32 = day.parse().ok()?;
    if fields.next().is_some() || !(1..=31).contains(&day) {
        return None;
    }
    // JS normalizes a day inside 1..31 even when the month is shorter.
    let mut date = NaiveDate::from_ymd_opt(year.parse().ok()?, month, 1)?
        .checked_add_days(Days::new(u64::from(day - 1)))?;
    // Bun parses non-padded and whitespace-wrapped calendar dates
    // through its local-time fallback.
    if clock.is_none() && (utc_suffix || (padded && raw == trimmed)) {
        return Some(date.and_time(NaiveTime::MIN).and_utc().timestamp_millis());
    }
    let clock = clock.unwrap_or("00:00");
    let (clock, zone) = clock.split_at(clock.find(['Z', 'z', '+', '-']).unwrap_or(clock.len()));
    if strict {
        let whole = clock.split_once('.').map_or(clock, |(time, _)| time);
        if !matches!(whole.len(), 5 | 8) || whole.split(':').any(|v| v.len() != 2) {
            return None;
        }
    }
    let midnight = clock.starts_with("24:");
    let normalized = clock.replacen("24:", "00:", usize::from(midnight));
    let time = ["%H:%M:%S%.f", "%H:%M"]
        .iter()
        .find_map(|fmt| NaiveTime::parse_from_str(&normalized, fmt).ok())?;
    if time.nanosecond() >= 1_000_000_000 {
        return None; // JS Date rejects leap seconds.
    }
    if midnight {
        if time != NaiveTime::MIN {
            return None;
        }
        date = date.succ_opt()?;
    }
    let dt = date.and_time(time);
    if zone.is_empty() {
        return local_datetime(dt).map(|d| d.timestamp_millis());
    }
    if !matches!(zone, "Z" | "z")
        && !(zone.len() == 5 || (zone.len() == 6 && zone.as_bytes()[3] == b':'))
    {
        return None;
    }
    let iso = format!("{date}T{time}{zone}");
    DateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S%.f%#z")
        .ok()
        .map(|d| d.timestamp_millis())
}

// Intl still accepts two retired links absent from the bundled database.
// Only resolve the lookup key. Calendar writes preserve the user's spelling.
pub(crate) fn zone_data(zone: &str) -> Option<(&'static str, &'static [u8])> {
    let name = if zone.eq_ignore_ascii_case("US/Pacific-New") {
        "America/Los_Angeles"
    } else if zone.eq_ignore_ascii_case("Canada/East-Saskatchewan") {
        "America/Regina"
    } else {
        zone
    };
    jiff_tzdb::get(name)
}

fn named_zone() -> Option<&'static jiff::tz::TimeZone> {
    // TZ is inherited at process startup. A Slack export can format
    // thousands of messages with the same set of transition rules.
    static ZONE: std::sync::LazyLock<Option<jiff::tz::TimeZone>> = std::sync::LazyLock::new(|| {
        let name = std::env::var("TZ").ok()?;
        let (canonical, bytes) = zone_data(&name)?;
        jiff::tz::TimeZone::tzif(canonical, bytes).ok()
    });
    ZONE.as_ref()
}

// Calendar ranges must derive both today's date and each boundary using
// the same rules. Leave system-local and POSIX TZ specifications to chrono.
pub(crate) fn local_instant(now: DateTime<Utc>) -> DateTime<chrono::FixedOffset> {
    if let Some(zone) = named_zone()
        && let Ok(timestamp) = jiff::Timestamp::from_second(now.timestamp())
        && let Some(offset) = chrono::FixedOffset::east_opt(zone.to_offset(timestamp).seconds())
    {
        return now.with_timezone(&offset);
    }
    now.with_timezone(&chrono::Local).fixed_offset()
}

pub(crate) fn local_datetime(dt: chrono::NaiveDateTime) -> Option<DateTime<chrono::FixedOffset>> {
    if let Some(zone) = named_zone()
        && let Ok(wall) = jiff::Timestamp::from_millisecond(dt.and_utc().timestamp_millis())
    {
        // Interpret the naive fields as a wall clock, with compatible
        // disambiguation for repeated hours and skipped dates.
        let local = zone
            .to_zoned(jiff::tz::TimeZone::UTC.to_datetime(wall))
            .ok()?;
        let offset = chrono::FixedOffset::east_opt(local.offset().seconds())?;
        return Some(
            DateTime::from_timestamp_millis(local.timestamp().as_millisecond())?
                .with_timezone(&offset),
        );
    }
    system_datetime(dt).map(|d| d.fixed_offset())
}

// JS chooses the first occurrence of an overlap and advances a skipped
// wall time by the gap, using the pre-transition offset.
fn system_datetime(dt: chrono::NaiveDateTime) -> Option<DateTime<chrono::Local>> {
    use chrono::Local;
    match dt.and_local_timezone(Local) {
        // At the exact transition boundary chrono can return the prior
        // offset. Re-resolve the instant before doing more calendar math.
        chrono::LocalResult::Single(at) => Some(at.to_utc().with_timezone(&Local)),
        chrono::LocalResult::Ambiguous(a, b) => {
            // Chrono includes the first second *after* a repeated hour in
            // the overlap. Only use the earlier instant if it still maps
            // back to the requested wall time.
            let earlier = a.min(b);
            if earlier.to_utc().with_timezone(&Local).offset() == earlier.offset() {
                Some(earlier)
            } else {
                Some(a.max(b))
            }
        }
        chrono::LocalResult::None => {
            let prior = dt
                .checked_sub_days(Days::new(1))?
                .and_local_timezone(Local)
                .single()?;
            Some(
                dt.and_local_timezone(*prior.offset())
                    .single()?
                    .with_timezone(&Local),
            )
        }
    }
}
