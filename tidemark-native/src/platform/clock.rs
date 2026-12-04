//! The machine's current UTC offset, for the quota reset clock.
//!
//! `time`'s `local-offset` feature is off on purpose, and `SystemTimeToFileTime`
//! would need one more `windows` feature this crate does not pin. `GetLocalTime`
//! and `GetSystemTime` give the same two wall clocks, so the offset is the
//! difference of their civil dates and times, which needs no conversion API.

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};

/// Local wall clock minus UTC, in seconds. `0` when the civil date is not a real
/// one, which paints UTC rather than a made-up local time.
pub fn local_utc_offset_secs() -> i32 {
    let (local, utc) = unsafe { (GetLocalTime(), GetSystemTime()) };
    match (unix_seconds(local), unix_seconds(utc)) {
        (Some(local), Some(utc)) => ((local - utc).clamp(-50_400, 50_400)) as i32,
        _ => 0,
    }
}

/// Seconds since 1970-01-01 for a `SYSTEMTIME` read as a wall clock.
fn unix_seconds(time: SYSTEMTIME) -> Option<i64> {
    if time.wMonth == 0 || time.wDay == 0 {
        return None;
    }
    let days = days_from_civil(time.wYear as i64, time.wMonth as u32, time.wDay as u32);
    Some(
        days * 86_400
            + i64::from(time.wHour) * 3_600
            + i64::from(time.wMinute) * 60
            + i64::from(time.wSecond),
    )
}

/// Days since 1970-01-01 for a proleptic Gregorian date. Shifted-era algorithm,
/// valid for every year Windows can report.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let month = month as i64;
    let day = day as i64;
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            ..Default::default()
        }
    }

    #[test]
    fn civil_dates_convert_to_the_known_epoch_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1970, 1, 2), 1);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 12, 1), 20_788);
    }

    #[test]
    fn offset_survives_a_day_boundary() {
        // 00:30 local on 2 Dec against 23:30 UTC on 1 Dec is +1 h.
        let local = unix_seconds(at(2026, 12, 2, 0, 30)).unwrap();
        let utc = unix_seconds(at(2026, 12, 1, 23, 30)).unwrap();
        assert_eq!(local - utc, 3_600);
        // And a negative zone across the same boundary.
        let local = unix_seconds(at(2026, 12, 1, 22, 0)).unwrap();
        let utc = unix_seconds(at(2026, 12, 2, 1, 0)).unwrap();
        assert_eq!(local - utc, -10_800);
    }

    #[test]
    fn offset_is_a_real_zone_between_utc_minus_14_and_plus_14() {
        let offset = local_utc_offset_secs();
        assert!(
            (-50_400..=50_400).contains(&offset),
            "offset {offset} is outside the real zone range"
        );
        // Every zone Windows ships is a whole number of quarter hours.
        assert_eq!(
            offset % 900,
            0,
            "offset {offset} is not quarter-hour aligned"
        );
    }
}
