use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, NaiveDate, TimeZone};

pub fn now_epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Fallback date directory used when an out-of-range `epoch_millis` (e.g. from a corrupt or
/// adversarial archive) cannot be represented by `chrono::NaiveDate`, preserving the 4-segment
/// `<appInstanceId>/<yyyy-MM-dd>/<id>/<fileName>` layout.
const FALLBACK_YMD: &str = "1970-01-01";

/// Local calendar date (`yyyy-MM-dd`) for the current system time.
pub fn local_today_ymd() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

/// Local wall-clock timestamp with millisecond precision (`yyyy-MM-dd HH:mm:ss.SSS`),
/// matching Kotlin Logback `%date` formatting.
pub fn local_timestamp_millis() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

/// Signed calendar-day delta (`newer_ymd - older_ymd`) between two `yyyy-MM-dd` strings.
/// Returns `None` if either string is not a valid calendar date.
pub fn ymd_days_between(older_ymd: &str, newer_ymd: &str) -> Option<i64> {
    let older = NaiveDate::parse_from_str(older_ymd, "%Y-%m-%d").ok()?;
    let newer = NaiveDate::parse_from_str(newer_ymd, "%Y-%m-%d").ok()?;
    Some(newer.signed_duration_since(older).num_days())
}

/// Kotlin `DateUtils.getYMD(epochMillisecondsToLocalDateTime(epoch_millis))`: the date in the
/// system time zone as `yyyy-MM-dd`.
pub fn local_ymd(epoch_millis: i64) -> String {
    Local
        .timestamp_millis_opt(epoch_millis)
        .earliest()
        .map_or_else(
            || FALLBACK_YMD.to_owned(),
            |time| time.format("%Y-%m-%d").to_string(),
        )
}

/// Returns the local calendar date (`yyyy-MM-dd`) for `epoch_millis` followed by its immediate
/// preceding and succeeding calendar days (computed via [`NaiveDate::pred_opt`] / `succ_opt`, so
/// 23-hour spring-forward DST days are never skipped).
pub fn local_ymd_with_neighbors(epoch_millis: i64) -> Vec<String> {
    match Local.timestamp_millis_opt(epoch_millis).earliest() {
        Some(time) => ymd_with_neighbors_for_date(time.date_naive()),
        None => vec![FALLBACK_YMD.to_owned()],
    }
}

fn ymd_with_neighbors_for_date(date: NaiveDate) -> Vec<String> {
    let mut dates = Vec::with_capacity(3);
    dates.push(date.format("%Y-%m-%d").to_string());
    if let Some(prev) = date.pred_opt() {
        dates.push(prev.format("%Y-%m-%d").to_string());
    }
    if let Some(next) = date.succ_opt() {
        dates.push(next.format("%Y-%m-%d").to_string());
    }
    dates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ymd_formats_the_local_date() {
        // 2024-03-01T12:00:00Z: 2024-03-01 from UTC-12 to UTC+11, 2024-03-02 in UTC+12 to +14.
        let date = local_ymd(1_709_294_400_000);
        assert!(
            ["2024-03-01", "2024-03-02"].contains(&date.as_str()),
            "{date}"
        );
        assert_eq!(local_ymd(i64::MIN), FALLBACK_YMD);
        assert_eq!(local_ymd(i64::MAX), FALLBACK_YMD);
        assert_eq!(local_ymd_with_neighbors(i64::MIN), vec![FALLBACK_YMD]);
        assert_eq!(local_ymd_with_neighbors(i64::MAX), vec![FALLBACK_YMD]);
    }

    #[test]
    fn calendar_date_neighbors_do_not_skip_dst_days() {
        // 2025-03-10 follows the 23-hour US spring-forward day (2025-03-09). Calendar arithmetic
        // must always include 2025-03-09 instead of subtracting a fixed 86_400_000 ms.
        let dst_after = NaiveDate::from_ymd_opt(2025, 3, 10).unwrap();
        assert_eq!(
            ymd_with_neighbors_for_date(dst_after),
            vec!["2025-03-10", "2025-03-09", "2025-03-11"]
        );
        let neighbors = local_ymd_with_neighbors(1_709_294_400_000);
        assert_eq!(neighbors.len(), 3);
        assert_eq!(neighbors[0], local_ymd(1_709_294_400_000));
    }
}
