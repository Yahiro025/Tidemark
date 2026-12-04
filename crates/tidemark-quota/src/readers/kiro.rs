//! Kiro CLI reader (`quota/read.go` Kiro, `quota/quota.go` ParseKiro).
//!
//! `kiro-cli chat --no-interactive /usage` prints a box with the plan, a progress
//! bar, the reset date and the credit line. One 25 s deadline covers the exit and
//! both pipes, because a grandchild can hold stdout open after the CLI is gone.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;

use crate::model::{Detail, QuotaReader, Reading};
use crate::num::{custom, format_float_f};
use crate::proc_win::{self, ProcRunner};

const KIRO_TIMEOUT: Duration = Duration::from_secs(25);

fn ansi_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1B\[[0-9;?]*[A-Za-z]|\x1B\][^\x07]*\x07").expect("ansi regex"))
}

fn reset_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"resets on (\d{4}-\d{2}-\d{2}|\d{2}/\d{2})").expect("reset"))
}

fn plan_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(KIRO(?:[ \t]+[A-Z]+)+)\b").expect("plan regex"))
}

fn bar_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"█+\s*(\d+(?:\.\d+)?)\s*%").expect("bar regex"))
}

fn credit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\((\d+(?:\.\d+)?)\s+of\s+(\d+(?:\.\d+)?)\s+covered").expect("credit regex")
    })
}

fn strip_ansi(s: &str) -> String {
    ansi_re().replace_all(s, "").into_owned()
}

/// A finite, nonnegative amount; Kiro's report uses ASCII digits only.
fn num_of_text(s: &str) -> Option<f64> {
    if s.bytes().any(|b| b >= 0x80) {
        return None;
    }
    let value = s.parse::<f64>().ok()?;
    (value >= 0.0 && value.is_finite()).then_some(value)
}

fn credits_remaining_detail(label: &str, value: f64) -> Option<Detail> {
    if !(value >= 0.0 && value.is_finite()) {
        return None;
    }
    Some(Detail {
        label: format!("{label} credits remaining"),
        value: format_float_f(if value == 0.0 { 0.0 } else { value }),
        reset_at: None,
        reset_text: String::new(),
    })
}

/// `quota.ParseKiro`: the bar's percentage wins, the credit line is the fallback
/// when a release drops the bar.
pub fn parse_kiro(output: &str) -> Reading {
    let text = strip_ansi(output);
    let lower = text.to_lowercase();
    if lower.contains("not logged in")
        || lower.contains("login required")
        || lower.contains("kiro-cli login")
    {
        return Reading::fail("Run “kiro-cli login” first.");
    }
    if lower.contains("could not retrieve usage") {
        return Reading::fail("Kiro couldn’t retrieve usage right now.");
    }

    let reset_text = reset_re()
        .captures(&text)
        .map(|c| format!(" · resets {}", &c[1]))
        .unwrap_or_default();
    let plan_text = plan_re()
        .captures(&text)
        .map(|c| format!("{} · ", c[1].trim()))
        .unwrap_or_default();

    let mut used: Option<f64> = None;
    let mut detail = String::new();
    let mut remaining: Option<Detail> = None;
    if let Some(c) = credit_re().captures(&text) {
        if let (Some(u), Some(l)) = (num_of_text(&c[1]), num_of_text(&c[2])) {
            if l > 0.0 {
                detail = format!("{} of {} credits", custom(u, 2), custom(l, 2));
                used = Some(u / l * 100.0);
                remaining = credits_remaining_detail("Plan", l - u);
            }
        }
    }
    if let Some(c) = bar_re().captures(&text) {
        if let Some(p) = num_of_text(&c[1]) {
            used = Some(p);
        }
    }
    let Some(used) = used else {
        return Reading::fail("Couldn’t read kiro-cli’s usage report.");
    };
    if detail.is_empty() {
        detail = format!("{}% used", custom(used, 0));
    }
    let mut reading = Reading::new(
        used.clamp(0.0, 100.0),
        format!("{plan_text}{detail}{reset_text}"),
    );
    reading.plan = plan_text
        .strip_suffix(" · ")
        .unwrap_or(&plan_text)
        .to_string();
    reading.summary = detail.clone();
    reading.reset_label = reset_text
        .strip_prefix(" · resets ")
        .unwrap_or(&reset_text)
        .to_string();
    reading.details.push(Detail {
        label: "Credits".to_string(),
        value: detail,
        reset_at: None,
        reset_text: reading.reset_label.clone(),
    });
    if let Some(detail) = remaining {
        reading.details.push(detail);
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

/// The reader against a given `kiro-cli` binary, for tests and the live path.
pub fn read_with(exe: &Path, now: DateTime<Utc>) -> Reading {
    let out = match ProcRunner::new(exe, &["chat", "--no-interactive", "/usage"])
        .timeout(KIRO_TIMEOUT)
        .run()
    {
        Ok(out) => out,
        Err(e) => return Reading::fail(format!("kiro-cli failed: {e}")),
    };
    if out.timed_out {
        return Reading::fail("kiro-cli didn’t answer in time.");
    }
    // A live CLI answer has no provider timestamp, so the read time is the
    // observation time.
    let mut reading = parse_kiro(&joined_output(&out));
    if reading.ok() && reading.observed_at.is_none() {
        reading.observed_at = Some(now);
    }
    reading
}

pub struct KiroReader;

impl QuotaReader for KiroReader {
    fn id(&self) -> &'static str {
        "kiro"
    }

    fn present(&self) -> bool {
        proc_win::find_exe("kiro-cli").is_some()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        let Some(exe) = proc_win::find_exe("kiro-cli") else {
            return Reading::fail("kiro-cli isn’t installed or isn’t on PATH.");
        };
        read_with(&exe, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_the_bar_the_credits_the_plan_and_the_reset() {
        let output = "\x1b[1m┃  | KIRO FREE ┃\n┃ Monthly credits: ┃\n┃ ████████ 42% (resets on 10/01) ┃\n┃ (21.00 of 50 covered in plan) ┃\n";
        let reading = parse_kiro(output);
        assert_eq!(reading.used, Some(42.0));
        assert_eq!(
            reading.detail,
            "KIRO FREE · 21 of 50 credits · resets 10/01"
        );
        assert_eq!(reading.plan, "KIRO FREE");
        assert_eq!(reading.summary, "21 of 50 credits");
        assert_eq!(reading.reset_label, "10/01");
        assert_eq!(reading.details[0].label, "Credits");
        assert_eq!(reading.details[0].value, "21 of 50 credits");
        assert_eq!(reading.details[0].reset_text, "10/01");
        assert_eq!(reading.details[1].label, "Plan credits remaining");
        assert_eq!(reading.details[1].value, "29");
    }

    #[test]
    fn parse_falls_back_to_the_credit_line_and_refuses_failures() {
        assert_eq!(parse_kiro("(10.5 of 50 covered in plan)").used, Some(21.0));
        assert!(!parse_kiro("Not logged in. Run kiro-cli login.").ok());
        assert!(!parse_kiro("anything else").ok());
        assert!(!parse_kiro("Could not retrieve usage").ok());
    }
}
