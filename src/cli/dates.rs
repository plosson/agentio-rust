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

pub(crate) fn option(raw: &str, flag: &str) -> super::Result<i64> {
    date_millis(raw).ok_or_else(|| {
        super::invalid(format!(
            "Invalid {flag} date: {raw}\nSuggestion: Use YYYY-MM-DD or an ISO 8601 timestamp"
        ))
    })
}

/// Imported timestamps and provider results may use legacy calendar dates
/// or the string emitted by JavaScript Date.toString().
pub(crate) fn date_millis(raw: &str) -> Option<i64> {
    // A space-separated clock or trailing Z on a calendar date triggers
    // Bun's legacy month/day and two-digit year rules, even for 00xx.
    let trimmed = raw.trim_matches(super::js_space);
    if trimmed.starts_with("00")
        && !trimmed.contains(['T', 't'])
        && (trimmed.contains(' ') || trimmed.ends_with(['Z', 'z']) || trimmed != raw)
    {
        return legacy_time(raw);
    }
    absolute_time(raw).or_else(|| legacy_time(raw))
}

// Legacy dates allow parenthesized comments between tokens. A comment
// can contain another comment or run to the end of the input. It never
// supplies a time zone, even when it contains a zone abbreviation.
fn without_comments(input: &str) -> Option<std::borrow::Cow<'_, str>> {
    if !input.contains('(') {
        return Some(input.into());
    }
    let mut result = String::with_capacity(input.len());
    let mut depth = 0usize;
    for c in input.chars() {
        match c {
            '(' => {
                if depth == 0 {
                    // Whole minutes and seconds need a delimiter before
                    // the comment. A zone offset such as +02:00 does not.
                    let token = result.rsplit(super::js_space).next()?;
                    if token.contains(':') && token.bytes().all(|b| b.is_ascii_digit() || b == b':')
                    {
                        return None;
                    }
                    result.push(' ');
                }
                depth += 1;
            }
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => result.push(c),
            _ => (),
        }
    }
    Some(result.into())
}

fn legacy_time(raw: &str) -> Option<i64> {
    let mut input = without_comments(raw.trim_matches(super::js_space))?;
    // In a legacy date, punctuation can introduce the local clock, e.g.
    // "29 Feb 2024-07:00". A padded ISO calendar reserves the hyphen for
    // date fields. A sign following whitespace or GMT still denotes a zone.
    if let Some((prefix, _)) = input.split_once(':')
        && let Some(i) = prefix.rfind(['-', '/', '.', ','])
        && decimal(&prefix[i + 1..], 2).is_some()
        && prefix[..i].ends_with(|c: char| c.is_ascii_digit())
    {
        let calendar = &prefix[..i];
        let iso = matches!(calendar.len(), 4 | 7 | 10)
            && calendar.bytes().enumerate().all(|(index, b)| match index {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            });
        if prefix.as_bytes()[i] != b'-' || !iso {
            input.to_mut().replace_range(i..=i, " ");
        }
    }
    // Locale timestamps can use a narrow no-break space before AM/PM.
    let mut normalized = String::new();
    for mut field in input.split(super::js_space).filter(|s| !s.is_empty()) {
        // A space after a legacy clock separator can precede its digits.
        let continuation =
            normalized.ends_with(':') && field.as_bytes().first().is_some_and(u8::is_ascii_digit);
        if !normalized.is_empty() && !continuation {
            normalized.push(' ');
        }
        // A named month ends at the first digit, even without whitespace
        // before a clock (for example, "1 MarchT02:30").
        if let Some(i) = field.find(|c: char| c.is_ascii_digit())
            && legacy_month(&field[..i]).is_some()
            && field[i..].contains(':')
        {
            normalized.push_str(&field[..i]);
            normalized.push(' ');
            field = &field[i..];
        }
        // Bun treats the end of fractional seconds as a token boundary
        // in legacy clocks (10:30:15.5PM or 10:30:15.5GMT+2). Whole
        // seconds still need a space before a word, and ISO stays strict.
        if let Some((clock, tail)) = field.split_once('.')
            && clock
                .split_once(':')
                .is_some_and(|(h, _)| decimal(h, 2).is_some())
        {
            let suffix = tail.trim_start_matches(|c: char| c.is_ascii_digit());
            if suffix.len() < tail.len() && suffix.starts_with(|c: char| c.is_ascii_alphabetic()) {
                normalized.push_str(&field[..field.len() - suffix.len()]);
                normalized.push(' ');
                field = suffix;
            }
        }
        if let Some((marker, offset)) = field.split_at_checked(2)
            && (marker.eq_ignore_ascii_case("am") || marker.eq_ignore_ascii_case("pm"))
            && offset.starts_with(['+', '-'])
        {
            normalized.push_str(marker);
            normalized.push(' ');
            field = offset;
        }
        normalized.push_str(field);
    }
    let mut input = normalized.as_str();
    if let Some((weekday, rest)) = input.split_once(' ')
        && weekday
            .trim_end_matches(',')
            .parse::<chrono::Weekday>()
            .is_ok()
    {
        // JavaScript trusts the calendar fields even if the weekday differs.
        input = rest.strip_prefix(", ").unwrap_or(rest);
    }
    // A legacy clock may come first, with its own meridiem and zone.
    // Normalize the order once so both forms share validation and DST rules.
    let reordered;
    if let Some((clock, mut rest)) = input.split_once(' ')
        && clock
            .split_once(':')
            .is_some_and(|(h, _)| decimal(h, 2).is_some())
    {
        if let Some((marker, tail)) = rest.split_once(' ')
            && (marker.eq_ignore_ascii_case("am") || marker.eq_ignore_ascii_case("pm"))
        {
            rest = tail;
        }
        if let Some((zone, tail)) = rest.split_once(' ')
            && legacy_offset(zone, false).is_some()
        {
            rest = tail;
        }
        let prefix = input.strip_suffix(rest)?.trim_end();
        let (calendar, zone) = legacy_zone(rest);
        reordered = match zone {
            Some(zone) => format!("{calendar} {prefix} {zone}"),
            None => format!("{calendar} {prefix}"),
        };
        input = &reordered;
    }
    // Unix asctime and similar formats put the year after the time zone.
    let mut trailing_year = None;
    if let Some((rest, year)) = input.rsplit_once(' ')
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
        && rest.contains(':')
    {
        input = rest;
        trailing_year = Some(year);
    }
    // Legacy dates can give both a zone abbreviation and a numeric
    // offset, as in "GMT +0530". Bun uses the rightmost zone, but an
    // unrecognized abbreviation before it still invalidates the date.
    let (mut input, zone) = legacy_zone(input);
    // Without a clock, a signed offset needs a preceding UTC zone.
    // "Jan 1 2026 GMT +0200" is valid, "Jan 1 2026 +0200" is not.
    if zone.is_some_and(|s| s.starts_with(['+', '-']))
        && !input.contains(':')
        && legacy_zone(input).1.and_then(|z| legacy_offset(z, false)) != Some(0)
    {
        return None;
    }
    if zone.is_some() {
        while let (rest, Some(previous)) = legacy_zone(input) {
            legacy_offset(previous, false)?;
            input = rest;
        }
    }
    let (input, pm) = match input.rsplit_once(' ') {
        Some((rest, marker)) if marker.eq_ignore_ascii_case("am") => (rest, Some(false)),
        Some((rest, marker)) if marker.eq_ignore_ascii_case("pm") => (rest, Some(true)),
        _ => (input, None),
    };
    let (calendar, clock) = match input.rsplit_once(' ') {
        Some((date, clock)) if clock.contains(':') => (date, clock),
        _ if pm.is_some() => return None,
        _ => (input, "00:00"),
    };
    // Bun retries an out-of-range final clock field as a calendar number.
    // "03/01 10:60" supplies the missing year (1960). A full numeric
    // date has no slot left, while a named month uses only two numbers.
    let (clock, extra) = match clock.rsplit_once(':') {
        Some((prefix, last))
            if decimal(last, usize::MAX).is_some_and(|n| match prefix.matches(':').count() {
                0 | 1 => n >= 60,
                2 => n >= 1000,
                _ => false,
            }) =>
        {
            (&clock[..clock.len() - last.len()], Some(last))
        }
        _ => (clock, None),
    };
    let (mut date, named) = legacy_calendar(calendar.trim_end_matches(','), trailing_year, extra)?;
    let (hours, rest) = clock.split_once(':')?;
    let mut hour = decimal(hours, 2)?;
    if let Some(pm) = pm {
        if hour > 12 {
            return None;
        }
        hour = hour % 12 + if pm { 12 } else { 0 };
    }
    let (minutes, seconds) = rest.split_once(':').unwrap_or((rest, "0"));
    let minute = if minutes.is_empty() {
        0
    } else {
        decimal(minutes, usize::MAX)?
    };
    let (second, millis) = legacy_seconds(seconds, named)?;
    if hour == 24 && minute == 0 && second == 0 && millis == 0 {
        date = date.succ_opt()?;
        hour = 0;
    }
    let dt = date.and_hms_milli_opt(hour, minute, second, millis)?;
    Some(if let Some(zone) = zone {
        dt.and_utc().timestamp_millis() - legacy_offset(zone, named)?
    } else {
        local_datetime(dt)?.timestamp_millis()
    })
}

// A fourth colon-delimited field is a millisecond count. For example,
// 10:20:30:5 and 10:20:30.5 add 5 and 500 milliseconds respectively.
// Only legacy clocks reach this parser. ISO clocks require a decimal point.
fn legacy_seconds(input: &str, named: bool) -> Option<(u32, u32)> {
    if input.is_empty() {
        return Some((0, 0));
    }
    let (seconds, fourth) = match input.split_once(':') {
        Some((s, "")) => (s, Some(0)),
        Some((s, ms)) => (s, Some(decimal(ms, usize::MAX)?)),
        None => (input, None),
    };
    let (seconds, fraction) = match seconds.split_once('.') {
        Some((s, digits)) => (s, Some(digits)),
        None => (seconds, None),
    };
    let mut second = decimal(seconds, usize::MAX)?;
    // Bun ignores an out-of-range final field on named-month dates.
    if named && second >= 60 && fourth.is_none() {
        second = 0;
    }
    let millis = match fraction {
        Some(digits) => {
            if digits.is_empty()
                || !digits.bytes().all(|b| b.is_ascii_digit())
                || (fourth.is_some() && !named)
            {
                return None;
            }
            digits
                .bytes()
                .chain(std::iter::repeat(b'0'))
                .take(3)
                .fold(0, |n, b| n * 10 + u32::from(b - b'0'))
        }
        None => match fourth.unwrap_or(0) {
            n @ 0..=999 => n,
            _ if named => 0,
            _ => return None,
        },
    };
    Some((second, millis))
}

fn decimal(s: &str, width: usize) -> Option<u32> {
    if s.len() > width || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn legacy_month(field: &str) -> Option<u32> {
    if !field.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    // JavaScriptCore recognizes the first three letters, including "Sept".
    field
        .get(..3)?
        .parse::<chrono::Month>()
        .ok()
        .map(|m| m.number_from_month())
}

fn legacy_calendar<'a>(
    calendar: &'a str,
    year: Option<&'a str>,
    extra: Option<&'a str>,
) -> Option<(chrono::NaiveDate, bool)> {
    if calendar.contains("--") || calendar == "-000000" {
        return None;
    }
    // A negative zero year fails ISO parsing. Bun retries the remaining
    // fields as an unsigned month and day.
    let calendar = calendar.strip_prefix("-000000-").unwrap_or(calendar);
    let mut month = None;
    let mut numbers = Vec::with_capacity(3);
    for field in calendar
        .split([' ', '/', '-', '.', ','])
        .filter(|s| !s.is_empty())
        .chain(year)
    {
        if let Some(m) = legacy_month(field) {
            if month.replace(m).is_some() {
                return None;
            }
        } else {
            if numbers.len() == 3 {
                return None;
            }
            numbers.push(decimal(field, 6)?);
        }
    }
    if let Some(field) = extra {
        if numbers.len() == 3 {
            return None;
        }
        if month.is_none() || numbers.len() < 2 {
            numbers.push(decimal(field, 6)?);
        }
    }
    // Legacy dates default to 2001. A leading number outside the day
    // range is a year, otherwise numeric dates use month/day order.
    let mut fields = numbers.into_iter().peekable();
    let first_is_year = !(1..=31).contains(fields.peek()?);
    let named = month.is_some();
    let year = if first_is_year { fields.next() } else { None };
    let month = month.or_else(|| fields.next()).unwrap_or(1);
    let day = fields.next().unwrap_or(1);
    let year = year.or_else(|| fields.next()).unwrap_or(2001);
    if fields.next().is_some() {
        return None;
    }
    let mut year = year as i32;
    if year < 100 {
        year += if year < 50 { 2000 } else { 1900 };
    }
    if !(1..=31).contains(&day) {
        return None;
    }
    let date = chrono::NaiveDate::from_ymd_opt(year, month, 1)?
        .checked_add_days(Days::new(u64::from(day - 1)))?;
    Some((date, named))
}

// Legacy JS dates accept the North American abbreviations as fixed
// offsets, regardless of daylight saving rules on the local machine.
fn legacy_zone(input: &str) -> (&str, Option<&str>) {
    // A UTC suffix can be attached directly to a numeric calendar field.
    if let Some(date) = input.strip_suffix(['Z', 'z'])
        && date.as_bytes().last().is_some_and(u8::is_ascii_digit)
    {
        return (date, Some("Z"));
    }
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
    if suffix.starts_with(['+', '-'])
        || suffix
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && !suffix.eq_ignore_ascii_case("am")
            && !suffix.eq_ignore_ascii_case("pm")
            && legacy_month(suffix.trim_end_matches('.')).is_none()
    {
        (date, Some(suffix))
    } else {
        (input, None)
    }
}

fn legacy_offset(zone: &str, named: bool) -> Option<i64> {
    let zone = zone.to_ascii_uppercase();
    let (name, offset) = zone.split_at(zone.find(['+', '-']).unwrap_or(zone.len()));
    let hours = match name {
        "" => return numeric_offset(offset, named),
        "GMT" | "UTC" | "UT" | "Z" => 0,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => return None,
    };
    if offset.is_empty() {
        Some(hours * 3_600_000)
    } else {
        numeric_offset(offset, named)
    }
}

// Bun treats compact offsets as H, HH, HMM or HHMM. Only the
// colon-separated spelling checks the minute component against 60.
fn numeric_offset(raw: &str, named: bool) -> Option<i64> {
    let sign = match raw.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &raw[1..];
    let minutes = if let Some((hours, minutes)) = digits.split_once(':') {
        let field = |s: &str| {
            if s.is_empty() {
                Some(0)
            } else {
                decimal(s, usize::MAX)
            }
        };
        let h = field(hours)?;
        let m = match field(minutes)? {
            m @ 0..=59 => m,
            // Named months use the same fallback as out-of-range seconds.
            _ if named => 0,
            _ => return None,
        };
        i64::from(h) * 60 + i64::from(m)
    } else {
        let n = i64::from(decimal(digits, 4)?);
        if digits.len() <= 2 {
            n * 60
        } else {
            n / 100 * 60 + n % 100
        }
    };
    Some(sign * minutes * 60_000)
}

// Date-only ISO values use UTC. Local date-times use the host time zone,
// while Z and explicit offsets describe an instant regardless of local time.
pub(crate) fn absolute_time(raw: &str) -> Option<i64> {
    use chrono::{NaiveDate, NaiveTime};
    if let Ok(date) = DateTime::parse_from_rfc2822(raw)
        && date.nanosecond() < 1_000_000_000
        && !raw
            .split_ascii_whitespace()
            .next_back()
            .is_some_and(|s| s.len() == 1 && !s.eq_ignore_ascii_case("z"))
    {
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
        // Chrono accepts space-padded fields and truncates sub-nanosecond
        // digits. Validate the original ISO clock before either conversion.
        let (whole, fraction) = clock.split_once('.').unwrap_or((clock, ""));
        if !matches!(whole.len(), 5 | 8)
            || whole
                .split(':')
                .any(|v| v.len() != 2 || !v.bytes().all(|b| b.is_ascii_digit()))
            || (whole.starts_with("24:") && fraction.bytes().any(|b| b != b'0'))
        {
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

#[test]
#[ignore = "requires Bun in the Docker comparison image"]
fn compare_bun_calendar_inputs() {
    let output = std::process::Command::new("bun")
        .arg("tests/date-inputs.ts")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cases: Vec<(String, Option<i64>)> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!cases.is_empty());
    let differences: Vec<_> = cases
        .iter()
        .filter_map(|(raw, expected)| {
            let actual = date_millis(raw);
            (actual != *expected).then_some((raw, actual, expected))
        })
        .collect();
    assert!(differences.is_empty(), "Rust vs Bun: {differences:?}");
    println!("Matched {} calendar inputs against Bun", cases.len());
}
