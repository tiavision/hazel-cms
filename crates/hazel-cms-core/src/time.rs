//! Timestamps are stored and served as RFC 3339 UTC strings with millisecond precision, so they
//! sort correctly as text in any SQL backend.

use time::{OffsetDateTime, format_description::FormatItem, macros::format_description};

const FORMAT: &[FormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z");

/// The current time as `2026-01-21T09:00:00.000Z`.
pub fn now() -> String {
    format(OffsetDateTime::now_utc())
}

pub fn format(t: OffsetDateTime) -> String {
    t.to_offset(time::UtcOffset::UTC)
        .format(FORMAT)
        .expect("a UTC timestamp always formats")
}

/// The time `seconds` from now (negative for the past), in the same format as [`now`].
pub fn from_now(seconds: i64) -> String {
    format(OffsetDateTime::now_utc() + time::Duration::seconds(seconds))
}

/// The time `d` ago, in the same format as [`now`]; `None` when no date is that far back.
pub fn ago(d: std::time::Duration) -> Option<String> {
    let d = time::Duration::try_from(d).ok()?;
    OffsetDateTime::now_utc().checked_sub(d).map(format)
}

/// The time `seconds` after `s`; `None` when that is no date, or `s` does not parse.
pub fn after(s: &str, seconds: i64) -> Option<String> {
    parse(s)?.checked_add(time::Duration::seconds(seconds)).map(format)
}

/// Whole seconds from now until `s` (negative when it has passed; 0 when it does not parse).
pub fn seconds_until(s: &str) -> i64 {
    parse(s).map_or(0, |t| (t - OffsetDateTime::now_utc()).whole_seconds())
}

/// How long ago `s` was (zero when it is in the future; `None` when it does not parse).
pub fn age(s: &str) -> Option<std::time::Duration> {
    parse(s).map(|t| (OffsetDateTime::now_utc() - t).try_into().unwrap_or_default())
}

/// Parses a timestamp written by [`now`] or [`from_now`].
pub fn parse(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn fixed_width_and_utc() {
        let s = super::now();
        assert_eq!(s.len(), 24, "{s}");
        assert!(s.ends_with('Z'));
        assert!(super::from_now(-60) < s && s < super::from_now(60));
        assert!(super::parse(&s).is_some());
        assert!(super::ago(std::time::Duration::from_secs(60)).unwrap() < s);
        assert_eq!(super::ago(std::time::Duration::MAX), None);
        assert_eq!(
            super::after("2026-01-31T09:00:00.000Z", 86_400).as_deref(),
            Some("2026-02-01T09:00:00.000Z")
        );
        assert_eq!(super::after(&s, i64::from(u32::MAX) * 86_400), None);
    }
}
