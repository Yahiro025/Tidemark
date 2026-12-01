//! GitHub Copilot reader (`quota/copilot.go`).
//!
//! `gh api copilot_internal/user` is the only source: the token stays in gh's
//! keyring, and the answer reports the plan plus per-feature quota snapshots.
//! The ring is the most-used non-unlimited snapshot; an all-unlimited account is
//! a good 0% reading, not a failure.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};

use crate::core_io::{parse_json, JsonValue};
use crate::model::{Detail, QuotaReader, Reading};
use crate::num::{capital, custom, format_float_f};
use crate::proc_win::{self, ProcRunner};
use crate::time_parse::{format_local, parse_time};

const COPILOT_TIMEOUT: Duration = Duration::from_secs(15);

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

/// `DateTimeOffset.FromUnixTimeSeconds((long)v)`, false outside its range.
fn from_unix_secs(value: f64) -> Option<DateTime<Utc>> {
    const MIN: i64 = -62_135_596_800;
    const MAX: i64 = 253_402_300_799;
    let secs = value as i64;
    if !(MIN..=MAX).contains(&secs) {
        return None;
    }
    DateTime::from_timestamp(secs, 0)
}

fn rfc3339_nano(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

fn short_ent(ent: &str) -> &str {
    match ent {
        "premium_interactions" => "premium",
        other => other,
    }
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

/// `quota.ParseCopilot`: plan + quota_snapshots.
pub fn parse_copilot(text: &str, now: DateTime<Utc>) -> Reading {
    let Ok(root) = parse_json(text) else {
        return Reading::fail("Copilot's answer couldn't be read.");
    };
    let plan = ["copilot_plan", "plan"]
        .into_iter()
        .find_map(|key| str_of(&root, key).filter(|p| !p.is_empty()))
        .map(capital)
        .unwrap_or_default();

    let mut reset_at: Option<DateTime<Utc>> = None;
    let mut reset_text = String::new();
    let mut reset_source = String::new();
    if let Some(raw) = str_of(&root, "quota_reset_date").filter(|r| !r.is_empty()) {
        reset_source = raw.to_string();
        if raw.len() > 10 {
            reset_at = parse_time(raw);
        }
        if let Some(at) = parse_time(raw) {
            reset_text = format!(" · resets {}", format_local(at, "d MMM"));
        } else if raw.len() >= 10 {
            if let Ok(date) = NaiveDate::parse_from_str(&raw[..10], "%Y-%m-%d") {
                if let Some(midnight) = date.and_hms_opt(0, 0, 0) {
                    reset_text = format!(
                        " · resets {}",
                        format_local(Utc.from_utc_datetime(&midnight), "d MMM")
                    );
                }
            }
        }
    }
    if let Some(raw) = str_of(&root, "quota_reset_date_utc") {
        if let Some(at) = rfc3339_nano(raw) {
            reset_at = Some(at);
            reset_text = format!(" · resets {}", format_local(at, "d MMM"));
        }
    }

    let Some(snapshots) = obj_of(&root, "quota_snapshots") else {
        return Reading::fail("Copilot didn't report plan usage.");
    };
    let Some(props) = snapshots.props() else {
        return Reading::fail("Copilot didn't report plan usage.");
    };

    let mut top = -1.0_f64;
    let mut detail_ent = String::new();
    let mut details: Vec<Detail> = Vec::new();
    let mut balances: Vec<Detail> = Vec::new();
    let mut observed_at: Option<DateTime<Utc>> = None;
    let mut unlimited = 0usize;

    for (key, snapshot) in props {
        let label = short_ent(key).to_string();
        let mut row_reset = reset_at;
        if let Some(epoch) = num_of(snapshot, "quota_reset_at") {
            if epoch > 0.0 {
                if let Some(at) = from_unix_secs(epoch) {
                    if at > now {
                        row_reset = Some(at);
                    }
                }
            }
        }
        let row_reset_text = if row_reset.is_none() {
            reset_source.clone()
        } else {
            String::new()
        };
        if let Some(stamp) = str_of(snapshot, "timestamp_utc") {
            if let Some(at) = rfc3339_nano(stamp) {
                if observed_at.is_none_or(|seen| at > seen) {
                    observed_at = Some(at);
                }
            }
        }
        let is_unlimited = snapshot.get("unlimited").and_then(JsonValue::as_bool) == Some(true);
        if is_unlimited {
            unlimited += 1;
        }

        let percent_remaining = num_of(snapshot, "percent_remaining");
        let remaining =
            num_of(snapshot, "quota_remaining").or_else(|| num_of(snapshot, "remaining"));
        let mut entitlement = num_of(snapshot, "entitlement");
        let mut limit = num_of(snapshot, "limit");
        let credits = num_of(snapshot, "credits_used");
        if limit.is_some_and(|value| value <= 0.0) {
            limit = None;
        }
        if entitlement.is_some_and(|value| value <= 0.0) {
            entitlement = None;
        }

        let mut value = String::new();
        if is_unlimited {
            value.push_str("Unlimited");
        } else {
            let mut facts: Vec<String> = Vec::new();
            if let Some(remaining_percent) = percent_remaining {
                let used = (100.0 - remaining_percent).clamp(0.0, 100.0);
                facts.push(format!("{}% used", custom(used, 0)));
                if used > top {
                    top = used;
                    detail_ent = format!("{} {}%", short_ent(key), custom(used, 0));
                    if entitlement.is_none() && credits.is_none() {
                        if let (Some(left), Some(limit)) = (remaining, limit) {
                            detail_ent = format!(
                                "{} {}/{}",
                                short_ent(key),
                                custom(limit - left, 0),
                                custom(limit, 0)
                            );
                        }
                    }
                }
            }
            if let Some(used_credits) = credits {
                if used_credits >= 0.0 && used_credits.is_finite() {
                    facts.push(format!("{} used", format_float_f(used_credits)));
                    if let Some(left) = remaining {
                        if let Some(detail) =
                            credits_remaining_detail(&capital(short_ent(key)), left)
                        {
                            balances.push(detail);
                        }
                    }
                }
            }
            if let Some(granted) = entitlement {
                facts.push(format!("{} entitlement", format_float_f(granted)));
            } else if let Some(limit) = limit {
                if percent_remaining.is_some() && remaining.is_some() && credits.is_none() {
                    facts.push(format!(
                        "{} of {} used",
                        custom(limit - remaining.unwrap_or_default(), 2),
                        custom(limit, 2)
                    ));
                } else if percent_remaining.is_some() {
                    facts.push(format!("{} limit", custom(limit, 2)));
                }
            }
            if let Some(left) = remaining {
                facts.push(format!("{} remaining", format_float_f(left)));
            }
            if percent_remaining.is_none() && entitlement.is_none() {
                if let Some(limit) = limit {
                    facts.push(format!("{} limit", custom(limit, 2)));
                }
            }
            value = facts.join(" · ");
        }
        if !value.is_empty() {
            details.push(Detail {
                label: label.clone(),
                value,
                reset_at: row_reset,
                reset_text: row_reset_text.clone(),
            });
        }

        let mut overage: Vec<String> = Vec::new();
        if let Some(on) = snapshot
            .get("overage_permitted")
            .and_then(JsonValue::as_bool)
        {
            if on || !is_unlimited {
                overage.push(if on { "On" } else { "Off" }.to_string());
            }
        }
        for (name, suffix) in [
            ("overage_count", " used"),
            ("overage_entitlement", " entitlement"),
        ] {
            if let Some(count) = num_of(snapshot, name) {
                if count > 0.0 {
                    overage.push(format!("{}{suffix}", format_float_f(count)));
                }
            }
        }
        if !overage.is_empty() {
            details.push(Detail {
                label: format!("{label} overage"),
                value: overage.join(" · "),
                reset_at: row_reset,
                reset_text: row_reset_text,
            });
        }
    }

    let reset_label = reset_text
        .strip_prefix(" · resets ")
        .unwrap_or(&reset_text)
        .to_string();
    if top < 0.0 {
        if unlimited == 0 || unlimited != props.len() {
            return Reading::fail("Copilot didn't report plan usage.");
        }
        let mut reading = Reading::new(0.0, "Unlimited");
        if !plan.is_empty() {
            reading.detail = format!("{plan} · Unlimited");
        }
        reading.plan = plan;
        reading.summary = "Unlimited".to_string();
        reading.details = details;
        reading.details.extend(balances);
        reading.observed_at = observed_at;
        reading.reset_label = reset_label;
        return reading;
    }
    let mut detail = String::new();
    if !plan.is_empty() {
        detail.push_str(&plan);
        detail.push_str(" · ");
    }
    detail.push_str(&detail_ent);
    detail.push_str(&reset_text);
    let mut reading = Reading::new(top, detail);
    reading.plan = plan;
    reading.summary = detail_ent;
    reading.details = details;
    reading.details.extend(balances);
    reading.observed_at = observed_at;
    reading.reset_label = reset_label;
    reading
}

fn joined_output(out: &proc_win::ProcOutput) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The reader against a given `gh` binary, for tests and the live path.
pub fn read_with(exe: &Path, now: DateTime<Utc>) -> Reading {
    let out = match ProcRunner::new(exe, &["api", "copilot_internal/user"])
        .timeout(COPILOT_TIMEOUT)
        .run()
    {
        Ok(out) => out,
        Err(e) => return Reading::fail(format!("gh failed: {e}")),
    };
    if out.timed_out {
        return Reading::fail("gh didn't answer in time.");
    }
    let text = joined_output(&out);
    let lower = text.to_lowercase();
    if lower.contains("not logged in") || lower.contains("not authenticated") {
        return Reading::fail("Run `gh auth login` first.");
    }
    if lower.contains("not found") && lower.contains("404") {
        return Reading::fail("This gh account has no Copilot.");
    }
    parse_copilot(&text, now)
}

pub struct CopilotReader;

impl QuotaReader for CopilotReader {
    fn id(&self) -> &'static str {
        "copilot"
    }

    fn present(&self) -> bool {
        proc_win::find_exe("gh").is_some()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        let Some(exe) = proc_win::find_exe("gh") else {
            return Reading::fail("Install gh and run `gh auth login` first.");
        };
        read_with(&exe, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parse_reads_the_plan_and_the_most_used_snapshot() {
        let now = Utc.with_ymd_and_hms(2026, 10, 13, 12, 0, 0).unwrap();
        let reading = parse_copilot(
            r#"{
              "plan": "individual",
              "quota_reset_date": "2026-11-01",
              "quota_snapshots": {
                "premium_interactions": {"remaining": 26.6, "limit": 200, "percent_remaining": 13.3, "unlimited": false},
                "chat": {"unlimited": true},
                "completions": {"unlimited": true}
              }
            }"#,
            now,
        );
        assert!(reading.ok());
        let used = reading.used.unwrap();
        assert!((86.0..87.0).contains(&used), "{used}");
        assert!(reading.detail.contains("Individual"), "{}", reading.detail);
        assert!(reading.detail.contains("premium"), "{}", reading.detail);
    }

    #[test]
    fn all_unlimited_is_zero_and_unlimited() {
        let reading = parse_copilot(
            r#"{"plan":"individual","quota_snapshots":{"chat":{"unlimited":true}}}"#,
            Utc::now(),
        );
        assert_eq!(reading.used, Some(0.0));
        assert!(reading.detail.contains("Unlimited"), "{}", reading.detail);
        assert!(!parse_copilot("{", Utc::now()).ok());
    }
}
