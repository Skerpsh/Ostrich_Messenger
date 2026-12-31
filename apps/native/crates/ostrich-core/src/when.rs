//! Times in this computer's time zone. The `time` crate will not tell the
//! local offset once a program has more than one thread (on Linux and the
//! BSDs), so the zone is read here from the system's time zone database,
//! with daylight saving time right for each moment.

use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

fn zone() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::system()
}

/// The local offset at a moment (UTC if the zone is not known).
pub fn offset_at(t: OffsetDateTime) -> UtcOffset {
    let Ok(ts) = jiff::Timestamp::from_second(t.unix_timestamp()) else {
        return UtcOffset::UTC;
    };
    UtcOffset::from_whole_seconds(zone().to_offset(ts).seconds()).unwrap_or(UtcOffset::UTC)
}

/// A moment as the local clock showed it.
pub fn local(t: OffsetDateTime) -> OffsetDateTime {
    t.to_offset(offset_at(t))
}

pub fn now_local() -> OffsetDateTime {
    local(OffsetDateTime::now_utc())
}

/// A time from the server (RFC 3339), in local time.
pub fn parse_local(rfc3339: &str) -> Option<OffsetDateTime> {
    let t = OffsetDateTime::parse(rfc3339, &time::format_description::well_known::Rfc3339).ok()?;
    Some(local(t))
}

/// A wall-clock time typed by the user, as a moment: the earlier one where
/// the clock goes back, the time after the gap where it jumps forward.
pub fn assume_local(p: PrimitiveDateTime) -> Option<OffsetDateTime> {
    let civil = jiff::civil::DateTime::new(
        i16::try_from(p.year()).ok()?,
        u8::from(p.month()) as i8,
        p.day() as i8,
        p.hour() as i8,
        p.minute() as i8,
        p.second() as i8,
        0,
    )
    .ok()?;
    let ts = zone().to_ambiguous_timestamp(civil).compatible().ok()?;
    OffsetDateTime::from_unix_timestamp(ts.as_second()).ok().map(local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_moment() {
        let t = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
        assert_eq!(local(t).unix_timestamp(), t.unix_timestamp());
        let wall = PrimitiveDateTime::new(local(t).date(), local(t).time());
        assert_eq!(assume_local(wall).unwrap().unix_timestamp(), t.unix_timestamp());
    }
}
