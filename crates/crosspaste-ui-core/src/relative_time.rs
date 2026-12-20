//! Relative time thresholds and formatting matching Kotlin `DateUtils.getRelativeTime`.

/// Relative time bucket matching Kotlin's `DateUtils.getRelativeTime` keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeTimeUnit {
    Now,
    SecondsAgo,
    MinutesAgo,
    HoursAgo,
    DaysAgo,
    WeeksAgo,
    MonthsAgo,
    YearsAgo,
}

/// Relative time value and formatted fallback label for a paste timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeTime {
    pub value: Option<u32>,
    pub unit: RelativeTimeUnit,
    pub label: String,
}

const SECOND_MS: i64 = 1_000;
const MINUTE_MS: i64 = 60 * SECOND_MS;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Computes the relative time bucket and numeric count matching Kotlin `DateUtils.getRelativeTime`.
pub(crate) fn compute_relative_time_bucket(
    timestamp_ms: i64,
    now_ms: i64,
) -> (RelativeTimeUnit, Option<u32>) {
    let diff_ms = now_ms.saturating_sub(timestamp_ms);
    if diff_ms < 10 * SECOND_MS {
        return (RelativeTimeUnit::Now, None);
    }
    if diff_ms < MINUTE_MS {
        return (
            RelativeTimeUnit::SecondsAgo,
            Some((diff_ms / SECOND_MS) as u32),
        );
    }
    if diff_ms < HOUR_MS {
        return (
            RelativeTimeUnit::MinutesAgo,
            Some((diff_ms / MINUTE_MS) as u32),
        );
    }
    if diff_ms < DAY_MS {
        return (RelativeTimeUnit::HoursAgo, Some((diff_ms / HOUR_MS) as u32));
    }
    let days = diff_ms / DAY_MS;
    if days < 7 {
        return (RelativeTimeUnit::DaysAgo, Some(days as u32));
    }
    if days < 31 {
        return (RelativeTimeUnit::WeeksAgo, Some((days / 7) as u32));
    }
    if days < 365 {
        return (RelativeTimeUnit::MonthsAgo, Some((days / 30) as u32));
    }
    let years = (days / 365).min(i64::from(u32::MAX)) as u32;
    (RelativeTimeUnit::YearsAgo, Some(years))
}

/// Computes the relative time bucket and English label for `timestamp_ms` relative to `now_ms`,
/// matching Kotlin `DateUtils.getRelativeTime`.
pub fn format_relative_time(timestamp_ms: i64, now_ms: i64) -> RelativeTime {
    crate::i18n::I18nCatalog::global().format_relative_time(
        crate::i18n::DEFAULT_LOCALE,
        timestamp_ms,
        now_ms,
    )
}

/// Computes relative time labels for a batch of timestamps using the current system wall clock.
pub fn format_relative_times_now(timestamps_ms: &[i64]) -> Vec<RelativeTime> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    timestamps_ms
        .iter()
        .map(|&ts| format_relative_time(ts, now_ms))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_kotlin_date_utils_thresholds() {
        let now = 2_000_000_000_000_i64;
        assert_eq!(
            format_relative_time(now + 5_000, now),
            RelativeTime {
                value: None,
                unit: RelativeTimeUnit::Now,
                label: "just now".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 9_999, now).unit,
            RelativeTimeUnit::Now
        );
        assert_eq!(
            format_relative_time(now - 10_000, now),
            RelativeTime {
                value: Some(10),
                unit: RelativeTimeUnit::SecondsAgo,
                label: "10 seconds ago".into(),
            }
        );
        assert_eq!(format_relative_time(now - 59_999, now).value, Some(59));
        assert_eq!(
            format_relative_time(now - MINUTE_MS, now),
            RelativeTime {
                value: Some(1),
                unit: RelativeTimeUnit::MinutesAgo,
                label: "1 minutes ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 2 * HOUR_MS, now),
            RelativeTime {
                value: Some(2),
                unit: RelativeTimeUnit::HoursAgo,
                label: "2 hours ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 6 * DAY_MS, now),
            RelativeTime {
                value: Some(6),
                unit: RelativeTimeUnit::DaysAgo,
                label: "6 days ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 7 * DAY_MS, now),
            RelativeTime {
                value: Some(1),
                unit: RelativeTimeUnit::WeeksAgo,
                label: "1 weeks ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 30 * DAY_MS, now),
            RelativeTime {
                value: Some(4),
                unit: RelativeTimeUnit::WeeksAgo,
                label: "4 weeks ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 31 * DAY_MS, now),
            RelativeTime {
                value: Some(1),
                unit: RelativeTimeUnit::MonthsAgo,
                label: "1 months ago".into(),
            }
        );
        assert_eq!(
            format_relative_time(now - 365 * DAY_MS, now),
            RelativeTime {
                value: Some(1),
                unit: RelativeTimeUnit::YearsAgo,
                label: "1 years ago".into(),
            }
        );
    }
}
