//! Times as the CLI shows them, in this computer's time zone: "14:05",
//! "12.09", "Yesterday", "last seen 5 min ago".

use ostrich_core::when::{local, now_local, parse_local};
use time::{Duration, OffsetDateTime};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn same_day(a: OffsetDateTime, b: OffsetDateTime) -> bool {
    a.date() == b.date()
}

fn hm(t: OffsetDateTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// "14:05".
pub fn clock(rfc3339: &str) -> String {
    parse_local(rfc3339).map(hm).unwrap_or_default()
}

/// "14:05" today, "12.09" this year, "12.09.2025" before.
pub fn chat_date(rfc3339: &str) -> String {
    let Some(t) = parse_local(rfc3339) else { return String::new() };
    let now = now_local();
    if same_day(t, now) {
        hm(t)
    } else if t.year() == now.year() {
        format!("{:02}.{:02}", t.day(), u8::from(t.month()))
    } else {
        format!("{:02}.{:02}.{}", t.day(), u8::from(t.month()), t.year())
    }
}

/// A day in a chat: "Today", "Yesterday", "12 September", "12 September 2025".
pub fn day_label(rfc3339: &str) -> String {
    let Some(t) = parse_local(rfc3339) else { return String::new() };
    let now = now_local();
    let month = MONTHS[u8::from(t.month()) as usize - 1];
    if same_day(t, now) {
        "Today".into()
    } else if same_day(t, local(now - Duration::days(1))) {
        "Yesterday".into()
    } else if t.year() == now.year() {
        format!("{} {month}", t.day())
    } else {
        format!("{} {month} {}", t.day(), t.year())
    }
}

/// "12.09.2026".
pub fn date(rfc3339: &str) -> String {
    parse_local(rfc3339)
        .map(|t| format!("{:02}.{:02}.{}", t.day(), u8::from(t.month()), t.year()))
        .unwrap_or_default()
}

/// "25.10.2026 13:02".
pub fn date_time(rfc3339: &str) -> String {
    format!("{} {}", date(rfc3339), clock(rfc3339))
}

/// Whether the time is still to come.
pub fn is_future(rfc3339: &str) -> bool {
    parse_local(rfc3339).is_some_and(|t| t > now_local())
}

/// The day a message is on, to tell days apart.
pub fn day_of(rfc3339: &str) -> Option<time::Date> {
    parse_local(rfc3339).map(|t| t.date())
}

/// "online", "last seen 5 min ago", "last seen today at 14:05", or "last
/// seen recently" when the time is hidden.
pub fn presence(online: bool, last_seen: Option<&str>) -> String {
    if online {
        return "online".into();
    }
    let Some(seen) = last_seen.and_then(parse_local) else {
        return "last seen recently".into();
    };
    let now = now_local();
    let ago = now - seen;
    if ago < Duration::minutes(1) {
        return "last seen just now".into();
    }
    if ago < Duration::hours(1) {
        return format!("last seen {} min ago", ago.whole_minutes());
    }
    let at = hm(seen);
    if same_day(seen, now) {
        format!("last seen today at {at}")
    } else if same_day(seen, local(now - Duration::days(1))) {
        format!("last seen yesterday at {at}")
    } else if seen.year() == now.year() {
        format!("last seen {:02}.{:02} at {at}", seen.day(), u8::from(seen.month()))
    } else {
        format!("last seen {:02}.{:02}.{} at {at}", seen.day(), u8::from(seen.month()), seen.year())
    }
}

/// Now, as the server writes times.
pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// Minutes between two times from the server (none if either is unknown).
pub fn minutes_between(a: &str, b: &str) -> Option<i64> {
    let (a, b) = (parse_local(a)?, parse_local(b)?);
    Some((b - a).whole_minutes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presence_texts() {
        assert_eq!(presence(true, None), "online");
        assert_eq!(presence(false, None), "last seen recently");
        assert_eq!(presence(false, Some(&now_rfc3339())), "last seen just now");
    }
}
