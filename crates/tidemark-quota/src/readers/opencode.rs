//! OpenCode reader (`quota/opencode.go`).
//!
//! `opencode api GET /api/experimental/usage/limits` answers with the workspace
//! and the Go plan's rolling, weekly and monthly windows. Each window's percent
//! is already the share used; its `resetsAt` is epoch milliseconds. A window
//! whose reset has passed counts as empty again, because the server still
//! reports the old window until its next answer.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::core_io::{parse_json, JsonValue};
use crate::model::{QuotaReader, Reading, Window};
use crate::num::custom;
use crate::proc_win::{self, ProcRunner};
use crate::time_parse::{format_local, same_local_day};

const OPENCODE_TIMEOUT: Duration = Duration::from_secs(20);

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

/// `DateTimeOffset.FromUnixTimeMilliseconds((long)v)`, false outside its range.
fn from_unix_ms(value: f64) -> Option<DateTime<Utc>> {
    const MIN: i64 = -62_135_596_800_000;
    const MAX: i64 = 253_402_300_799_999;
    let millis = value as i64;
    if !(MIN..=MAX).contains(&millis) {
        return None;
    }
    DateTime::from_timestamp_millis(millis)
}

/// Trim a warning the CLI printed around the answer, so a diagnostic never
/// turns a readable usage report into "couldn’t be read".
fn opencode_json(text: &str) -> &str {
    match (text.find('{'), text.rfind('}')) {
        (Some(start), Some(end)) if end > start => &text[start..=end],
        _ => text,
    }
}

struct OpencodeWindow {
    used: f64,
    label: &'static str,
    reset: Option<DateTime<Utc>>,
    limited: bool,
}

/// `quota.ParseOpenCodeUsage`: the answer's `data` holds the workspace and the
/// Go plan's three windows.
pub fn parse_usage(text: &str, now: DateTime<Utc>) -> Reading {
    let Ok(root) = parse_json(text) else {
        return Reading::fail("OpenCode’s answer couldn’t be read.");
    };
    let Some(data) = obj_of(&root, "data") else {
        return Reading::fail("This OpenCode workspace has no Go plan.");
    };
    let Some(go_plan) = obj_of(data, "go") else {
        return Reading::fail("This OpenCode workspace has no Go plan.");
    };
    let plan = obj_of(data, "workspace")
        .and_then(|workspace| str_of(workspace, "name"))
        .map(str::trim)
        .unwrap_or_default()
        .to_string();

    let mut windows: Vec<OpencodeWindow> = Vec::new();
    let mut reset5h: Option<DateTime<Utc>> = None;
    for (key, label) in [("rolling", "5h"), ("weekly", "week"), ("monthly", "month")] {
        let Some(window) = obj_of(go_plan, key) else {
            continue;
        };
        let Some(percent) = num_of(window, "percent") else {
            continue;
        };
        let mut used = percent.clamp(0.0, 100.0);
        let mut reset = num_of(window, "resetsAt").and_then(from_unix_ms);
        if reset.is_some_and(|at| at <= now) {
            used = 0.0;
            reset = None;
        }
        if key == "rolling" {
            reset5h = reset;
        }
        let limited = window
            .get("limited")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        windows.push(OpencodeWindow {
            used,
            label,
            reset,
            limited,
        });
    }
    if windows.is_empty() {
        return Reading::fail("This OpenCode workspace has no Go plan.");
    }

    // MaxBy: the first of equals, preferring an active reset when both are equal.
    let mut top = &windows[0];
    let mut limit_reached = false;
    for window in &windows {
        if window.used > top.used
            || (window.used == top.used && top.reset.is_none() && window.reset.is_some())
        {
            top = window;
        }
        limit_reached |= window.limited;
    }
    let parts: Vec<String> = windows
        .iter()
        .map(|window| format!("{} {}%", window.label, custom(window.used, 0)))
        .collect();
    let mut detail = String::new();
    if !plan.is_empty() {
        detail.push_str(&plan);
        detail.push_str(" · ");
    }
    detail.push_str(&parts.join(" · "));
    if let Some(reset) = top.reset {
        let shown = if same_local_day(reset, now) {
            format_local(reset, "HH:mm")
        } else {
            format_local(reset, "d MMM HH:mm")
        };
        detail.push_str(&format!(" · resets {shown}"));
    }
    if limit_reached {
        detail.push_str(" · limit reached");
    }
    let mut reading = Reading::new(top.used, detail);
    reading.reset5h = reset5h;
    reading.plan = plan;
    reading.observed_at = Some(now);
    for window in &windows {
        reading.windows.push(Window {
            label: window.label.to_string(),
            used: window.used,
        });
        reading.details.push(Reading::percent_detail(
            window.label,
            window.used,
            window.reset,
        ));
    }
    reading
}

fn joined_output(out: &proc_win::ProcOutput) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The reader against a given `opencode` binary, for tests and the live path.
pub fn read_with(exe: &Path, now: DateTime<Utc>) -> Reading {
    let out = match ProcRunner::new(exe, &["api", "GET", "/api/experimental/usage/limits"])
        .timeout(OPENCODE_TIMEOUT)
        .run()
    {
        Ok(out) => out,
        Err(e) => return Reading::fail(format!("opencode failed: {e}")),
    };
    if out.timed_out {
        return Reading::fail("opencode api didn’t answer in time.");
    }
    let text = joined_output(&out);
    // Parse first: a readable answer wins even when a window value happens to
    // contain the digits of an auth error, so only a failed parse consults the
    // CLI's own sign-in wording.
    let answer = parse_usage(opencode_json(&text), now);
    if answer.ok() {
        return answer;
    }
    let lower = text.to_lowercase();
    if ["sign in", "not authenticated", "unauthorized", "401"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return Reading::fail("Sign in to OpenCode first.");
    }
    answer
}

pub struct OpenCodeReader;

impl QuotaReader for OpenCodeReader {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn present(&self) -> bool {
        proc_win::find_exe("opencode").is_some()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        let Some(exe) = proc_win::find_exe("opencode") else {
            return Reading::fail("OpenCode isn’t installed or isn’t on PATH.");
        };
        read_with(&exe, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn payload(rolling: f64, weekly: f64, monthly: f64, now: DateTime<Utc>) -> String {
        format!(
            r#"{{"data":{{"workspace":{{"name":"Example Workspace"}},"go":{{"rolling":{{"percent":{rolling},"limited":false,"resetsAt":{}}},"weekly":{{"percent":{weekly},"limited":false,"resetsAt":{}}},"monthly":{{"percent":{monthly},"limited":false,"resetsAt":{}}}}}}}}}"#,
            (now + chrono::Duration::hours(2)).timestamp_millis(),
            (now + chrono::Duration::days(3)).timestamp_millis(),
            (now + chrono::Duration::days(20)).timestamp_millis(),
        )
    }

    #[test]
    fn usage_reports_every_window_and_the_busiest_ring() {
        let now = Utc.with_ymd_and_hms(2026, 11, 19, 12, 0, 0).unwrap();
        let reading = parse_usage(&payload(42.5, 61.0, 30.0, now), now);
        assert_eq!(reading.used, Some(61.0));
        assert_eq!(reading.plan, "Example Workspace");
        assert!(reading
            .detail
            .starts_with("Example Workspace · 5h 43% · week 61% · month 30%"));
        assert_eq!(reading.windows.len(), 3);
        assert_eq!(reading.details[1].label, "Week");
        assert_eq!(reading.details[1].value, "61% used");
    }

    #[test]
    fn usage_fails_without_a_go_plan_and_slices_noise() {
        let now = Utc::now();
        for text in [
            r#"{"data": {"workspace": {"name": "No Plan"}}}"#,
            r#"{"data": {"workspace": {"name": "No Plan"}, "go": {}}}"#,
        ] {
            let reading = parse_usage(text, now);
            assert!(!reading.ok());
            assert_eq!(reading.detail, "This OpenCode workspace has no Go plan.");
        }
        let noisy = format!(
            "warning: new version\n{}\ndone",
            payload(10.0, 5.0, 1.0, now)
        );
        assert!(parse_usage(opencode_json(&noisy), now).ok());
    }
}
