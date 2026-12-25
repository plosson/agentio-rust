use super::*;
// Date-only ISO values use UTC. Local date-times use the host time zone,
// while Z and explicit offsets describe an instant regardless of local time.
pub(super) fn absolute_time(raw: &str) -> Option<i64> {
    use chrono::{Local, NaiveDate, NaiveTime, Timelike};
    if let Ok(date) = DateTime::parse_from_rfc2822(raw) {
        return Some(date.timestamp_millis());
    }
    let (date, clock) = raw
        .split_once(['T', 't', ' '])
        .map_or((raw, None), |(d, t)| (d, Some(t)));
    let mut fields = date.split('-');
    let year = fields.next()?;
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let month = fields.next().unwrap_or("01").parse().ok()?;
    let day: u32 = fields.next().unwrap_or("01").parse().ok()?;
    if fields.next().is_some() || !(1..=31).contains(&day) {
        return None;
    }
    // JS normalizes a day inside 1..31 even when the month is shorter.
    let mut date = NaiveDate::from_ymd_opt(year.parse().ok()?, month, 1)?
        .checked_add_days(Days::new(u64::from(day - 1)))?;
    let Some(clock) = clock else {
        return Some(date.and_time(NaiveTime::MIN).and_utc().timestamp_millis());
    };
    let (clock, zone) = clock.split_at(clock.find(['Z', 'z', '+', '-']).unwrap_or(clock.len()));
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
        // JS chooses the first occurrence of an overlap and advances a
        // skipped wall time by the gap, using the pre-transition offset.
        return match dt.and_local_timezone(Local) {
            chrono::LocalResult::Single(at) => Some(at.timestamp_millis()),
            chrono::LocalResult::Ambiguous(a, b) => Some(a.min(b).timestamp_millis()),
            chrono::LocalResult::None => {
                let prior = dt
                    .checked_sub_days(Days::new(1))?
                    .and_local_timezone(Local)
                    .single()?;
                Some(
                    dt.and_local_timezone(*prior.offset())
                        .single()?
                        .timestamp_millis(),
                )
            }
        };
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
