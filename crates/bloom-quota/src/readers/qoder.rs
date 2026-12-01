//! Qoder reader (`quota/qoder.go`).
//!
//! The credential is `%APPDATA%\com.qoder.app.stable\auth.v1.dat`, sealed with
//! Chromium's v10 AES-GCM envelope keyed by Local State's DPAPI key. It is read
//! in memory only, never refreshed, and never logged.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::blocking::Client;

use crate::backoff::{check_backoff, clear_backoff, record_backoff};
use crate::core_io::{self, JsonValue};
use crate::model::{Detail, QuotaReader, Reading};
use crate::num;
use crate::safe_storage::decrypt_chromium_v10;
use crate::time_parse::{format_local, parse_time};

use super::codex::{from_unix_ms, from_unix_secs, num_of, obj_of, str_of};
use super::commandcode::{credits_remaining_detail, valid_credit_amount};
use super::grokbot::cursor_os_crypt_key;

/// `quota.QoderURL`.
pub const QODER_URL: &str = "https://openapi.qoder.sh/sash/api/v2/me/usage";

/// The Go reader's HTTP deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

pub struct QoderReader;

impl QuotaReader for QoderReader {
    fn id(&self) -> &'static str {
        "qoder"
    }

    fn present(&self) -> bool {
        qoder_present()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        qoder(now)
    }
}

pub fn qoder_home() -> Option<PathBuf> {
    let base = core_io::app_data();
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("com.qoder.app.stable"))
}

pub fn qoder_auth() -> Option<PathBuf> {
    Some(qoder_home()?.join("auth.v1.dat"))
}

pub fn qoder_local_state() -> Option<PathBuf> {
    Some(qoder_home()?.join("Local State"))
}

pub fn qoder_present() -> bool {
    qoder_auth().is_some_and(|path| {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file() || meta.is_dir())
    })
}

/// `quota.Qoder`.
pub fn qoder(now: DateTime<Utc>) -> Reading {
    let (Some(auth), Some(local_state)) = (qoder_auth(), qoder_local_state()) else {
        return Reading::fail("Qoder isn’t installed, or hasn’t been signed in to.");
    };
    qoder_at(&auth, &local_state, QODER_URL, now)
}

/// `quota.QoderAt`.
pub fn qoder_at(
    auth_path: &Path,
    local_state_path: &Path,
    url: &str,
    now: DateTime<Utc>,
) -> Reading {
    if !std::fs::metadata(auth_path).is_ok_and(|meta| meta.is_file()) {
        return Reading::fail("Qoder isn’t installed, or hasn’t been signed in to.");
    }
    let (token, expires_at) = match qoder_credentials(auth_path, local_state_path) {
        Ok(credentials) => credentials,
        Err(reason) => return Reading::fail(format!("Couldn’t read Qoder’s sign-in: {reason}")),
    };
    qoder_token(url, &token, expires_at, now)
}

/// `quota.QoderToken`.
pub fn qoder_token(
    url: &str,
    token: &str,
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Reading {
    if token.is_empty() {
        return Reading::fail("Sign in to Qoder first.");
    }
    if expires_at.is_some_and(|expires| expires <= now) {
        return Reading::fail("Qoder's sign-in has expired — open Qoder to renew it.");
    }
    qoder_with(url, token, now, HTTP_TIMEOUT)
}

/// `quota.QoderWith`.
pub fn qoder_with(url: &str, token: &str, now: DateTime<Utc>, timeout: Duration) -> Reading {
    if let Some(blocked) = check_backoff(url, now) {
        return blocked;
    }
    let Ok(client) = Client::builder().timeout(timeout).build() else {
        return Reading::fail("Couldn’t reach openapi.qoder.sh.");
    };
    let Ok(response) = client
        .get(url)
        .header("Accept", "application/json")
        .header("Authorization", format!("Bearer {token}"))
        .header("Cosy-ClientType", "10")
        .header("User-Agent", "Qoder")
        .send()
    else {
        return Reading::fail("Couldn’t reach openapi.qoder.sh.");
    };
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes = Vec::new();
    if response.take(16 << 20).read_to_end(&mut bytes).is_err() {
        return Reading::fail("Qoder’s answer couldn’t be read.");
    }
    match status {
        200 => {
            clear_backoff(url);
            parse_qoder_usage(&core_io::text_of(&bytes), now)
        }
        401 | 403 => {
            Reading::fail("openapi.qoder.sh refused Qoder’s sign-in — open Qoder to renew it.")
        }
        429 => record_backoff(url, "Qoder", &retry_after, now),
        other => Reading::fail(format!("openapi.qoder.sh answered {other}.")),
    }
}

fn qoder_credentials(
    auth_path: &Path,
    local_state_path: &Path,
) -> Result<(String, Option<DateTime<Utc>>), String> {
    // Go reads the key first, so a missing Local State is reported as a key
    // failure before the sealed file is even opened.
    let key = cursor_os_crypt_key(local_state_path)?;
    let sealed = std::fs::read(auth_path).map_err(|e| e.to_string())?;
    let plain = decrypt_chromium_v10(&key, &sealed)?;
    parse_qoder_auth_json(&String::from_utf8_lossy(&plain))
}

/// `quota.parseQoderAuthJSON`: the token can be top-level or inside `auth`, and
/// `expiresAt` can be ISO, milliseconds, or seconds.
pub fn parse_qoder_auth_json(text: &str) -> Result<(String, Option<DateTime<Utc>>), String> {
    let root = core_io::parse_json(text).map_err(|_| "invalid auth JSON".to_string())?;
    // A present top-level token wins even when empty; the nested shape is the
    // fallback only when the top-level property is absent.
    let token = match str_of(&root, "token") {
        Some(token) => token.to_string(),
        None => obj_of(&root, "auth")
            .and_then(|auth| str_of(auth, "token"))
            .unwrap_or("")
            .to_string(),
    };

    fn extract_expires(o: &JsonValue) -> Option<DateTime<Utc>> {
        if let Some(stamp) = str_of(o, "expiresAt") {
            if let Some(t) = parse_time(stamp) {
                return Some(t);
            }
        }
        if let Some(value) = num_of(o, "expiresAt") {
            if value > 1e11 {
                if let Some(t) = from_unix_ms(value) {
                    return Some(t);
                }
            } else if let Some(t) = from_unix_secs(value) {
                return Some(t);
            }
        }
        None
    }

    let mut expires = extract_expires(&root);
    if expires.is_none() {
        if let Some(auth) = obj_of(&root, "auth") {
            expires = extract_expires(auth);
        }
    }
    Ok((token, expires))
}

/// `quota.ParseQoderUsage`.
pub fn parse_qoder_usage(text: &str, _now: DateTime<Utc>) -> Reading {
    let Ok(root) = core_io::parse_json(text) else {
        return Reading::fail("Qoder’s answer couldn’t be read.");
    };
    if str_of(&root, "displayMode").is_some_and(|mode| mode.eq_ignore_ascii_case("enterprise")) {
        return Reading::fail("Qoder enterprise usage isn't shown here yet.");
    }
    let Some(usage) = obj_of(&root, "qoderUsage") else {
        return Reading::fail("Qoder didn’t report usage.");
    };

    let is_exceeded = usage.get("isQuotaExceeded").and_then(JsonValue::as_bool) == Some(true);
    let usage_type = str_of(usage, "usageType");
    let mut headline = None;
    let mut details: Vec<Detail> = Vec::new();
    let mut balance_details: Vec<Detail> = Vec::new();

    let percentage = |quota: &JsonValue| -> f64 {
        let pct = if let Some(value) = num_of(quota, "percentage") {
            value * 100.0
        } else if let (Some(used), Some(total)) = (num_of(quota, "used"), num_of(quota, "total")) {
            if total > 0.0 {
                used / total * 100.0
            } else {
                0.0
            }
        } else {
            0.0
        };
        pct.clamp(0.0, 100.0)
    };

    if let Some(quota) = obj_of(usage, "userQuota") {
        let used = num_of(quota, "used");
        let total = num_of(quota, "total");
        let pct = percentage(quota);
        headline = Some(pct);
        let value = match (used, total) {
            (Some(used), Some(total)) => format!(
                "{}% used · {} / {} credits",
                num::custom(pct, 0),
                num::custom(used, 0),
                num::custom(total, 0)
            ),
            _ => format!("{}% used", num::custom(pct, 0)),
        };
        details.push(Detail {
            label: "Plan credits".to_string(),
            value,
            reset_at: None,
            reset_text: String::new(),
        });
        append_balance("Plan", quota, used, total, usage_type, &mut balance_details);
    }

    if let Some(quota) = obj_of(usage, "addOnQuota") {
        let used = num_of(quota, "used");
        let total = num_of(quota, "total");
        let pct = percentage(quota);
        let value = match (used, total) {
            (Some(used), Some(total)) => format!(
                "{}% used · {} / {} credits",
                num::custom(pct, 0),
                num::custom(used, 0),
                num::custom(total, 0)
            ),
            _ => format!("{}% used", num::custom(pct, 0)),
        };
        details.push(Detail {
            label: "Add-on credits".to_string(),
            value,
            reset_at: None,
            reset_text: String::new(),
        });
        append_balance(
            "Add-on",
            quota,
            used,
            total,
            usage_type,
            &mut balance_details,
        );
    }

    if headline.is_none() {
        if let Some(total) = num_of(usage, "totalUsagePercentage") {
            headline = Some((total * 100.0).clamp(0.0, 100.0));
        }
    }
    let Some(mut used) = headline else {
        return Reading::fail("Qoder didn’t report plan usage.");
    };
    if is_exceeded {
        used = 100.0;
    }

    // qoderUsage.expiresAt is the plan/trial expiration date.
    let expires_at = if let Some(value) = num_of(usage, "expiresAt").filter(|value| *value > 0.0) {
        if value > 1e11 {
            from_unix_ms(value)
        } else {
            from_unix_secs(value)
        }
    } else {
        str_of(usage, "expiresAt").and_then(parse_time)
    };
    let mut ends_label = String::new();
    if let Some(expires) = expires_at {
        ends_label = format_local(expires, "d MMM");
        details.push(Detail {
            label: "Plan ends".to_string(),
            value: ends_label.clone(),
            reset_at: None,
            reset_text: String::new(),
        });
    }
    details.extend(balance_details);

    let plan = str_of(usage, "userType")
        .filter(|kind| !kind.is_empty())
        .map(parse_qoder_plan)
        .unwrap_or_default();
    let mut detail = if plan.is_empty() {
        String::new()
    } else {
        format!("{plan} · ")
    };
    detail.push_str(&format!("{}% of plan", num::custom(used, 0)));
    if !ends_label.is_empty() {
        detail.push_str(" · ends ");
        detail.push_str(&ends_label);
    }
    let mut reading = Reading::new(used, detail);
    reading.plan = plan;
    reading.summary = "Plan credits".to_string();
    reading.details = details;
    reading
}

fn append_balance(
    label: &str,
    quota: &JsonValue,
    used: Option<f64>,
    total: Option<f64>,
    usage_type: Option<&str>,
    out: &mut Vec<Detail>,
) {
    let credits = match str_of(quota, "unit") {
        Some(unit) => unit.eq_ignore_ascii_case("credits"),
        None => usage_type.is_some_and(|kind| kind.eq_ignore_ascii_case("credits")),
    };
    if !credits {
        return;
    }
    if let Some(remaining) = num_of(quota, "remaining") {
        if let Some(detail) = credits_remaining_detail(label, remaining) {
            out.push(detail);
            return;
        }
    }
    let (Some(used), Some(total)) = (used, total) else {
        return;
    };
    if !valid_credit_amount(used) || !valid_credit_amount(total) || used > total {
        return;
    }
    if let Some(detail) = credits_remaining_detail(label, total - used) {
        out.push(detail);
    }
}

/// `quota.parseQoderPlan`.
pub fn parse_qoder_plan(user_type: &str) -> String {
    let mut name = user_type.to_string();
    if let Some(stripped) = name.strip_prefix("personal_") {
        name = stripped.to_string();
    }
    if let Some(stripped) = name.strip_prefix("personal-") {
        name = stripped.to_string();
    }
    let mut trial = false;
    if let Some(stripped) = name.strip_suffix("_trial") {
        trial = true;
        name = stripped.to_string();
    } else if let Some(stripped) = name.strip_suffix("-trial") {
        trial = true;
        name = stripped.to_string();
    }
    let mut plan = if name.eq_ignore_ascii_case("professional") {
        "Pro".to_string()
    } else {
        name.split('_')
            .map(num::capital)
            .collect::<Vec<_>>()
            .join(" ")
    };
    if trial {
        plan.push_str(" Trial");
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const SAMPLE: &str = r#"{"displayMode":"qoder","qoderUsage":{"userType":"personal_professional_trial","usageType":"credits","expiresAt":1794682223610,"isQuotaExceeded":false,"totalUsagePercentage":0.38,"userQuota":{"percentage":0.72,"total":300,"used":215,"remaining":85,"unit":"credits"},"addOnQuota":{"percentage":0.04,"total":300,"used":12,"remaining":288,"unit":"credits"}}}"#;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 3, 10, 0, 0).unwrap()
    }

    #[test]
    fn success_mapping_matches_the_go_vectors() {
        let reading = parse_qoder_usage(SAMPLE, now());
        assert!(reading.ok());
        assert_eq!(reading.used, Some(72.0));
        assert_eq!(reading.plan, "Pro Trial");
        assert_eq!(reading.reset5h, None);
        assert_eq!(reading.reset_label, "");
        assert_eq!(reading.summary, "Plan credits");
        assert_eq!(reading.details.len(), 5);
        assert_eq!(reading.details[0].label, "Plan credits");
        assert_eq!(reading.details[0].value, "72% used · 215 / 300 credits");
        assert_eq!(reading.details[1].label, "Add-on credits");
        assert_eq!(reading.details[1].value, "4% used · 12 / 300 credits");
        assert_eq!(reading.details[2].label, "Plan ends");
        assert_eq!(reading.details[3].label, "Plan credits remaining");
        assert_eq!(reading.details[3].value, "85");
        assert_eq!(reading.details[4].label, "Add-on credits remaining");
        assert_eq!(reading.details[4].value, "288");
        assert!(reading.detail.contains("Pro Trial"));
        assert!(reading.detail.contains("72% of plan"));
        assert!(reading.detail.contains(" · ends "));
        assert!(!reading.detail.contains("resets"));
    }

    #[test]
    fn balances_need_credit_units_and_keep_zero() {
        let raw = r#"{"qoderUsage":{"usageType":"credits","userQuota":{"unit":"credits","used":1,"total":1,"remaining":0},"addOnQuota":{"unit":"tokens","used":1,"total":2,"remaining":1}}}"#;
        let reading = parse_qoder_usage(raw, now());
        assert_eq!(reading.details.len(), 3);
        assert_eq!(reading.details[2].label, "Plan credits remaining");
        assert_eq!(reading.details[2].value, "0");

        let raw = r#"{"qoderUsage":{"usageType":"credits","userQuota":{"unit":"credits","used":2,"total":9},"addOnQuota":{"unit":"tokens","used":1,"total":2}}}"#;
        let reading = parse_qoder_usage(raw, now());
        assert_eq!(reading.details.len(), 3);
        assert_eq!(reading.details[2].value, "7");
    }

    #[test]
    fn quota_exceeded_reads_100() {
        let raw = r#"{"displayMode":"qoder","qoderUsage":{"userType":"personal_pro","isQuotaExceeded":true,"userQuota":{"percentage":0.5,"total":100,"used":50}}}"#;
        assert_eq!(parse_qoder_usage(raw, now()).used, Some(100.0));
    }

    #[test]
    fn enterprise_is_not_shown() {
        let reading = parse_qoder_usage(r#"{"displayMode":"enterprise","qoderUsage":{}}"#, now());
        assert!(!reading.ok());
        assert_eq!(
            reading.detail,
            "Qoder enterprise usage isn't shown here yet."
        );
    }

    #[test]
    fn auth_json_reads_both_shapes() {
        let (token, expires) =
            parse_qoder_auth_json(r#"{"token":"top-token","expiresAt":1794682223610}"#)
                .expect("top-level");
        assert_eq!(token, "top-token");
        assert!(expires.is_some());
        let (token, expires) = parse_qoder_auth_json(
            r#"{"auth":{"token":"nested-token","expiresAt":"2026-11-15T12:00:00Z"}}"#,
        )
        .expect("nested");
        assert_eq!(token, "nested-token");
        assert!(expires.is_some());
        assert!(parse_qoder_auth_json("not json").is_err());
    }

    #[test]
    fn plans_parse_like_go() {
        assert_eq!(parse_qoder_plan("personal_professional_trial"), "Pro Trial");
        assert_eq!(parse_qoder_plan("personal_pro"), "Pro");
        assert_eq!(parse_qoder_plan("personal_free"), "Free");
    }
}
