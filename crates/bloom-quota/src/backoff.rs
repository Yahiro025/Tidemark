//! 429 rate-limit backoff (`quota/backoff.go`).
//!
//! One record per host. A read inside the window returns the failure text with
//! the remaining wait recomputed, and makes no HTTP call. A successful read
//! clears the record. `Retry-After` is delta-seconds or an HTTP date, and the
//! delay is `max(5 min, Retry-After)` capped at one hour.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};

use crate::model::Reading;

#[derive(Clone, Debug)]
struct Entry {
    until: DateTime<Utc>,
    service: String,
}

fn entries() -> &'static Mutex<HashMap<String, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clear every record. Tests call this between cases.
pub fn reset_backoff() {
    entries().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Normalise a URL or host to a lowercase host key.
pub fn backoff_key(raw: &str) -> String {
    if let Some(host) = host_of(raw) {
        return host.to_lowercase();
    }
    if let Some(host) = host_of(&format!("http://{raw}")) {
        return host.to_lowercase();
    }
    raw.trim().to_lowercase()
}

fn host_of(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() {
        return None;
    }
    // Drop userinfo; keep the port, as Go's url.Host does.
    Some(authority.rsplit('@').next().unwrap_or(authority))
}

/// Whether `target` is blocked at `now`. A blocked read gets the failure text
/// with the remaining wait; an expired record is dropped.
pub fn check_backoff(target: &str, now: DateTime<Utc>) -> Option<Reading> {
    let key = backoff_key(target);
    let mut guard = entries().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.get(&key)?.clone();
    if now < entry.until {
        let remaining = (entry.until - now).to_std().unwrap_or_default();
        return Some(Reading::fail(format!(
            "{} is limiting usage checks; trying again in {}.",
            entry.service,
            retry_minutes(remaining)
        )));
    }
    guard.remove(&key);
    None
}

/// Remove a block, after a successful response.
pub fn clear_backoff(target: &str) {
    let key = backoff_key(target);
    entries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
}

/// Parse `Retry-After`: delta-seconds or an HTTP date, relative to `now`.
pub fn parse_retry_after(header: &str, now: DateTime<Utc>) -> Option<Duration> {
    let header = header.trim();
    if header.is_empty() {
        return None;
    }
    match header.parse::<i64>() {
        Ok(sec) if sec >= 0 => return Some(Duration::from_secs(sec.min(3600) as u64)),
        Ok(_) => {}
        Err(_) => {
            // Atoi's range error on a non-negative value means "far future".
            if header.chars().all(|c| c.is_ascii_digit()) {
                return Some(Duration::from_secs(3600));
            }
        }
    }
    let at = parse_http_date(header)?;
    let delay = at - now;
    Some(delay.to_std().unwrap_or_default())
}

fn parse_http_date(header: &str) -> Option<DateTime<Utc>> {
    const FORMATS: [&str; 3] = [
        "%a, %d %b %Y %H:%M:%S GMT",
        "%A, %d-%b-%y %H:%M:%S GMT",
        "%a %b %e %H:%M:%S %Y",
    ];
    for format in FORMATS {
        if let Ok(naive) = NaiveDateTime::parse_from_str(header, format) {
            return Some(Utc.from_utc_datetime(&naive));
        }
    }
    None
}

/// Backoff duration rounded up to minutes, with the wording the widget uses.
pub fn retry_minutes(d: Duration) -> String {
    let mins = (d.as_secs_f64() / 60.0).ceil() as i64;
    if mins <= 1 {
        return "a minute".to_string();
    }
    if mins == 5 {
        return "five minutes".to_string();
    }
    format!("{mins} minutes")
}

/// Register a 429 for `target`, honoring `Retry-After`. Returns the failure
/// reading the caller should show.
pub fn record_backoff(
    target: &str,
    service: &str,
    retry_after: &str,
    now: DateTime<Utc>,
) -> Reading {
    let key = backoff_key(target);
    let mut delay = Duration::from_secs(5 * 60);
    if let Some(retry) = parse_retry_after(retry_after, now) {
        if retry > delay {
            delay = retry;
        }
    }
    if delay > Duration::from_secs(3600) {
        delay = Duration::from_secs(3600);
    }
    let reading = Reading::fail(format!(
        "{service} is limiting usage checks; trying again in {}.",
        retry_minutes(delay)
    ));
    let until =
        now + chrono::Duration::from_std(delay).unwrap_or_else(|_| chrono::Duration::hours(1));
    entries().lock().unwrap_or_else(|e| e.into_inner()).insert(
        key,
        Entry {
            until,
            service: service.to_string(),
        },
    );
    reading
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_key_is_the_lowercase_host() {
        assert_eq!(backoff_key("https://API.Example.com/x"), "api.example.com");
        assert_eq!(backoff_key("api.example.com"), "api.example.com");
        assert_eq!(backoff_key("https://user@Host:8443"), "host:8443");
    }

    #[test]
    fn retry_after_clamps_huge_values() {
        let now = Utc::now();
        for (header, want) in [
            ("60", 60),
            ("3600", 3600),
            ("7200", 3600),
            ("1000000000", 3600),
            ("999999999999999999", 3600),
            ("999999999999999999999999999999", 3600),
        ] {
            assert_eq!(
                parse_retry_after(header, now),
                Some(Duration::from_secs(want)),
                "{header}"
            );
        }
        assert_eq!(parse_retry_after("", now), None);
        assert_eq!(parse_retry_after("-5", now), None);
        assert_eq!(parse_retry_after("soon", now), None);
    }

    #[test]
    fn retry_after_http_date_is_relative_to_now() {
        let now = Utc.with_ymd_and_hms(2026, 11, 3, 10, 0, 0).unwrap();
        let later = now + chrono::Duration::minutes(15);
        let header = later.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        assert_eq!(
            parse_retry_after(&header, now),
            Some(Duration::from_secs(15 * 60))
        );
        // A date in the past is no wait at all.
        let past = (now - chrono::Duration::minutes(5))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        assert_eq!(parse_retry_after(&past, now), Some(Duration::ZERO));
    }

    #[test]
    fn backoff_round_trip_and_messages() {
        reset_backoff();
        let now = Utc.with_ymd_and_hms(2026, 11, 3, 10, 0, 0).unwrap();
        let first = record_backoff("https://api.anthropic.com/x", "Anthropic", "", now);
        assert_eq!(
            first.detail,
            "Anthropic is limiting usage checks; trying again in five minutes."
        );
        let inside =
            check_backoff("api.anthropic.com", now + chrono::Duration::minutes(1)).unwrap();
        assert_eq!(
            inside.detail,
            "Anthropic is limiting usage checks; trying again in 4 minutes."
        );
        assert!(check_backoff("api.anthropic.com", now + chrono::Duration::minutes(4)).is_some());
        assert!(check_backoff("api.anthropic.com", now + chrono::Duration::minutes(6)).is_none());
        clear_backoff("api.anthropic.com");
        assert!(check_backoff("api.anthropic.com", now).is_none());
    }

    #[test]
    fn retry_minutes_wording() {
        assert_eq!(retry_minutes(Duration::from_secs(30)), "a minute");
        assert_eq!(retry_minutes(Duration::from_secs(60)), "a minute");
        assert_eq!(retry_minutes(Duration::from_secs(300)), "five minutes");
        assert_eq!(retry_minutes(Duration::from_secs(600)), "10 minutes");
        assert_eq!(retry_minutes(Duration::from_secs(3600)), "60 minutes");
    }
}
