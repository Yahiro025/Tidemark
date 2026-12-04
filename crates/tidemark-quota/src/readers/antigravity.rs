//! Antigravity reader (`quota/antigravity.go`).
//!
//! Quota is read only through `agy`'s own slash command, which owns its keyring
//! credentials and token refresh. A version gate refuses releases older than
//! 1.1.11 before print mode, an output cap stops an oversized answer, and a
//! model turn latches the reader off for the rest of the run so a prompt
//! fallback never spends another turn on every poll.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};

use crate::core_io::{parse_json, JsonValue};
use crate::model::{Group, QuotaReader, Reading, Window};
use crate::num::{capital, custom};
use crate::proc_win::{self, ProcOutput, ProcRunner};
use crate::time_parse::{format_local, parse_time, same_local_day};

const MIN_VERSION: &str = "1.1.11";
const OUTPUT_MAX: usize = 512 << 10;
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
const USAGE_TIMEOUT: Duration = Duration::from_secs(25);
const PRINT_TIMEOUT: Duration = Duration::from_secs(20);

const MODEL_TURN_REASON: &str = "Antigravity usage isn't available. `agy /usage` started a model turn, so quota checks stopped for this run. Update agy and restart tidemark-quota.";
const UNAVAILABLE_REASON: &str =
    "Antigravity's quota service is temporarily unavailable. Try Refresh shortly.";

static UNSUPPORTED: AtomicBool = AtomicBool::new(false);

/// Clear the model-turn latch; tests call this between cases.
pub fn reset_unsupported_latch() {
    UNSUPPORTED.store(false, Ordering::SeqCst);
}

fn num_of(value: &JsonValue, name: &str) -> Option<f64> {
    value.get(name)?.as_f64()
}

fn str_of<'a>(value: &'a JsonValue, name: &str) -> Option<&'a str> {
    value.get(name)?.as_str()
}

fn obj_of<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    value
        .get(name)
        .filter(|v| matches!(v, JsonValue::Object(_)))
}

/// The normal command path, then the known Windows and home installs.
pub fn agy_path() -> Option<PathBuf> {
    if let Some(found) = proc_win::find_exe("agy") {
        return Some(found);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("agy").join("bin").join("agy.exe"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(home)
                .join(".local")
                .join("bin")
                .join("agy.exe"),
        );
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn version_parts(version: &str) -> Option<[i64; 3]> {
    if version.contains(['-', '+']) {
        return None;
    }
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0_i64; 3];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        let value = part.parse::<i64>().ok()?;
        if value < 0 {
            return None;
        }
        out[i] = value;
    }
    Some(out)
}

fn version_at_least(got: &str, min: &str) -> bool {
    match (version_parts(got), version_parts(min)) {
        (Some(got), Some(min)) => {
            for i in 0..3 {
                if got[i] != min[i] {
                    return got[i] > min[i];
                }
            }
            true
        }
        _ => false,
    }
}

fn version_text(stdout: &str, stderr: &str) -> String {
    let joined = format!("{} {}", stdout.trim(), stderr);
    for token in joined.split_whitespace() {
        let token = token.trim_matches(['v', 'V', ',', ';', '(', ')', '[', ']']);
        if version_parts(token).is_some() {
            return token.to_string();
        }
    }
    String::new()
}

fn run(exe: &Path, args: &[&str], limit: Duration) -> io::Result<ProcOutput> {
    ProcRunner::new(exe, args)
        .timeout(limit)
        .output_cap(OUTPUT_MAX)
        .run()
}

/// One `/usage` quota bucket. `antigravity_feed` rebuilds these from its own
/// snapshot so the push is shaped exactly like a `/usage` reading.
pub(crate) struct Bucket {
    pub(crate) group: String,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) window: String,
    pub(crate) used: f64,
    pub(crate) reset: Option<DateTime<Utc>>,
}

fn window_label(window: &str) -> &str {
    match window {
        "weekly" => "week",
        "" => "usage",
        other => other,
    }
}

fn parse_groups(groups: &[JsonValue]) -> Vec<Bucket> {
    let mut out: Vec<Bucket> = Vec::new();
    for raw_group in groups {
        let Some(name) = str_of(raw_group, "name")
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let Some(raw_buckets) = raw_group.get("buckets").and_then(JsonValue::items) else {
            continue;
        };
        for raw in raw_buckets {
            if raw.get("disabled").and_then(JsonValue::as_bool) == Some(true) {
                continue;
            }
            let Some(id) = str_of(raw, "id").filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            let Some(fraction) = num_of(raw, "remaining_fraction") else {
                continue;
            };
            if !(0.0..=1.0).contains(&fraction) {
                continue;
            }
            let window = str_of(raw, "window").unwrap_or_default();
            let reset = str_of(raw, "reset_time").and_then(parse_time);
            let bucket_name = str_of(raw, "name").unwrap_or_default();
            out.push(Bucket {
                group: name.to_string(),
                id: id.to_string(),
                name: bucket_name.to_string(),
                window: window.to_string(),
                used: (1.0 - fraction) * 100.0,
                reset,
            });
        }
    }
    out
}

/// The `/usage` shaping `antigravity_feed` reuses for its snapshot push.
pub(crate) fn antigravity_reading(buckets: &[Bucket], now: DateTime<Utc>) -> Reading {
    let mut max_used = 0.0_f64;
    let mut bottleneck: Option<usize> = None;
    let mut reset5h: Option<DateTime<Utc>> = None;
    let mut parts: Vec<String> = Vec::with_capacity(buckets.len());
    for (i, bucket) in buckets.iter().enumerate() {
        if bucket.used > max_used || bottleneck.is_none() {
            max_used = bucket.used;
            bottleneck = Some(i);
        }
        // The 5h instant is the earliest future reset among the "5h" buckets,
        // not the bottleneck's (which Detail shows and can be a weekly window).
        if bucket.window == "5h" {
            if let Some(reset) = bucket.reset.filter(|reset| *reset > now) {
                if reset5h.is_none_or(|current| reset < current) {
                    reset5h = Some(reset);
                }
            }
        }
        let window = if bucket.window.is_empty() {
            "usage"
        } else {
            bucket.window.as_str()
        };
        parts.push(format!(
            "{} {} {}%",
            bucket.group,
            window,
            custom(bucket.used, 0)
        ));
    }
    if let Some(index) = bottleneck {
        if let Some(reset) = buckets[index].reset {
            let shown = if same_local_day(reset, now) {
                format_local(reset, "HH:mm")
            } else {
                format_local(reset, "d MMM HH:mm")
            };
            parts.push(format!("resets {shown}"));
        }
    }
    let mut reading = Reading::new(max_used, parts.join(" · "));
    reading.reset5h = reset5h;
    for bucket in buckets {
        let duplicate = buckets.iter().any(|other| {
            other.id != bucket.id
                && other.group == bucket.group
                && window_label(&other.window) == window_label(&bucket.window)
        });
        let same_name = buckets.iter().any(|other| {
            other.id != bucket.id
                && other.group == bucket.group
                && window_label(&other.window) == window_label(&bucket.window)
                && other.name == bucket.name
        });
        let mut label = bucket.group.clone();
        if duplicate {
            let mut identity = bucket.id.clone();
            if !bucket.name.is_empty() {
                identity = bucket.name.clone();
                if same_name {
                    identity.push_str(&format!(" ({})", bucket.id));
                }
            }
            label.push_str(" / ");
            label.push_str(&identity);
        }
        label.push_str(" / ");
        label.push_str(&capital(window_label(&bucket.window)));
        reading
            .details
            .push(Reading::percent_detail(&label, bucket.used, bucket.reset));
        let index = match reading
            .groups
            .iter()
            .position(|group| group.name == bucket.group)
        {
            Some(index) => index,
            None => {
                reading.groups.push(Group {
                    name: bucket.group.clone(),
                    windows: Vec::new(),
                });
                reading.groups.len() - 1
            }
        };
        reading.groups[index].windows.push(Window {
            label: window_label(&bucket.window).to_string(),
            used: bucket.used,
        });
    }
    reading
}

/// `parseAntigravityOutput`: the last successful `usage` envelope wins, and any
/// line that reports a model turn rejects the whole answer.
pub fn parse_output(output: &str, now: DateTime<Utc>) -> (Reading, bool) {
    let mut found: Option<Reading> = None;
    let mut model_turn = false;
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(envelope) = parse_json(line) else {
            continue;
        };
        if num_of(&envelope, "num_turns").is_some_and(|turns| turns != 0.0) {
            model_turn = true;
        }
        if str_of(&envelope, "conversation_id").is_some_and(|id| !id.trim().is_empty()) {
            model_turn = true;
        }
        if str_of(&envelope, "status") != Some("SUCCESS") {
            continue;
        }
        let Some(command) = obj_of(&envelope, "command") else {
            continue;
        };
        if str_of(command, "name") != Some("usage") {
            continue;
        }
        let Some(data) = obj_of(command, "data") else {
            continue;
        };
        let Some(groups) = data.get("groups").and_then(JsonValue::items) else {
            continue;
        };
        let buckets = parse_groups(groups);
        if buckets.is_empty() {
            continue;
        }
        found = Some(antigravity_reading(&buckets, now));
    }
    if model_turn {
        return (
            Reading::fail(
                "Antigravity answered `/usage` as a model prompt; no quota was accepted.",
            ),
            true,
        );
    }
    if let Some(reading) = found {
        if reading.ok() {
            return (reading, false);
        }
    }
    (
        Reading::fail("Antigravity CLI didn't report a readable quota."),
        false,
    )
}

fn service_unavailable(output: &str) -> bool {
    for line in output.lines() {
        let line = match line.find("AGY_ERROR:") {
            Some(at) => &line[at + "AGY_ERROR:".len()..],
            None => line,
        };
        let Ok(value) = parse_json(line.trim()) else {
            continue;
        };
        if str_of(&value, "status") == Some("UNAVAILABLE")
            && num_of(&value, "error_code") == Some(503.0)
        {
            return true;
        }
        let message = str_of(&value, "error").unwrap_or_default().to_lowercase();
        if str_of(&value, "status") == Some("ERROR")
            && message.contains("unavailable")
            && (message.contains("code 503") || message.contains("http 503"))
        {
            return true;
        }
    }
    false
}

fn structured_auth(output: &str) -> bool {
    for line in output.lines() {
        let Some(at) = line.find("AGY_ERROR:") else {
            continue;
        };
        let Ok(value) = parse_json(line[at + "AGY_ERROR:".len()..].trim()) else {
            continue;
        };
        let status = str_of(&value, "status").unwrap_or_default().to_uppercase();
        let code = num_of(&value, "error_code");
        if status == "UNAUTHENTICATED" || status == "AUTHENTICATION_REQUIRED" || code == Some(401.0)
        {
            return true;
        }
    }
    false
}

fn signed_out(lower: &str) -> bool {
    [
        "not logged in",
        "not signed in",
        "not authenticated",
        "unauthenticated",
        "run agy login",
        "please sign in",
        "please log in",
        "no credentials",
        "authentication required",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// Go's `time.Duration.String()`, for `--print-timeout`.
fn go_duration_string(duration: Duration) -> String {
    let secs = duration.as_secs();
    let nanos = duration.subsec_nanos();
    if secs > 0 {
        if nanos == 0 {
            return format!("{secs}s");
        }
        let mut fraction = format!("{nanos:09}");
        while fraction.ends_with('0') {
            fraction.pop();
        }
        return format!("{secs}.{fraction}s");
    }
    let millis = duration.subsec_millis();
    if millis > 0 {
        let micros = (nanos % 1_000_000) / 1_000;
        if micros == 0 {
            return format!("{millis}ms");
        }
        let mut fraction = format!("{micros:03}");
        while fraction.ends_with('0') {
            fraction.pop();
        }
        return format!("{millis}.{fraction}ms");
    }
    let micros = nanos / 1_000;
    if micros > 0 {
        return format!("{micros}µs");
    }
    format!("{nanos}ns")
}

fn read_usage(exe: &Path, limit: Duration, now: DateTime<Utc>) -> Reading {
    let deadline = Instant::now() + limit;
    for attempt in 0..2 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || (attempt > 0 && remaining <= Duration::from_secs(1)) {
            return Reading::fail("Antigravity CLI didn't answer the usage check in time.");
        }
        let mut print_limit = PRINT_TIMEOUT;
        if attempt > 0 {
            // Reserve shutdown time inside the original watchdog, rather than
            // granting another full timeout to a transient backend retry.
            print_limit = print_limit.min(remaining.saturating_sub(Duration::from_secs(1)));
        }
        let print_timeout = go_duration_string(print_limit);
        let result = run(
            exe,
            &[
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--print-timeout",
                &print_timeout,
            ],
            remaining,
        );
        let Ok(result) = result else {
            return Reading::fail("Antigravity CLI couldn't be started.");
        };
        if result.timed_out {
            return Reading::fail("Antigravity CLI didn't answer the usage check in time.");
        }
        let too_large = result.overflow || result.stdout.len() + result.stderr.len() > OUTPUT_MAX;
        if too_large {
            return Reading::fail("Antigravity CLI returned too much output to read safely.");
        }
        let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
        let (mut reading, model_turn) = parse_output(&stdout, now);
        if model_turn {
            UNSUPPORTED.store(true, Ordering::SeqCst);
            return Reading::fail(MODEL_TURN_REASON);
        }
        if reading.ok() {
            // A live CLI answer carries no server timestamp, so the reading
            // keeps this read's clock for its age.
            reading.observed_at = Some(now);
            return reading;
        }
        let diagnostic = format!("{stdout}\n{stderr}");
        let lower = diagnostic.to_lowercase();
        if signed_out(&lower) || structured_auth(&diagnostic) {
            return Reading::fail(
                "Antigravity isn't signed in. Open agy to renew its sign-in, then refresh the quota.",
            );
        }
        if service_unavailable(&diagnostic) {
            // A read-only /usage can recover from a 503 without waiting for the
            // next five-minute poll. Never retry a model turn or sign-in.
            if attempt == 0
                && deadline.saturating_duration_since(Instant::now()) > Duration::from_secs(2)
            {
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            return Reading::fail(UNAVAILABLE_REASON);
        }
        if result.code != 0 {
            return Reading::fail(format!(
                "Antigravity usage check failed (exit {}).",
                result.code
            ));
        }
        return Reading::fail("Antigravity CLI didn't report a readable quota.");
    }
    Reading::fail(UNAVAILABLE_REASON)
}

/// `agy --version` per installed binary: keyed by path and binary mtime, so
/// one installed `agy` costs one version spawn no matter how often it polls.
/// Only successful reads are cached; a failed check retries on the next poll.
static VERSION_CACHE: LazyLock<Mutex<HashMap<(PathBuf, SystemTime), String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn version_cache_key(exe: &Path) -> Option<(PathBuf, SystemTime)> {
    // `metadata` stats by path; never a `DirEntry`, whose data is stale for
    // files other processes hold open.
    let modified = std::fs::metadata(exe)
        .and_then(|meta| meta.modified())
        .ok()?;
    Some((exe.to_path_buf(), modified))
}

fn store_version(exe: &Path, version: &str) {
    if let Some(key) = version_cache_key(exe) {
        VERSION_CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key, version.to_string());
    }
}

/// The reader against a given `agy` binary, for tests and the live path.
pub fn read_with(exe: &Path, now: DateTime<Utc>) -> Reading {
    if UNSUPPORTED.load(Ordering::SeqCst) {
        return Reading::fail(MODEL_TURN_REASON);
    }
    let cached = version_cache_key(exe).and_then(|key| {
        VERSION_CACHE
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&key)
            .cloned()
    });
    let got = match cached {
        Some(got) => got,
        None => {
            let version = match run(exe, &["--version"], VERSION_TIMEOUT) {
                Ok(output) => output,
                Err(_) => return Reading::fail("Antigravity CLI version couldn't be read."),
            };
            if version.timed_out {
                return Reading::fail("Antigravity CLI version check timed out.");
            }
            let too_large =
                version.overflow || version.stdout.len() + version.stderr.len() > OUTPUT_MAX;
            if too_large || version.code != 0 {
                return Reading::fail("Antigravity CLI version couldn't be read.");
            }
            let got = version_text(
                &String::from_utf8_lossy(&version.stdout),
                &String::from_utf8_lossy(&version.stderr),
            );
            if got.is_empty() {
                return Reading::fail("Antigravity CLI version couldn't be read.");
            }
            store_version(exe, &got);
            got
        }
    };
    if !version_at_least(&got, MIN_VERSION) {
        return Reading::fail(
            "Antigravity quota needs agy 1.1.11 or newer. Update agy to show usage safely.",
        );
    }
    read_usage(exe, USAGE_TIMEOUT, now)
}

pub struct AntigravityReader;

impl QuotaReader for AntigravityReader {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn present(&self) -> bool {
        agy_path().is_some()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        if UNSUPPORTED.load(Ordering::SeqCst) {
            return Reading::fail(MODEL_TURN_REASON);
        }
        let Some(exe) = agy_path() else {
            return Reading::fail("Antigravity CLI `agy` wasn't found.");
        };
        read_with(&exe, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parse_uses_enabled_buckets_and_keeps_groups() {
        let input = r#"{"status":"SUCCESS","response":"ignored display text","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.72,"reset_time":"2026-10-20T08:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.1,"disabled":true}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.2,"reset_time":"2026-10-19T08:00:00Z"}]}]}}}"#;
        let now = Utc.with_ymd_and_hms(2026, 10, 13, 0, 0, 0).unwrap();
        let reading = parse_output(input, now).0;
        assert_eq!(reading.used, Some(80.0));
        for want in [
            "Gemini Models",
            "Claude and GPT models",
            "80%",
            "28%",
            "resets",
        ] {
            assert!(reading.detail.contains(want), "{}", reading.detail);
        }
        assert!(!reading.detail.contains("5h"), "{}", reading.detail);
        assert_eq!(reading.groups.len(), 2);
        assert_eq!(reading.groups[0].windows[0].label, "week");
        assert_eq!(reading.groups[1].windows[0].used, 80.0);
    }

    #[test]
    fn parse_rejects_model_turns_and_non_usage_envelopes() {
        let turn = r#"{"status":"SUCCESS","num_turns":1,"conversation_id":"spent-a-turn","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.9}]}]}}}"#;
        assert!(parse_output(turn, Utc::now()).1);
        for input in [
            r#"{"status":"ERROR","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"x","remaining_fraction":0.4}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"quota","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"x","remaining_fraction":0.4}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#,
        ] {
            assert!(!parse_output(input, Utc::now()).0.ok(), "{input}");
        }
    }

    #[test]
    fn version_gate_compares_three_parts() {
        assert!(version_at_least("1.1.11", "1.1.11"));
        assert!(version_at_least("1.3.4", "1.1.11"));
        assert!(!version_at_least("1.1.10", "1.1.11"));
        assert!(!version_at_least("1.1", "1.1.11"));
        assert_eq!(version_text("agy 1.3.4\n", ""), "1.3.4");
    }
}
