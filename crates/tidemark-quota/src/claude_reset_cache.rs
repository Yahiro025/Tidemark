//! Claude reset history cache (`quota/claude_reset_cache.go`).
//!
//! Stores only verified quota facts and observation time, under the exact
//! `sha256(scope + NUL + token)` identity plus a scope hash. Version 1 only,
//! capped at 16 KiB, written by rename. A changed token cannot reuse another
//! account's record, and a credential is never written.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::claude_snapshot::{claude_hash, claude_scope, reset_horizon, strict_claude_hash};
use crate::core_io;
use crate::model::{
    Reading, ResetCreditGrant, ResetCreditKind, ResetCreditStatus, ResetCredits, Window,
};
use crate::time_parse::{format_local, same_local_day};

const CLAUDE_RESET_HISTORY_VERSION: u32 = 1;
const CLAUDE_RESET_HISTORY_MAX_BYTES: usize = 16 << 10;
const CLAUDE_RESET_HISTORY_MAX_GRANTS: usize = 256;
const CLAUDE_RESET_HISTORY_MAX_WINDOWS: usize = 3;

fn history_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryWindow {
    label: String,
    used: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    reset_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryGrant {
    kind: String,
    count: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    expires_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile {
    version: u32,
    scope: String,
    identity: String,
    observed_at: i64,
    windows: Vec<HistoryWindow>,
    status: String,
    grants: Vec<HistoryGrant>,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

fn status_name(status: ResetCreditStatus) -> &'static str {
    status.as_str()
}

fn status_from_name(name: &str) -> Option<ResetCreditStatus> {
    match name {
        "available" => Some(ResetCreditStatus::Available),
        "stale" => Some(ResetCreditStatus::Stale),
        "unsupported" => Some(ResetCreditStatus::Unsupported),
        "unavailable" => Some(ResetCreditStatus::Unavailable),
        _ => None,
    }
}

fn kind_name(kind: ResetCreditKind) -> &'static str {
    kind.as_str()
}

fn kind_from_name(name: &str) -> Option<ResetCreditKind> {
    match name {
        "session" => Some(ResetCreditKind::Session),
        "weekly" => Some(ResetCreditKind::Weekly),
        "fable" => Some(ResetCreditKind::Fable),
        "full" => Some(ResetCreditKind::Full),
        "unknown" => Some(ResetCreditKind::Unknown),
        _ => None,
    }
}

/// `claude-reset-history/<scope hash>/<identity>.json`, refusing anything that
/// is not one strict lowercase digest per path segment.
pub fn claude_reset_history_path(scope_hash: &str, identity: &str) -> Option<PathBuf> {
    if !strict_claude_hash(scope_hash) || !strict_claude_hash(identity) {
        return None;
    }
    Some(
        core_io::support_dir()
            .join("claude-reset-history")
            .join(scope_hash)
            .join(format!("{identity}.json")),
    )
}

fn unix_nano(value: DateTime<Utc>) -> Option<i64> {
    let nanos = value.timestamp_nanos_opt()?;
    if nanos <= 0 {
        return None;
    }
    Some(nanos)
}

fn read_time(nanos: i64) -> Option<DateTime<Utc>> {
    if nanos <= 0 {
        return None;
    }
    let seconds = nanos.div_euclid(1_000_000_000);
    let sub = nanos.rem_euclid(1_000_000_000) as u32;
    DateTime::from_timestamp(seconds, sub)
}

fn valid_percent(value: f64) -> bool {
    value.is_finite() && (0.0..=100.0).contains(&value)
}

fn window_reset(
    details: &[crate::model::Detail],
    label: &str,
    observed_at: DateTime<Utc>,
) -> Option<i64> {
    let mut found: Option<Option<DateTime<Utc>>> = None;
    for detail in details {
        if detail.label.trim().to_lowercase() != label {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(detail.reset_at);
    }
    let found = found?;
    let Some(reset) = found else {
        return Some(0);
    };
    let nanos = unix_nano(reset)?;
    if reset <= observed_at || reset > observed_at + reset_horizon() {
        return None;
    }
    Some(nanos)
}

fn fable_window(
    details: &[crate::model::Detail],
    observed_at: DateTime<Utc>,
) -> Result<Option<HistoryWindow>, ()> {
    let mut found: Option<&crate::model::Detail> = None;
    for detail in details {
        if detail.label != "Weekly · Fable" {
            continue;
        }
        if found.is_some() {
            return Err(());
        }
        found = Some(detail);
    }
    let Some(detail) = found else {
        return Ok(None);
    };
    let Some(raw) = detail.value.strip_suffix("% used") else {
        return Err(());
    };
    let Ok(used) = raw.parse::<f64>() else {
        return Err(());
    };
    if !valid_percent(used) {
        return Err(());
    }
    let mut reset_at = 0;
    if let Some(reset) = detail.reset_at {
        reset_at = unix_nano(reset).ok_or(())?;
        if reset <= observed_at || reset > observed_at + reset_horizon() {
            return Err(());
        }
    }
    Ok(Some(HistoryWindow {
        label: "fable".to_string(),
        used,
        reset_at,
    }))
}

fn windows_valid(windows: &[HistoryWindow], observed_at: DateTime<Utc>) -> bool {
    if windows.len() > CLAUDE_RESET_HISTORY_MAX_WINDOWS
        || (windows.len() == 1 && windows[0].label == "fable")
    {
        return false;
    }
    let mut last_order = -1i32;
    for window in windows {
        let order = match window.label.as_str() {
            "5h" => 0,
            "week" => 1,
            "fable" => 2,
            _ => -1,
        };
        if order <= last_order || !valid_percent(window.used) {
            return false;
        }
        last_order = order;
        if window.reset_at == 0 {
            continue;
        }
        let Some(reset) = read_time(window.reset_at) else {
            return false;
        };
        if reset <= observed_at || reset > observed_at + reset_horizon() {
            return false;
        }
    }
    true
}

/// Record one verified observation. Only the two documented windows, the Fable
/// row, and eligible grants are kept; every display string, reason, and token is
/// dropped.
pub fn record_claude_reset_history(identity: &str, reading: &Reading, now: DateTime<Utc>) -> bool {
    let scope = claude_scope();
    if !strict_claude_hash(identity) || scope.is_empty() {
        return false;
    }
    let Some(credits) = &reading.reset_credits else {
        return false;
    };
    if reading.observed_at.is_some_and(|at| at != now)
        || credits.observed_at.is_some_and(|at| at != now)
    {
        return false;
    }
    if credits.status != ResetCreditStatus::Available
        && credits.status != ResetCreditStatus::Unsupported
    {
        return false;
    }
    let Some(observed_at) = unix_nano(now) else {
        return false;
    };
    if reading.windows.len() > 2 || credits.grants.len() > CLAUDE_RESET_HISTORY_MAX_GRANTS {
        return false;
    }
    let scope_hash = claude_hash(&scope);
    let mut record = HistoryFile {
        version: CLAUDE_RESET_HISTORY_VERSION,
        scope: scope_hash,
        identity: identity.to_string(),
        observed_at,
        windows: Vec::with_capacity(CLAUDE_RESET_HISTORY_MAX_WINDOWS),
        status: status_name(credits.status).to_string(),
        grants: Vec::with_capacity(credits.grants.len()),
    };
    for window in &reading.windows {
        let label = window.label.trim().to_lowercase();
        if label != "5h" && label != "week" {
            return false;
        }
        if !valid_percent(window.used) {
            return false;
        }
        let Some(reset_at) = window_reset(&reading.details, &label, now) else {
            return false;
        };
        let mut reset_at = reset_at;
        if label == "5h" {
            if let Some(reset5h) = reading.reset5h {
                let Some(value) = unix_nano(reset5h) else {
                    return false;
                };
                if reset5h <= now
                    || reset5h > now + reset_horizon()
                    || (reset_at != 0 && reset_at != value)
                {
                    return false;
                }
                reset_at = value;
            }
        }
        record.windows.push(HistoryWindow {
            label,
            used: window.used,
            reset_at,
        });
    }
    if !reading.windows.is_empty() {
        match fable_window(&reading.details, now) {
            Ok(Some(fable)) => record.windows.push(fable),
            Ok(None) => {}
            Err(()) => return false,
        }
    }
    if !windows_valid(&record.windows, now) {
        return false;
    }
    if credits.status == ResetCreditStatus::Unsupported && !credits.grants.is_empty() {
        return false;
    }
    let mut total = 0i64;
    for grant in &credits.grants {
        if grant.count <= 0 || grant.count > i64::MAX - total {
            return false;
        }
        total += grant.count;
        let mut expires_at = 0;
        if let Some(expires) = grant.expires_at {
            let Some(value) = unix_nano(expires) else {
                return false;
            };
            if value <= observed_at {
                return false;
            }
            expires_at = value;
        }
        record.grants.push(HistoryGrant {
            kind: kind_name(grant.kind).to_string(),
            count: grant.count,
            expires_at,
        });
    }
    let Ok(bytes) = serde_json::to_vec(&record) else {
        return false;
    };
    if bytes.len() > CLAUDE_RESET_HISTORY_MAX_BYTES {
        return false;
    }
    let Some(path) = claude_reset_history_path(&record.scope, identity) else {
        return false;
    };
    let _guard = history_lock();
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    core_io::write_atomic(&path, &bytes).is_ok()
}

/// The last verified record for this exact identity, or `None` for any other
/// account, scope, version, or a file over the cap.
pub fn claude_reset_history(identity: &str, now: DateTime<Utc>) -> Option<Reading> {
    let scope = claude_scope();
    if !strict_claude_hash(identity) || scope.is_empty() {
        return None;
    }
    let scope_hash = claude_hash(&scope);
    let path = claude_reset_history_path(&scope_hash, identity)?;
    let _guard = history_lock();
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > CLAUDE_RESET_HISTORY_MAX_BYTES as u64
    {
        return None;
    }
    let bytes = core_io::share_read_file(&path).ok()?;
    if bytes.len() > CLAUDE_RESET_HISTORY_MAX_BYTES {
        return None;
    }
    let record: HistoryFile = serde_json::from_slice(&bytes).ok()?;
    let observed_at = read_time(record.observed_at)?;
    if observed_at > now + chrono::Duration::seconds(30)
        || record.version != CLAUDE_RESET_HISTORY_VERSION
        || record.scope != scope_hash
        || record.identity != identity
        || !windows_valid(&record.windows, observed_at)
        || record.grants.len() > CLAUDE_RESET_HISTORY_MAX_GRANTS
    {
        return None;
    }
    let status = status_from_name(&record.status)?;
    if status != ResetCreditStatus::Available && status != ResetCreditStatus::Unsupported {
        return None;
    }
    if status == ResetCreditStatus::Unsupported && !record.grants.is_empty() {
        return None;
    }
    let mut grants = Vec::with_capacity(record.grants.len());
    let mut total = 0i64;
    for grant in &record.grants {
        let kind = kind_from_name(&grant.kind)?;
        if grant.count <= 0 || grant.count > i64::MAX - total {
            return None;
        }
        total += grant.count;
        let expires_at = if grant.expires_at != 0 {
            let expires = read_time(grant.expires_at)?;
            if expires <= observed_at {
                return None;
            }
            if expires <= now {
                continue;
            }
            Some(expires)
        } else {
            None
        };
        grants.push(ResetCreditGrant {
            kind,
            count: grant.count,
            expires_at,
        });
    }
    Some(history_reading(&record, observed_at, grants, now))
}

fn history_reading(
    record: &HistoryFile,
    observed_at: DateTime<Utc>,
    grants: Vec<ResetCreditGrant>,
    now: DateTime<Utc>,
) -> Reading {
    let mut reading = Reading {
        observed_at: Some(observed_at),
        reset_credits: Some(ResetCredits {
            status: ResetCreditStatus::Stale,
            reason: String::new(),
            observed_at: Some(observed_at),
            grants,
        }),
        ..Reading::default()
    };
    let mut top: Option<&HistoryWindow> = None;
    let mut parts: Vec<String> = Vec::with_capacity(record.windows.len());
    for window in &record.windows {
        if window.label == "fable" {
            let reset = (window.reset_at != 0)
                .then(|| read_time(window.reset_at))
                .flatten();
            reading.details.push(Reading::percent_detail(
                "Weekly · Fable",
                window.used,
                reset,
            ));
            continue;
        }
        reading.windows.push(Window {
            label: window.label.clone(),
            used: window.used,
        });
        let reset = (window.reset_at != 0)
            .then(|| read_time(window.reset_at))
            .flatten();
        reading
            .details
            .push(Reading::percent_detail(&window.label, window.used, reset));
        parts.push(format!(
            "{} {}%",
            window.label,
            crate::num::custom(window.used, 0)
        ));
        let better = top.is_none_or(|current| {
            window.used > current.used
                || (window.used == current.used && current.reset_at == 0 && window.reset_at != 0)
        });
        if better {
            top = Some(window);
        }
        if window.label == "5h" {
            if let Some(reset) = reset {
                if reset > now {
                    reading.reset5h = Some(reset);
                }
            }
        }
    }
    let Some(top) = top else {
        return reading;
    };
    reading.used = Some(top.used);
    if top.reset_at != 0 {
        if let Some(reset) = read_time(top.reset_at) {
            let shown = if same_local_day(reset, now) {
                format_local(reset, "HH:mm")
            } else {
                format_local(reset, "d MMM HH:mm")
            };
            parts.push(format!("resets {shown}"));
        }
    }
    parts.push(format!("as of {}", format_local(observed_at, "HH:mm")));
    reading.detail = parts.join(" · ");
    reading
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_reset_identity_validation_is_strict() {
        assert!(strict_claude_hash(&"a".repeat(64)));
        assert!(!strict_claude_hash(&"A".repeat(64)));
        assert!(!strict_claude_hash(&"g".repeat(64)));
        assert!(!strict_claude_hash("abc"));
    }

    #[test]
    fn claude_reset_status_names_round_trip() {
        for status in [
            ResetCreditStatus::Available,
            ResetCreditStatus::Stale,
            ResetCreditStatus::Unsupported,
            ResetCreditStatus::Unavailable,
        ] {
            assert_eq!(status_from_name(status_name(status)), Some(status));
        }
        assert_eq!(status_from_name("other"), None);
        for kind in [
            ResetCreditKind::Session,
            ResetCreditKind::Weekly,
            ResetCreditKind::Fable,
            ResetCreditKind::Full,
            ResetCreditKind::Unknown,
        ] {
            assert_eq!(kind_from_name(kind_name(kind)), Some(kind));
        }
    }
}
