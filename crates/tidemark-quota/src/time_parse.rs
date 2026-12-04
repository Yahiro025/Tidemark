//! ISO 8601 stamps as .NET's `DateTimeOffset.TryParse` reads them
//! (`internal/core/stamp.go`, `quota.ParseTime`).
//!
//! A stamp is a date, optionally `THH:mm[:ss[.f…]]`, optionally `Z` or
//! `±HH[:mm]`. An offset means local time, `Z` means UTC, and no zone means the
//! machine's local zone. The instant is kept as UTC ticks (100 ns since
//! 0001-01-01), exactly as the Go port keeps it, so a 7-digit fraction truncates
//! the same way.

use chrono::{DateTime, Datelike, Local, NaiveDateTime, Offset, Timelike, Utc};

pub const TICKS_PER_SEC: i64 = 10_000_000;
const TICKS_PER_DAY: i64 = 86_400 * TICKS_PER_SEC;
/// `DateTime.UnixEpoch.Ticks`.
pub const UNIX_TICKS: i64 = 621_355_968_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampKind {
    Unspecified,
    Utc,
    Local,
}

/// A .NET `DateTime`: ticks plus kind. For UTC and Local the ticks are UTC; for
/// Unspecified they are the wall clock as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub ticks: i64,
    pub kind: StampKind,
}

impl Stamp {
    /// `Stamp.UTCTicks`: an Unspecified time is taken as local.
    pub fn utc_ticks(self) -> i64 {
        if self.kind == StampKind::Unspecified {
            return self.ticks - local_offset_min_wall(self.ticks) * 60 * TICKS_PER_SEC;
        }
        self.ticks
    }

    /// The instant as UTC.
    pub fn to_utc(self) -> Option<DateTime<Utc>> {
        let delta = self.utc_ticks() - UNIX_TICKS;
        let secs = floor_div(delta, TICKS_PER_SEC);
        let nanos = (delta - secs * TICKS_PER_SEC) * 100;
        DateTime::from_timestamp(secs, nanos as u32)
    }
}

/// `quota.ParseTime`: the instant in UTC, or `None` for a stamp the C# would
/// refuse.
pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    parse_stamp(s.trim())?.to_utc()
}

/// `core.ParseStamp`.
pub fn parse_stamp(s: &str) -> Option<Stamp> {
    let b = s.as_bytes();
    if b.len() > 42 {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        if to > b.len() {
            return None;
        }
        let mut value: i64 = 0;
        for &c in &b[from..to] {
            if !c.is_ascii_digit() {
                return None;
            }
            value = value * 10 + i64::from(c - b'0');
        }
        Some(value)
    };
    let at = |i: usize| -> u8 { b.get(i).copied().unwrap_or(0) };

    let y = num(0, 4)?;
    let mo = num(5, 7)?;
    let d = num(8, 10)?;
    if at(4) != b'-'
        || at(7) != b'-'
        || !(1..=12).contains(&mo)
        || d < 1
        || d > days_in(y, mo)
        || y < 1
    {
        return None;
    }
    let mut ticks = days_from_civil(y, mo, d) * TICKS_PER_DAY;
    let mut i = 10;
    let mut kind = StampKind::Unspecified;
    if i < b.len() {
        if b[i] != b'T' {
            return None;
        }
        let h = num(11, 13)?;
        let mi = num(14, 16)?;
        if at(13) != b':' || h > 23 || mi > 59 {
            return None;
        }
        ticks += (h * 3600 + mi * 60) * TICKS_PER_SEC;
        i = 16;
        if at(i) == b':' {
            let sec = num(17, 19)?;
            if sec > 59 {
                return None;
            }
            ticks += sec * TICKS_PER_SEC;
            i = 19;
            if at(i) == b'.' {
                i += 1;
                let st = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i == st || i - st > 16 {
                    return None;
                }
                let mut f: i64 = 0;
                for (k, &byte) in b.iter().enumerate().take(i).skip(st) {
                    if k - st < 7 {
                        f = f * 10 + i64::from(byte - b'0');
                    }
                }
                for _ in (i - st)..7 {
                    f *= 10;
                }
                ticks += f;
            }
        }
        match at(i) {
            _ if i >= b.len() => {}
            b'Z' if i + 1 == b.len() => kind = StampKind::Utc,
            c @ (b'+' | b'-') => {
                let oh = num(i + 1, i + 3)?;
                let om = match b.len() - i {
                    3 => 0,
                    6 => {
                        if b[i + 3] != b':' {
                            return None;
                        }
                        num(i + 4, i + 6)?
                    }
                    _ => return None,
                };
                if oh > 14 || om > 59 {
                    return None;
                }
                let mut off = oh * 60 + om;
                if c == b'-' {
                    off = -off;
                }
                ticks -= off * 60 * TICKS_PER_SEC;
                kind = StampKind::Local;
            }
            _ => return None,
        }
    }
    Some(Stamp { ticks, kind })
}

/// `quota.FormatLocal`: a .NET date pattern made of `d`, `MMM`, `HH` and `mm`,
/// in local time. `MMM` is English.
pub fn format_local(t: DateTime<Utc>, pattern: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let l = t.with_timezone(&Local);
    let mut out = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("MMM") {
            out.push_str(MONTHS[(l.month() - 1) as usize]);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("HH") {
            out.push_str(&format!("{:02}", l.hour()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix("mm") {
            out.push_str(&format!("{:02}", l.minute()));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('d') {
            out.push_str(&l.day().to_string());
            rest = after;
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `quota.sameLocalDay`: both instants fall on one calendar day here.
pub fn same_local_day(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    let a = a.with_timezone(&Local);
    let b = b.with_timezone(&Local);
    a.date_naive() == b.date_naive()
}

/// The machine zone's offset in minutes at a UTC instant (in ticks).
pub fn local_offset_min(utc_ticks: i64) -> i64 {
    let secs = floor_div(utc_ticks - UNIX_TICKS, TICKS_PER_SEC);
    let Some(utc) = DateTime::from_timestamp(secs, 0) else {
        return 0;
    };
    let local = utc.with_timezone(&Local);
    i64::from(local.offset().fix().local_minus_utc()) / 60
}

/// The offset at the instant a wall time would be in UTC, corrected once.
fn local_offset_min_wall(wall_ticks: i64) -> i64 {
    let first = local_offset_min(wall_ticks);
    local_offset_min(wall_ticks - first * 60 * TICKS_PER_SEC)
}

pub fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    if a % b != 0 && (a < 0) != (b < 0) {
        q - 1
    } else {
        q
    }
}

fn days_in(y: i64, m: i64) -> i64 {
    match m {
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 0001-01-01 (Howard Hinnant's algorithm, shifted from 1970).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let mut y = y;
    if m <= 2 {
        y -= 1;
    }
    let era = floor_div(y, 400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + 719_162
}

/// A `NaiveDateTime` for the wall clock of a Stamp, for readers that need one.
pub fn stamp_naive(s: Stamp) -> Option<NaiveDateTime> {
    let utc = s.to_utc()?;
    Some(utc.naive_utc())
}

/// Parse an RFC 3339 stamp through the same rules, for readers that already
/// hold an instant.
pub fn parse_rfc3339(s: &str) -> Option<DateTime<Utc>> {
    parse_time(s)
}

/// The process clock, for a caller that has no `chrono` dependency of its own.
pub fn utc_now() -> DateTime<Utc> {
    Utc::now()
}

/// Format an instant the way Go's `time.Time` JSON marshaller does:
/// RFC3339Nano with the fraction trimmed.
pub fn format_rfc3339_nano(t: DateTime<Utc>) -> String {
    let mut out = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.timestamp_subsec_nanos();
    if nanos != 0 {
        let mut fraction = format!("{nanos:09}");
        while fraction.ends_with('0') {
            fraction.pop();
        }
        out.push('.');
        out.push_str(&fraction);
    }
    out.push('Z');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone};

    /// Vectors from `internal/core/stamp_test.go` and `quota`'s reset tests.
    #[test]
    fn parse_time_matches_go_vectors() {
        let utc = |s: &str| parse_time(s).unwrap_or_else(|| panic!("{s} did not parse"));
        assert_eq!(
            utc("2026-09-28T16:44:07.1234567Z"),
            Utc.with_ymd_and_hms(2026, 9, 28, 16, 44, 7).unwrap()
                + chrono::Duration::nanoseconds(123_456_700)
        );
        assert_eq!(
            utc("2026-09-28T16:44:07Z"),
            Utc.with_ymd_and_hms(2026, 9, 28, 16, 44, 7).unwrap()
        );
        // A date with no zone is local midnight, so compare its local wall clock.
        let leap = utc("2024-02-29");
        assert_eq!(format_local(leap, "d MMM"), "29 Feb");
        assert_eq!(leap.with_timezone(&Local).year(), 2024);
        assert_eq!(format_local(leap, "HH:mm"), "00:00");
        // A 9-digit fraction truncates to 7 digits, as the Go port keeps ticks.
        assert_eq!(
            format_rfc3339_nano(utc("2026-09-28T16:44:07.123456789Z")),
            "2026-09-28T16:44:07.1234567Z"
        );
        // An offset is the same instant.
        assert_eq!(
            utc("2026-09-28T18:44:07.5+02:00"),
            utc("2026-09-28T16:44:07.5Z")
        );
        assert_eq!(
            utc("2026-09-28T18:44+02"),
            Utc.with_ymd_and_hms(2026, 9, 28, 16, 44, 0).unwrap()
        );
        for bad in [
            "2026-9-28",
            "2026-02-30",
            "2026-09-28 16:44",
            "2026-09-28T25:00",
            "2026-09-28T16:44:07+0200",
            "2026-09-28T16:44:07.Z",
            "x",
        ] {
            assert!(parse_time(bad).is_none(), "{bad} parsed");
        }
        // The 42-character cap.
        let long = format!("2026-09-28T16:44:07.{}Z", "1".repeat(30));
        assert!(parse_time(&long).is_none());
    }

    #[test]
    fn missing_zone_is_local_and_z_is_utc() {
        let wall = NaiveDate::from_ymd_opt(2026, 9, 28)
            .unwrap()
            .and_hms_opt(18, 44, 7)
            .unwrap();
        let local = parse_stamp("2026-09-28T18:44:07").unwrap();
        assert_eq!(local.kind, StampKind::Unspecified);
        let utc = parse_stamp("2026-09-28T18:44:07Z").unwrap();
        assert_eq!(utc.kind, StampKind::Utc);
        let offset = parse_stamp("2026-09-28T18:44:07+02:00").unwrap();
        assert_eq!(offset.kind, StampKind::Local);
        // An unspecified stamp is the host's local wall clock. It only reads as
        // the same instant as Z on a host whose zone is UTC, which is why CI is
        // the case that catches a guess: assert the local reading, and assert
        // the difference only where the host offset is nonzero.
        let expected_local = Local
            .from_local_datetime(&wall)
            .earliest()
            .map(|t| t.with_timezone(&Utc));
        assert_eq!(local.to_utc(), expected_local);
        if Local::now().offset().fix().local_minus_utc() != 0 {
            assert_ne!(local.to_utc(), utc.to_utc());
        }
        assert_eq!(offset.to_utc(), parse_time("2026-09-28T16:44:07Z"));
        assert_eq!(format_local(local.to_utc().unwrap(), "HH:mm"), "18:44");
    }

    #[test]
    fn format_local_handles_the_four_tokens() {
        let t = Utc.with_ymd_and_hms(2026, 10, 1, 12, 5, 0).unwrap();
        let shown = format_local(t, "d MMM HH:mm");
        assert!(shown.contains("Oct"), "{shown}");
        assert!(shown.ends_with(":05") || shown.contains(":05"), "{shown}");
        assert_eq!(format_local(t, "HH:mm").len(), 5);
    }

    #[test]
    fn rfc3339_format_trims_the_fraction() {
        let t = Utc.with_ymd_and_hms(2026, 10, 22, 12, 0, 0).unwrap();
        assert_eq!(format_rfc3339_nano(t), "2026-10-22T12:00:00Z");
        let t = t + chrono::Duration::milliseconds(120);
        assert_eq!(format_rfc3339_nano(t), "2026-10-22T12:00:00.12Z");
    }
}
