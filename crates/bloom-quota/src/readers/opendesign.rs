//! Open Design reader (`quota/opendesign.go`).
//!
//! Open Design ships its own Vela CLI with the desktop app. `vela billing
//! preflight` reports the workspace's Coding Plan windows in credits; the reader
//! uses the same command and the app's signed-in profile, read-only. The CLI is
//! not on PATH, so the bundled executable and the workspace id from Open
//! Design's diagnostics are used.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use glob::glob;

use crate::core_io::{app_data, parse_json, share_read_file, text_of, JsonValue};
use crate::model::{Detail, QuotaReader, Reading};
use crate::num::{capital, custom, format_float_f};
use crate::proc_win::{self, ProcRunner};
use crate::time_parse::{format_local, parse_time};

const VELA_PATTERN: &str =
    "launcher/channels/*/namespaces/*/versions/*/payload/resources/open-design/bin/vela.exe";
const EVIDENCE_PATTERN: &str = "namespaces/*/data/diagnostics/environment-evidence.json";
const OPENDESIGN_TIMEOUT: Duration = Duration::from_secs(20);

fn open_design_base() -> Option<PathBuf> {
    let app_data = app_data();
    (!app_data.is_empty()).then(|| PathBuf::from(app_data).join("Open Design"))
}

fn glob_matches(pattern: &Path) -> Vec<PathBuf> {
    let Some(text) = pattern.to_str() else {
        return Vec::new();
    };
    glob(text)
        .map(|paths| paths.flatten().collect())
        .unwrap_or_default()
}

/// The newest `vela.exe` bundled with the installed Open Design app.
pub fn vela_path() -> Option<PathBuf> {
    let base = open_design_base()?;
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for path in glob_matches(&base.join(VELA_PATTERN)) {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if newest
            .as_ref()
            .is_none_or(|(newest_at, _)| modified > *newest_at)
        {
            newest = Some((modified, path));
        }
    }
    newest.map(|(_, path)| path)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// The workspace the app last reported to its diagnostics.
pub fn workspace_id() -> Option<String> {
    let base = open_design_base()?;
    let mut matches = glob_matches(&base.join(EVIDENCE_PATTERN));
    matches.sort_by(|a, b| match (modified(a), modified(b)) {
        (Some(left), Some(right)) => right.cmp(&left),
        _ => b.cmp(a),
    });
    for path in matches {
        let Ok(bytes) = share_read_file(&path) else {
            continue;
        };
        let Ok(root) = parse_json(&text_of(&bytes)) else {
            continue;
        };
        if let Some(id) = root
            .get("context")
            .and_then(|context| context.get("workspaceId"))
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            return Some(id.to_string());
        }
        if let Some(items) = root
            .get("directory")
            .and_then(|directory| directory.get("items"))
            .and_then(JsonValue::items)
        {
            for item in items {
                if let Some(id) = item
                    .get("workspaceId")
                    .and_then(JsonValue::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

fn num_text(value: Option<&JsonValue>) -> Option<f64> {
    value?.as_str()?.trim().parse::<f64>().ok()
}

fn valid_credit_amount(value: f64) -> bool {
    value >= 0.0 && value.is_finite()
}

/// `quota.codexWindowLabel`: minutes to a window name.
fn codex_window_label(minutes: f64, fallback: &str) -> String {
    if minutes >= 10000.0 {
        return "week".to_string();
    }
    if minutes >= 60.0 {
        return format!(
            "{}h",
            crate::num::dotnet_double((minutes / 60.0).round_ties_even())
        );
    }
    if minutes > 0.0 {
        return format!("{}m", crate::num::dotnet_double(minutes));
    }
    fallback.to_string()
}

fn credits_remaining_detail(label: &str, value: f64) -> Option<Detail> {
    if !valid_credit_amount(value) {
        return None;
    }
    Some(Detail {
        label: format!("{label} credits remaining"),
        value: format_float_f(if value == 0.0 { 0.0 } else { value }),
        reset_at: None,
        reset_text: String::new(),
    })
}

/// `quota.ParseOpenDesignBilling`: each window reports credits, so the
/// percentage is used/limit rather than a preset plan share.
pub fn parse_billing(text: &str, now: DateTime<Utc>) -> Option<Reading> {
    let root = parse_json(text).ok()?;
    let plan = root.get("codingPlan")?;
    if plan.get("eligible").and_then(JsonValue::as_bool) != Some(true) {
        return None;
    }
    let raw_windows = plan.get("windows")?.items()?;
    if raw_windows.is_empty() {
        return None;
    }
    let at = root
        .get("generatedAt")
        .and_then(JsonValue::as_str)
        .and_then(parse_time)
        .unwrap_or(now);

    struct Window {
        used: f64,
        label: String,
        reset: Option<DateTime<Utc>>,
        remaining: Option<f64>,
    }
    let mut windows: Vec<Window> = Vec::new();
    let mut reset5h: Option<DateTime<Utc>> = None;
    for raw in raw_windows {
        let Some(limit) = num_text(raw.get("limitCredits")) else {
            continue;
        };
        if !valid_credit_amount(limit) || limit <= 0.0 {
            continue;
        }
        let remaining =
            num_text(raw.get("remainingCredits")).filter(|value| valid_credit_amount(*value));
        let mut used = match num_text(raw.get("usedCredits")) {
            Some(value) if valid_credit_amount(value) => value,
            _ => {
                let Some(left) = remaining else {
                    continue;
                };
                if left > limit {
                    continue;
                }
                limit - left
            }
        };
        if !valid_credit_amount(used) {
            continue;
        }
        let remaining = match remaining {
            Some(left) => Some(left),
            None if used <= limit => Some(limit - used),
            None => None,
        };
        used = (used / limit * 100.0).clamp(0.0, 100.0);
        let label = codex_window_label(
            raw.get("durationSeconds")
                .and_then(JsonValue::as_f64)
                .unwrap_or(0.0)
                / 60.0,
            "window",
        );
        let mut reset = None;
        if let Some(stamp) = raw
            .get("resetsAt")
            .and_then(JsonValue::as_str)
            .filter(|stamp| !stamp.is_empty())
        {
            if let Some(parsed) = parse_time(stamp) {
                reset = Some(parsed);
                if label == "5h" && parsed > now {
                    reset5h = Some(parsed);
                }
            }
        }
        windows.push(Window {
            used,
            label,
            reset,
            remaining,
        });
    }
    if windows.is_empty() {
        return None;
    }

    let parts: Vec<String> = windows
        .iter()
        .map(|window| format!("{} {}%", window.label, custom(window.used, 0)))
        .collect();
    let mut detail = format!(
        "{} · as of {}",
        parts.join(" · "),
        format_local(at, "d MMM HH:mm")
    );
    if let Some(reset) = reset5h {
        detail.push_str(&format!(" · resets {}", format_local(reset, "HH:mm")));
    }
    let top = windows.iter().map(|window| window.used).fold(0.0, f64::max);
    let mut reading = Reading::new(top, detail);
    reading.plan = capital(
        plan.get("tier")
            .and_then(JsonValue::as_str)
            .unwrap_or_default(),
    );
    reading.reset5h = reset5h;
    reading.observed_at = Some(at);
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
    for window in &windows {
        if let Some(left) = window.remaining {
            if let Some(detail) = credits_remaining_detail(&capital(&window.label), left) {
                reading.details.push(detail);
            }
        }
    }
    Some(reading)
}

fn joined_stdout(out: &proc_win::ProcOutput) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn joined_stderr(out: &proc_win::ProcOutput) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The reader against a given Vela binary and workspace, for tests and the
/// live path.
pub fn read_with(exe: &Path, workspace: &str, now: DateTime<Utc>) -> Reading {
    let args = [
        "billing",
        "preflight",
        "--workspace-id",
        workspace,
        "--format",
        "json",
    ];
    let out = match ProcRunner::new(exe, &args)
        .timeout(OPENDESIGN_TIMEOUT)
        .run()
    {
        Ok(out) => out,
        Err(_) => return Reading::fail("Open Design’s billing check couldn’t start."),
    };
    if out.timed_out {
        return Reading::fail("Open Design’s billing check didn’t answer in time.");
    }
    if let Some(reading) = parse_billing(&joined_stdout(&out), now) {
        return reading;
    }
    let lower = joined_stderr(&out).to_lowercase();
    if [
        "401",
        "403",
        "unauthor",
        "not authenticated",
        "login",
        "sign in",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return Reading::fail("Sign in to Open Design first.");
    }
    if out.code != 0 {
        return Reading::fail("Open Design’s billing command failed.");
    }
    Reading::fail("Open Design didn’t return a coding plan.")
}

pub struct OpenDesignReader;

impl QuotaReader for OpenDesignReader {
    fn id(&self) -> &'static str {
        "opendesign"
    }

    fn present(&self) -> bool {
        vela_path().is_some()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        let Some(exe) = vela_path() else {
            return Reading::fail("Open Design isn’t installed.");
        };
        let Some(workspace) = workspace_id() else {
            return Reading::fail("Open Design has no workspace yet — open it once.");
        };
        read_with(&exe, &workspace, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
      "billingMode": "shared",
      "taskCheck": "ready",
      "schemaVersion": 1,
      "workspaceId": "m47v6ex3o1owgxmuncdn1n9g",
      "generatedAt": "2026-11-15T06:17:13.128Z",
      "codingPlan": {
        "workspaceId": "m47v6ex3o1owgxmuncdn1n9g",
        "generatedAt": "2026-11-15T06:17:13.098Z",
        "eligible": true,
        "tier": "go",
        "windows": [
          {
            "durationSeconds": 18000,
            "usedCredits": "12580",
            "limitCredits": "50000",
            "remainingCredits": "37420",
            "windowStart": "2026-11-15T01:46:02.000Z",
            "resetsAt": "2026-11-15T06:46:02.000Z"
          },
          {
            "durationSeconds": 604800,
            "usedCredits": "22897",
            "limitCredits": "150000",
            "remainingCredits": "127103",
            "windowStart": "2026-11-14T10:46:02.000Z",
            "resetsAt": "2026-11-21T10:46:02.000Z"
          }
        ]
      }
    }"#;

    #[test]
    fn billing_reads_both_coding_plan_windows() {
        use chrono::TimeZone;
        let now = Utc.with_ymd_and_hms(2026, 11, 15, 6, 17, 13).unwrap();
        let reading = parse_billing(FIXTURE, now).expect("fixture");
        assert!((reading.used.unwrap() - 12580.0 / 50000.0 * 100.0).abs() < 0.001);
        assert_eq!(reading.plan, "Go");
        assert_eq!(reading.windows[0].label, "5h");
        assert_eq!(reading.windows[1].label, "week");
        assert_eq!(reading.details[2].label, "5h credits remaining");
        assert_eq!(reading.details[2].value, "37420");
        assert!(reading.reset5h.is_some());
    }

    #[test]
    fn billing_falls_back_to_remaining_credits() {
        let now = Utc::now();
        let reading = parse_billing(
            r#"{"codingPlan":{"eligible":true,"tier":"go","windows":[{"durationSeconds":604800,"limitCredits":"200","remainingCredits":"50"}]}}"#,
            now,
        )
        .expect("reading");
        assert_eq!(reading.used, Some(75.0));
        assert_eq!(reading.details[0].label, "Week");
        assert_eq!(reading.details[0].value, "75% used");
        assert_eq!(reading.details[1].label, "Week credits remaining");
        assert_eq!(reading.details[1].value, "50");
    }

    #[test]
    fn billing_rejects_empty_or_ineligible_plans() {
        let now = Utc::now();
        for text in [
            "{}",
            r#"{"codingPlan":{"eligible":false,"windows":[{"durationSeconds":18000,"usedCredits":"1","limitCredits":"2"}]}}"#,
            r#"{"codingPlan":{"eligible":true,"tier":"go","windows":[]}}"#,
            "not json",
        ] {
            assert!(parse_billing(text, now).is_none(), "{text}");
        }
    }
}
