use gpui::SharedString;
use i18n::t;

use crate::shared::hero::release_date_label;

/// A day as a release date, from a Unix time. No time gives no text.
pub(crate) fn stamp(seconds: Option<i64>) -> SharedString {
    seconds
        .and_then(|seconds| jiff::Timestamp::new(seconds, 0).ok())
        .map(|stamp| release_date_label(&stamp.strftime("%Y-%m-%d").to_string()))
        .unwrap_or_default()
}

/// A Unix time in milliseconds as a local clock time, `HH:MM:SS`.
pub(crate) fn clock_ms(ms: u64) -> SharedString {
    let seconds = (ms / 1000).min(i64::MAX as u64) as i64;
    let nanos = ((ms % 1000) as i32) * 1_000_000;
    let Some(stamp) = jiff::Timestamp::new(seconds, nanos).ok() else {
        return SharedString::default();
    };
    stamp
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
        .into()
}

/// How long ago a Unix time was, in minutes up to an hour, then by day and clock time.
pub(crate) fn relative_stamp(seconds: Option<i64>) -> SharedString {
    let Some(stamp) = seconds.and_then(|seconds| jiff::Timestamp::new(seconds, 0).ok()) else {
        return SharedString::default();
    };
    let zone = jiff::tz::TimeZone::system();
    let now = jiff::Timestamp::now();
    let played = stamp.to_zoned(zone.clone());
    let today = now.to_zoned(zone).date();
    let minutes = (now.as_second() - stamp.as_second()) / 60;
    let time = played.strftime("%H:%M").to_string();

    match (minutes, played.date()) {
        (..=0, _) => t!("date-just-now"),
        (1, _) => t!("date-minute-ago"),
        (..=59, _) => t!("date-minutes-ago", count = minutes),
        (_, day) if day == today => t!("date-today", time = &time),
        (_, day) if today.yesterday().is_ok_and(|past| past == day) => {
            t!("date-yesterday", time = &time)
        }
        _ => {
            let date = release_date_label(&played.strftime("%Y-%m-%d").to_string());
            t!("date-time", date = &date, time = &time)
        }
    }
}

/// A count in the locale's digit grouping.
pub(crate) fn count(value: u64) -> SharedString {
    let group = t!("number-group");
    let digits = value.to_string();
    let first = match digits.len() % 3 {
        0 => 3,
        remainder => remainder,
    };
    let mut grouped = digits[..first].to_owned();
    for chunk in digits.as_bytes()[first..].chunks(3) {
        grouped.push_str(&group);
        grouped.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    SharedString::from(grouped)
}

#[cfg(test)]
mod tests {
    use super::count;

    #[test]
    fn groups_count() {
        assert_eq!(count(999), "999");
        assert_eq!(count(1_234), "1,234");
        assert_eq!(count(12_345_678), "12,345,678");
    }
}