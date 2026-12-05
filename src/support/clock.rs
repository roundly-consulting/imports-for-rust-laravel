//! The package's clock: UTC, whole seconds (PHP's `Clock`), and the stored format.

use laravel::time::Timestamp;

/// Now, in UTC, at the start of the second.
pub(crate) fn now() -> Timestamp {
    whole(laravel::now().timestamp())
}

/// `instant` cut to the second.
pub(crate) fn whole(instant: Timestamp) -> Timestamp {
    Timestamp::from_second(instant.as_second()).unwrap_or(instant)
}

/// A stored `Y-m-d H:i:s[.u]` (or RFC 3339) value as UTC.
pub(crate) fn parse(text: &str) -> Option<Timestamp> {
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Some(instant);
    }
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", text.get(..19)?).ok()?;
    civil
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}

/// `instant` plus `span` (saturating at the end of time).
pub(crate) fn add(instant: Timestamp, span: std::time::Duration) -> Timestamp {
    jiff::SignedDuration::try_from(span)
        .ok()
        .and_then(|span| instant.checked_add(span).ok())
        .unwrap_or(Timestamp::MAX)
}

/// `instant` minus `span` (saturating at the earliest instant).
pub(crate) fn subtract(instant: Timestamp, span: std::time::Duration) -> Timestamp {
    let span = jiff::SignedDuration::try_from(span).unwrap_or(jiff::SignedDuration::MAX);
    instant.checked_sub(span).unwrap_or(Timestamp::MIN)
}
