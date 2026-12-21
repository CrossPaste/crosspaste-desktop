use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};

pub fn now_epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Fallback date directory used when an out-of-range `epoch_millis` (e.g. from a corrupt or
/// adversarial archive) cannot be represented by `chrono::NaiveDate`, preserving the 4-segment
/// `<appInstanceId>/<yyyy-MM-dd>/<id>/<fileName>` layout.
const FALLBACK_YMD: &str = "1970-01-01";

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
    }
}
