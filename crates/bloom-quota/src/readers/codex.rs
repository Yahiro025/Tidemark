//! Codex reader (`quota/read.go`'s Codex half, `quota/quota.go`'s Codex
//! parsers).
//!
//! Codex prefers the live account usage its CLI renders, read from `auth.json`
//! (read-only, never refreshed or logged) and `wham/usage`. The rollout
//! snapshot is the fallback for signed-out or offline machines, because Codex
//! 0.169 writes `rate_limits` only after a turn, so a fresh session can be a day
//! stale. The tail scan itself lives in [`super::codex_tail`].

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::blocking::Client;

use crate::core_io::{self, JsonValue};
use crate::model::{QuotaReader, Reading, ResetCreditGrant, ResetCreditKind, ResetCredits};
use crate::num;
use crate::time_parse::{format_local, parse_time};

use super::codex_tail::{rollout_limits, ReaderAt};
use super::commandcode::valid_credit_amount;

/// `quota.CodexUsageURL`.
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

/// The Go reader's HTTP deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// `quota.CodexHome`: `CODEX_HOME`, else `~/.codex`.
pub fn codex_home() -> PathBuf {
    match std::env::var("CODEX_HOME") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(crate::proc_win::home_dir()).join(".codex"),
    }
}

pub struct CodexReader;

impl QuotaReader for CodexReader {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn present(&self) -> bool {
        codex_home().join("sessions").is_dir()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        codex(now)
    }
}

/// `quota.Codex`.
pub fn codex(now: DateTime<Utc>) -> Reading {
    codex_at(&codex_home(), CODEX_USAGE_URL, now)
}

/// `quota.CodexAt`: live usage when it answers, the rollout snapshot otherwise.
pub fn codex_at(home: &Path, url: &str, now: DateTime<Utc>) -> Reading {
    codex_at_with_timeout(home, url, now, HTTP_TIMEOUT)
}

/// [`codex_at`] with the deadline injectable, so the wiremock suite can prove
/// the timeout path without waiting the production 15 s.
pub fn codex_at_with_timeout(
    home: &Path,
    url: &str,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Reading {
    match codex_live_with_timeout(home, url, now, timeout) {
        Some(reading) => reading,
        None => codex_in(home, now),
    }
}

/// `quota.codexLive`: the live reading, or `None` when any step fails so the
/// caller falls back to the rollout snapshot.
pub fn codex_live(home: &Path, url: &str, now: DateTime<Utc>) -> Option<Reading> {
    codex_live_with_timeout(home, url, now, HTTP_TIMEOUT)
}

pub fn codex_live_with_timeout(
    home: &Path,
    url: &str,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Option<Reading> {
    let bytes = core_io::share_read_file(&home.join("auth.json")).ok()?;
    let root = core_io::parse_json(&core_io::text_of(&bytes)).ok()?;
    let tokens = obj_of(&root, "tokens")?;
    let token = str_of(tokens, "access_token").filter(|token| !token.is_empty())?;
    let account = str_of(tokens, "account_id").unwrap_or("");
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("chatgpt-account-id", account.to_string()),
        ("Accept", "application/json".to_string()),
        ("User-Agent", "agent-quota".to_string()),
    ];
    let (status, _, body) = http_get(url, &headers, timeout)?;
    if status != 200 {
        return None;
    }
    let mut reading = parse_codex_usage(&body, now)?;
    reading.reset_credits = Some(ResetCredits::unavailable());
    let reset_url = format!(
        "{}/rate-limit-reset-credits",
        url.strip_suffix("/usage").unwrap_or(url)
    );
    if let Some((status, _, body)) = http_get(&reset_url, &headers, timeout) {
        if status == 200 {
            if let Some(count) = parse_codex_reset_credits(&body) {
                let mut credits = ResetCredits::available();
                if count > 0 {
                    credits.grants.push(ResetCreditGrant {
                        kind: ResetCreditKind::Unknown,
                        count,
                        expires_at: None,
                    });
                }
                reading.reset_credits = Some(credits);
                reading.details.push(crate::model::Detail {
                    label: "Banked resets".to_string(),
                    value: format!("{count} available"),
                    reset_at: None,
                    reset_text: String::new(),
                });
            }
        }
    }
    Some(reading)
}

/// `quota.ParseCodexUsage`: `/backend-api/wham/usage` carries the same primary
/// (5h) and secondary (week) windows the CLI renders, plus credits.
pub fn parse_codex_usage(text: &str, now: DateTime<Utc>) -> Option<Reading> {
    let root = core_io::parse_json(text).ok()?;
    let limits = obj_of(&root, "rate_limit")?;

    struct Window {
        used: f64,
        label: String,
        reset: Option<DateTime<Utc>>,
    }

    let read = |name: &str, fallback: &str| -> Result<Option<Window>, ()> {
        let Some(o) = obj_of(limits, name) else {
            return Ok(None);
        };
        let Some(used) = num_of(o, "used_percent") else {
            return Ok(None);
        };
        let mut reset = None;
        if let Some(epoch) = num_of(o, "reset_at") {
            let Some(t) = from_unix_secs(epoch) else {
                return Err(());
            };
            reset = Some(t);
        }
        let mins = num_of(o, "limit_window_seconds").map_or(0.0, |secs| secs / 60.0);
        Ok(Some(Window {
            used: clamp(used),
            label: codex_window_label(mins, fallback),
            reset,
        }))
    };

    let mut windows = Vec::new();
    let mut reset5h = None;
    for (name, fallback) in [("primary_window", "5h"), ("secondary_window", "week")] {
        let got = read(name, fallback).ok()?;
        if let Some(window) = got {
            if name == "primary_window"
                && window.label == "5h"
                && window.reset.is_some_and(|reset| reset > now)
            {
                reset5h = window.reset;
            }
            windows.push(window);
        }
    }
    if windows.is_empty() {
        return None;
    }
    let parts: Vec<String> = windows
        .iter()
        .map(|w| format!("{} {}%", w.label, num::custom(w.used, 0)))
        .collect();
    let top = windows
        .iter()
        .map(|w| w.used)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut detail = format!(
        "{} · as of {}",
        parts.join(" · "),
        format_local(now, "d MMM HH:mm")
    );
    if let Some(reset) = reset5h {
        detail.push_str(" · resets ");
        detail.push_str(&format_local(reset, "HH:mm"));
    }
    let mut reading = Reading::new(top, detail);
    reading.reset5h = reset5h;
    reading.observed_at = Some(now);
    for window in &windows {
        reading.windows.push(crate::model::Window {
            label: window.label.clone(),
            used: window.used,
        });
        reading.details.push(Reading::percent_detail(
            &window.label,
            window.used,
            window.reset,
        ));
    }
    if let Some(credits) = obj_of(&root, "credits") {
        if credits.get("has_credits").and_then(JsonValue::as_bool) == Some(true) {
            if let Some(balance) = str_of(credits, "balance") {
                if let Ok(value) = balance.parse::<f64>() {
                    if valid_credit_amount(value) {
                        let shown = if value == 0.0 { "0" } else { balance };
                        reading.details.push(crate::model::Detail {
                            label: "Credits".to_string(),
                            value: shown.to_string(),
                            reset_at: None,
                            reset_text: String::new(),
                        });
                    }
                }
            }
        }
    }
    Some(reading)
}

/// `quota.ParseCodexResetCredits`: the available banked-reset count. Anything
/// missing, negative, fractional, or unreadable is absent, never fabricated.
pub fn parse_codex_reset_credits(text: &str) -> Option<i64> {
    let root = core_io::parse_json(text).ok()?;
    let count = num_of(&root, "available_count")?;
    if count < 0.0 || count.trunc() != count || !count.is_finite() {
        return None;
    }
    Some(count as i64)
}

/// `quota.ParseCodexLine`: one `token_count` event from a rollout. The newest
/// accepted line wins; a window whose reset has passed counts as empty again.
pub fn parse_codex_line(line: &str, now: DateTime<Utc>) -> Option<Reading> {
    let root = core_io::parse_json(line).ok()?;
    let payload = obj_of(&root, "payload")?;
    let limits = obj_of(payload, "rate_limits")?;
    let mut at = now;
    if let Some(stamp) = str_of(&root, "timestamp") {
        if let Some(t) = parse_time(stamp) {
            at = t;
        }
    }

    struct Window {
        used: f64,
        label: String,
        reset: Option<DateTime<Utc>>,
    }

    let read = |name: &str, fallback: &str| -> Result<Option<Window>, ()> {
        let Some(o) = obj_of(limits, name) else {
            return Ok(None);
        };
        let Some(used_value) = num_of(o, "used_percent") else {
            return Ok(None);
        };
        let mut used = used_value;
        let mut reset = None;
        if let Some(epoch) = num_of(o, "resets_at") {
            let Some(t) = from_unix_secs(epoch) else {
                return Err(());
            };
            reset = Some(t);
        } else if let Some(secs) = num_of(o, "resets_in_seconds") {
            let ms = (secs * 1000.0).round();
            if !ms.is_finite() || ms.abs() > 3.2e14 {
                return Err(());
            }
            reset = Some(at + chrono::Duration::milliseconds(ms as i64));
        }
        if reset.is_some_and(|reset| reset <= now) {
            used = 0.0;
        }
        let mins = num_of(o, "window_minutes").unwrap_or(0.0);
        Ok(Some(Window {
            used: clamp(used),
            label: codex_window_label(mins, fallback),
            reset,
        }))
    };

    let mut windows = Vec::new();
    let mut reset5h = None;
    for (name, fallback) in [("primary", "5h"), ("secondary", "week")] {
        let got = read(name, fallback).ok()?;
        if let Some(window) = got {
            // Only a primary window labelled "5h" marks the five-hour rolling
            // reset; any other label is a different window.
            if name == "primary"
                && window.label == "5h"
                && window.reset.is_some_and(|reset| reset > now)
            {
                reset5h = window.reset;
            }
            windows.push(window);
        }
    }
    if windows.is_empty() {
        return None;
    }
    let parts: Vec<String> = windows
        .iter()
        .map(|w| format!("{} {}%", w.label, num::custom(w.used, 0)))
        .collect();
    let top = windows
        .iter()
        .map(|w| w.used)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut detail = format!(
        "{} · as of {}",
        parts.join(" · "),
        format_local(at, "d MMM HH:mm")
    );
    if let Some(unix) = codex_primary_reset(line, now) {
        detail.push_str(" · resets ");
        detail.push_str(&format_local(
            DateTime::from_timestamp(unix, 0).unwrap_or(now),
            "HH:mm",
        ));
    }
    let mut reading = Reading::new(top, detail);
    reading.reset5h = reset5h;
    if let Some(stamp) = str_of(&root, "timestamp") {
        if let Some(observed) = parse_time(stamp) {
            reading.observed_at = Some(observed);
        }
    }
    for window in &windows {
        reading.windows.push(crate::model::Window {
            label: window.label.clone(),
            used: window.used,
        });
        reading.details.push(Reading::percent_detail(
            &window.label,
            window.used,
            window.reset,
        ));
    }
    Some(reading)
}

/// `quota.CodexPrimaryReset`: the primary window's reset as unix seconds,
/// sharing the line parser's expiry rule so the detail tail never disagrees.
pub fn codex_primary_reset(line: &str, now: DateTime<Utc>) -> Option<i64> {
    let root = core_io::parse_json(line).ok()?;
    let payload = obj_of(&root, "payload")?;
    let limits = obj_of(payload, "rate_limits")?;
    let primary = obj_of(limits, "primary")?;
    let mut at = now;
    if let Some(stamp) = str_of(&root, "timestamp") {
        if let Some(t) = parse_time(stamp) {
            at = t;
        }
    }
    let reset = if let Some(epoch) = num_of(primary, "resets_at") {
        from_unix_secs(epoch)?
    } else {
        let secs = num_of(primary, "resets_in_seconds")?;
        let ms = (secs * 1000.0).round();
        if !ms.is_finite() || ms.abs() > 3.2e14 {
            return None;
        }
        at + chrono::Duration::milliseconds(ms as i64)
    };
    if reset <= now {
        return None;
    }
    Some(reset.timestamp())
}

/// `quota.CodexIn`: the newest accepted `rate_limits` snapshot among the eight
/// most recently active rollouts.
pub fn codex_in(home: &Path, now: DateTime<Utc>) -> Reading {
    let sessions = home.join("sessions");
    if !sessions.is_dir() {
        return Reading::fail("No Codex sessions on this PC yet.");
    }
    let mut files = Vec::new();
    if let Err(e) = collect_rollouts(&sessions, &mut files) {
        return Reading::fail(format!("Couldn’t read Codex’s logs: {e}"));
    }
    // Ranked by the time of each file's last event, not its modified time:
    // Codex keeps a session's file open, and Windows leaves the modified time
    // near when it was made, so a long session's new limits would be skipped.
    for file in &mut files {
        if let Some(t) = last_event(&file.path) {
            file.at = t;
        }
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.at));
    for file in files.iter().take(8) {
        match rollout_limits(&file.path, now) {
            Ok(Some(reading)) => return reading,
            Ok(None) => {}
            Err(e) => return Reading::fail(format!("Couldn’t read Codex’s logs: {e}")),
        }
    }
    Reading::fail("Codex hasn’t recorded any limits yet — use it once.")
}

/// `quota.codexWindowLabel`: minutes to a label, with .NET's round-to-even for
/// the hour form.
pub fn codex_window_label(mins: f64, fallback: &str) -> String {
    if mins >= 10_000.0 {
        "week".to_string()
    } else if mins >= 60.0 {
        format!("{}h", num::dotnet_double(num::round_to_even(mins / 60.0)))
    } else if mins > 0.0 {
        format!("{}m", num::dotnet_double(mins))
    } else {
        fallback.to_string()
    }
}

struct Rollout {
    at: DateTime<Utc>,
    path: PathBuf,
}

fn collect_rollouts(dir: &Path, out: &mut Vec<Rollout>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    // `os.ReadDir` sorts by name; ties in the time sort then keep that order.
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_rollouts(&path, out)?;
        } else {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                let modified = entry.metadata()?.modified()?;
                out.push(Rollout {
                    at: DateTime::<Utc>::from(modified),
                    path,
                });
            }
        }
    }
    Ok(())
}

/// `quota.lastEvent`: the `timestamp` that starts the last line, from the
/// file's last 8 KiB.
fn last_event(path: &Path) -> Option<DateTime<Utc>> {
    let file = core_io::share_open(path).ok()?;
    let size = file.metadata().ok()?.len() as i64;
    let n = size.min(8192);
    let mut buf = vec![0u8; n as usize];
    file.read_at(&mut buf, (size - n) as u64).ok()?;
    let tail = core_io::text_of(&buf);
    const KEY: &str = "{\"timestamp\":\"";
    let at = tail.rfind(KEY)?;
    let rest = &tail[at + KEY.len()..];
    let end = rest.find('"')?;
    DateTime::parse_from_rfc3339(&rest[..end])
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn http_get(
    url: &str,
    headers: &[(&str, String)],
    timeout: Duration,
) -> Option<(u16, String, String)> {
    let client = Client::builder().timeout(timeout).build().ok()?;
    let mut request = client.get(url);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().ok()?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    response.take(16 << 20).read_to_end(&mut body).ok()?;
    Some((status, String::new(), core_io::text_of(&body)))
}

fn clamp(value: f64) -> f64 {
    value.clamp(0.0, 100.0)
}

/// `quota.satInt64`: Rust's `as i64` on a float truncates, saturates, and takes
/// NaN to 0.
pub(crate) fn sat_i64(value: f64) -> i64 {
    if value.is_nan() {
        0
    } else if value >= i64::MAX as f64 {
        i64::MAX
    } else if value <= i64::MIN as f64 {
        i64::MIN
    } else {
        value as i64
    }
}

const MIN_UNIX: i64 = -62_135_596_800;
const MAX_UNIX: i64 = 253_402_300_799;

/// `quota.fromUnixSecs`: the cast truncates, and a value outside the range is
/// refused.
pub(crate) fn from_unix_secs(value: f64) -> Option<DateTime<Utc>> {
    let secs = sat_i64(value);
    if !(MIN_UNIX..=MAX_UNIX).contains(&secs) {
        return None;
    }
    DateTime::from_timestamp(secs, 0)
}

/// `quota.fromUnixMs`.
pub(crate) fn from_unix_ms(value: f64) -> Option<DateTime<Utc>> {
    let ms = sat_i64(value);
    if !(MIN_UNIX * 1000..=MAX_UNIX * 1000 + 999).contains(&ms) {
        return None;
    }
    DateTime::from_timestamp_millis(ms)
}

// The JSON accessors below are the Go `numOf`, `strOf` and `objOf` helpers.
// They live here because P11 may only edit reader files; sibling readers in
// this wave reuse them.
pub(crate) fn num_of(o: &JsonValue, name: &str) -> Option<f64> {
    o.get(name)?.as_f64()
}

pub(crate) fn str_of<'a>(o: &'a JsonValue, name: &str) -> Option<&'a str> {
    o.get(name)?.as_str()
}

pub(crate) fn obj_of<'a>(o: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    let value = o.get(name)?;
    value.props().map(|_| value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 15, 1, 30, 0).unwrap()
    }

    const LIVE: &str = r#"{
      "plan_type": "plus",
      "rate_limit": {
        "allowed": false,
        "limit_reached": true,
        "primary_window": {"used_percent": 32, "limit_window_seconds": 18000, "reset_after_seconds": 7455, "reset_at": 1794713208},
        "secondary_window": {"used_percent": 100, "limit_window_seconds": 604800, "reset_after_seconds": 314873, "reset_at": 1795020626}
      },
      "credits": {"has_credits": true, "balance": "4535.5279392500"}
    }"#;

    #[test]
    fn live_usage_uses_the_live_windows_and_credits() {
        let got = parse_codex_usage(LIVE, now()).expect("live usage");
        assert_eq!(got.used, Some(100.0));
        assert_eq!(got.reset5h, from_unix_secs(1794713208.0));
        assert_eq!(got.observed_at, Some(now()));
        assert_eq!(
            got.windows,
            vec![
                crate::model::Window {
                    label: "5h".into(),
                    used: 32.0
                },
                crate::model::Window {
                    label: "week".into(),
                    used: 100.0
                },
            ]
        );
        assert_eq!(got.details.len(), 3);
        assert_eq!(got.details[2].label, "Credits");
        assert_eq!(got.details[2].value, "4535.5279392500");
        assert!(parse_codex_usage(r#"{"plan_type":"plus"}"#, now()).is_none());
    }

    #[test]
    fn credits_are_omitted_or_validated() {
        let got = parse_codex_usage(
            r#"{"rate_limit":{"primary_window":{"used_percent":1}},"credits":{"has_credits":false,"balance":"100"}}"#,
            now(),
        )
        .expect("usage");
        assert_eq!(got.details.len(), 1);
        for (balance, want) in [
            (r#""0""#, Some("0")),
            (r#""-0""#, Some("0")),
            (r#""-1""#, None),
            (r#""NaN""#, None),
            (r#""Inf""#, None),
        ] {
            let raw = format!(
                r#"{{"rate_limit":{{"primary_window":{{"used_percent":1}}}},"credits":{{"has_credits":true,"balance":{balance}}}}}"#
            );
            let got = parse_codex_usage(&raw, now()).expect("usage");
            match want {
                Some(want) => {
                    assert_eq!(got.details.len(), 2, "{balance}");
                    assert_eq!(got.details[1].value, want, "{balance}");
                }
                None => assert_eq!(got.details.len(), 1, "{balance}"),
            }
        }
    }

    #[test]
    fn reset_credits_need_an_available_count() {
        assert_eq!(
            parse_codex_reset_credits(r#"{"credits":[],"available_count":3}"#),
            Some(3)
        );
        assert_eq!(parse_codex_reset_credits(r#"{"credits":[]}"#), None);
        assert_eq!(parse_codex_reset_credits(r#"{"available_count":-1}"#), None);
        assert_eq!(
            parse_codex_reset_credits(r#"{"available_count":1.5}"#),
            None
        );
    }

    #[test]
    fn rollout_line_parses_the_primary_and_weekly_windows() {
        let now = Utc.with_ymd_and_hms(2026, 10, 29, 12, 0, 0).unwrap();
        let reset = now + chrono::Duration::hours(2);
        let line = format!(
            r#"{{"timestamp":"2026-10-29T11:00:00Z","payload":{{"rate_limits":{{"primary":{{"used_percent":37.5,"window_minutes":300,"resets_at":{}}}}}}}}}"#,
            reset.timestamp()
        );
        let got = parse_codex_line(&line, now).expect("line");
        assert_eq!(got.used, Some(37.5));
        assert_eq!(got.reset5h, Some(reset));
        assert_eq!(got.details[0].label, "5h");
        assert_eq!(
            got.observed_at,
            Some(Utc.with_ymd_and_hms(2026, 10, 29, 11, 0, 0).unwrap())
        );
        assert!(parse_codex_line(r#"{"payload":{"rate_limits":null}}"#, now).is_none());
        assert!(parse_codex_line(r#""rate_limits""#, now).is_none());
    }

    #[test]
    fn window_labels_match_go_rounding() {
        assert_eq!(codex_window_label(300.0, "5h"), "5h");
        assert_eq!(codex_window_label(90.0, "x"), "2h");
        assert_eq!(codex_window_label(150.0, "x"), "2h");
        assert_eq!(codex_window_label(45.5, "x"), "45.5m");
        assert_eq!(codex_window_label(10080.0, "x"), "week");
        assert_eq!(codex_window_label(0.0, "week"), "week");
    }

    #[test]
    fn unix_helpers_refuse_out_of_range_values() {
        assert!(from_unix_secs(-62_135_596_801.0).is_none());
        assert!(from_unix_secs(253_402_300_800.0).is_none());
        assert!(from_unix_ms(253_402_300_799_999.0).is_some());
        assert!(from_unix_ms(253_402_300_800_000.0).is_none());
        assert_eq!(sat_i64(f64::NAN), 0);
    }
}
