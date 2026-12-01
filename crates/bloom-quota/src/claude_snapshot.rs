//! Claude Code status-line `rate_limits` store (`quota/claude_snapshot.go`).
//!
//! Only usage percentages, resets, observation time, and hashes are saved,
//! scoped by Claude config and session, under the app's support folder. The
//! status-line relay also falls back to the usage Claude Code caches in
//! `.claude.json` and its backups, but that cache is read, never written, and
//! never supplies banked resets.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::core_io;
use crate::model::{Reading, Window};
use crate::num::capital;
use crate::proc_win;
use crate::protocol::write_json_string;
use crate::readers::claude::{claude_sign_in, parse_claude_usage_value};
use crate::time_parse::{format_local, same_local_day};

pub const CLAUDE_SNAPSHOT_MAX_INPUT: usize = 1 << 20;
pub const CLAUDE_SNAPSHOT_MAX_FILES: usize = 128;

/// How old a status-line snapshot may be before it stops being a live fallback.
pub fn snapshot_fresh() -> Duration {
    Duration::minutes(5)
}

/// How far ahead a reset instant may be and still be believed.
pub fn reset_horizon() -> Duration {
    Duration::days(30)
}

/// `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_home() -> PathBuf {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => PathBuf::from(dir.trim()),
        _ => PathBuf::from(proc_win::home_dir()).join(".claude"),
    }
}

/// The sign-in file Claude Code keeps beside its config.
pub fn claude_credentials_path() -> PathBuf {
    claude_home().join(".credentials.json")
}

/// The absolute, lowercased config folder that scopes both Snapshots and reset
/// history. A changed `CLAUDE_CONFIG_DIR` is a different account surface.
pub fn claude_scope() -> String {
    let home = claude_home();
    let text = home.to_string_lossy().trim().to_string();
    if text.is_empty() {
        return String::new();
    }
    let path = Path::new(&text);
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    clean_path(&absolute).to_string_lossy().to_lowercase()
}

fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// `sha256` as lowercase hex, the only hash shape the caches accept.
pub fn claude_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `sha256(scope + NUL + token)`. The NUL keeps `a`+`b` from colliding with
/// `ab`+empty, so a reset record can never cross account identities.
pub fn claude_identity_for_scope(scope: &str, token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update([0u8]);
    hasher.update(token.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The reset-history identity of a `.credentials.json` body. Empty when the
/// file names no token or Claude has no config scope.
pub fn claude_credential_identity(credentials: &str) -> String {
    let sign = claude_sign_in(credentials);
    let scope = claude_scope();
    match sign.token {
        Some(token) if !scope.is_empty() => claude_identity_for_scope(&scope, &token),
        _ => String::new(),
    }
}

/// A cache identity must be exactly one lowercase `sha256` digest.
pub fn strict_claude_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
struct SnapshotWindow {
    #[serde(default)]
    used: f64,
    #[serde(default)]
    reset_at: i64,
    #[serde(default)]
    present: bool,
}

#[derive(Clone, Debug, Deserialize)]
struct Snapshot {
    #[serde(default)]
    observed_at: i64,
    #[serde(default)]
    session: String,
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    five_hour: SnapshotWindow,
    #[serde(default)]
    seven_day: SnapshotWindow,
}

#[derive(Default, Deserialize)]
struct StatusInput {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    rate_limits: Option<StatusRateLimits>,
    #[serde(default)]
    cost: Option<StatusCost>,
}

#[derive(Default, Deserialize)]
struct StatusRateLimits {
    #[serde(default)]
    five_hour: Option<StatusWindow>,
    #[serde(default)]
    seven_day: Option<StatusWindow>,
}

#[derive(Deserialize)]
struct StatusWindow {
    #[serde(default)]
    used_percentage: Option<f64>,
    #[serde(default)]
    resets_at: Option<i64>,
}

#[derive(Deserialize)]
struct StatusCost {
    #[serde(default)]
    total_api_duration_ms: Option<serde_json::Number>,
}

/// Store the two documented quota windows and a hash of their values plus
/// Claude's actual-response duration counter. Status-line callbacks also fire
/// for timer redraws, so an identical observation must keep its original time.
pub fn capture_claude_snapshot(input: &[u8], now: DateTime<Utc>) -> bool {
    if input.is_empty() || input.len() > CLAUDE_SNAPSHOT_MAX_INPUT {
        return false;
    }
    let Some(observed_at) = now.timestamp_nanos_opt().filter(|nanos| *nanos > 0) else {
        return false;
    };
    let scope = claude_scope();
    if scope.is_empty() {
        return false;
    }
    let Ok(input) = serde_json::from_slice::<StatusInput>(input) else {
        return false;
    };
    let session_id = input.session_id.unwrap_or_default();
    if session_id.trim().is_empty() {
        return false;
    }
    let limits = input.rate_limits.unwrap_or_default();
    let five_hour = snapshot_window(limits.five_hour.as_ref(), now);
    let seven_day = snapshot_window(limits.seven_day.as_ref(), now);
    if !five_hour.present && !seven_day.present {
        return false;
    }
    let duration = input
        .cost
        .and_then(|cost| cost.total_api_duration_ms)
        .map(|number| number.to_string())
        .unwrap_or_default();
    let mut snapshot = Snapshot {
        observed_at,
        session: claude_hash(&session_id),
        fingerprint: String::new(),
        five_hour,
        seven_day,
    };
    snapshot.fingerprint = claude_hash(&material_with_duration(
        &snapshot.five_hour,
        &snapshot.seven_day,
        &duration,
    ));

    let _guard = snapshot_lock();
    let scope_hash = claude_hash(&scope);
    let path = snapshot_path(&scope_hash, &snapshot.session);
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    if read_snapshot(&path).is_ok_and(|old| old.fingerprint == snapshot.fingerprint) {
        return false;
    }
    let new_session_file = std::fs::symlink_metadata(&path).is_err();
    if write_snapshot(&path, &snapshot).is_err() {
        return false;
    }
    if new_session_file {
        prune_claude_snapshots(&scope_hash);
    }
    true
}

fn snapshot_window(input: Option<&StatusWindow>, now: DateTime<Utc>) -> SnapshotWindow {
    let Some(input) = input else {
        return SnapshotWindow::default();
    };
    let (Some(used), Some(reset_at)) = (input.used_percentage, input.resets_at) else {
        return SnapshotWindow::default();
    };
    let window = SnapshotWindow {
        used,
        reset_at,
        present: true,
    };
    if !valid_snapshot_window(&window, now) {
        return SnapshotWindow::default();
    }
    window
}

fn valid_snapshot_window(window: &SnapshotWindow, now: DateTime<Utc>) -> bool {
    if !window.present || !window.used.is_finite() || !(0.0..=100.0).contains(&window.used) {
        return false;
    }
    let Some(reset) = DateTime::from_timestamp(window.reset_at, 0) else {
        return false;
    };
    window.reset_at > now.timestamp() && reset <= now + reset_horizon()
}

fn snapshot_path(scope_hash: &str, session_hash: &str) -> PathBuf {
    core_io::support_dir()
        .join("claude-snapshots")
        .join(scope_hash)
        .join(format!("{session_hash}.json"))
}

fn window_json(window: &SnapshotWindow) -> String {
    format!(
        "{{\"used\":{},\"reset_at\":{},\"present\":{}}}",
        crate::num::format_float_f(window.used),
        window.reset_at,
        window.present
    )
}

fn material_with_duration(five: &SnapshotWindow, seven: &SnapshotWindow, duration: &str) -> String {
    let mut out = String::from("{\"five_hour\":");
    out.push_str(&window_json(five));
    out.push_str(",\"seven_day\":");
    out.push_str(&window_json(seven));
    out.push_str(",\"duration\":");
    write_json_string(duration, &mut out);
    out.push('}');
    out
}

fn material_windows(five: &SnapshotWindow, seven: &SnapshotWindow) -> String {
    let mut out = String::from("{\"five_hour\":");
    out.push_str(&window_json(five));
    out.push_str(",\"seven_day\":");
    out.push_str(&window_json(seven));
    out.push('}');
    out
}

fn snapshot_bytes(snapshot: &Snapshot) -> Vec<u8> {
    let mut out = String::from("{\"observed_at\":");
    out.push_str(&snapshot.observed_at.to_string());
    out.push_str(",\"session\":");
    write_json_string(&snapshot.session, &mut out);
    out.push_str(",\"fingerprint\":");
    write_json_string(&snapshot.fingerprint, &mut out);
    out.push_str(",\"five_hour\":");
    out.push_str(&window_json(&snapshot.five_hour));
    out.push_str(",\"seven_day\":");
    out.push_str(&window_json(&snapshot.seven_day));
    out.push('}');
    out.into_bytes()
}

fn write_snapshot(path: &Path, snapshot: &Snapshot) -> std::io::Result<()> {
    core_io::write_atomic(path, &snapshot_bytes(snapshot))
}

fn read_snapshot(path: &Path) -> Result<Snapshot, String> {
    let mut file = core_io::share_open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(4096)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    let mut deserializer = serde_json::Deserializer::from_slice(&bytes);
    let snapshot = Snapshot::deserialize(&mut deserializer).map_err(|error| error.to_string())?;
    if snapshot.observed_at <= 0 || snapshot.fingerprint.is_empty() {
        return Err("invalid Claude snapshot".to_string());
    }
    Ok(snapshot)
}

fn strict_snapshot_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    stem.len() == 64 && strict_claude_hash(stem)
}

fn prune_claude_snapshots(scope_hash: &str) {
    if !strict_snapshot_name(&format!("{scope_hash}.json")) {
        return;
    }
    let Some(support) = std::path::absolute(core_io::support_dir()).ok() else {
        return;
    };
    let cache_root = support.join("claude-snapshots");
    let dir = cache_root.join(scope_hash);
    let Ok(resolved) = std::path::absolute(&dir) else {
        return;
    };
    if resolved != dir || resolved.parent() != Some(cache_root.as_path()) {
        return;
    }
    for path in [&support, &cache_root, &resolved] {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            _ => return,
        }
    }
    let Ok(entries) = std::fs::read_dir(&resolved) else {
        return;
    };
    let mut files: Vec<(i64, std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !strict_snapshot_name(&name) {
            continue;
        }
        let path = resolved.join(&name);
        if path.parent() != Some(resolved.as_path()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let mut at = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|age| age.as_nanos() as i64)
            .unwrap_or(0);
        if let Ok(snapshot) = read_snapshot(&path) {
            at = snapshot.observed_at;
        }
        files.push((at, modified, name, path));
    }
    if files.len() <= CLAUDE_SNAPSHOT_MAX_FILES {
        return;
    }
    files.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for (_, _, _, path) in files.iter().take(files.len() - CLAUDE_SNAPSHOT_MAX_FILES) {
        match std::fs::symlink_metadata(path) {
            Ok(meta)
                if meta.is_file()
                    && !meta.file_type().is_symlink()
                    && path.parent() == Some(resolved.as_path()) =>
            {
                let _ = std::fs::remove_file(path);
            }
            _ => {}
        }
    }
}

fn snapshot_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

/// Entries sorted newest file time first, as Go's `ReadDir` order is replaced
/// by an explicit modification-time ranking.
fn snapshot_entries(dir: &Path) -> Vec<(PathBuf, String, std::time::SystemTime)> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(PathBuf, String, std::time::SystemTime)> = read_dir
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (entry.path(), name, modified)
        })
        .collect();
    entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
    entries
}

fn newest_snapshot(now: DateTime<Utc>, fresh_only: bool) -> Option<Snapshot> {
    let scope = claude_scope();
    if scope.is_empty() {
        return None;
    }
    let _guard = snapshot_lock();
    let dir = core_io::support_dir()
        .join("claude-snapshots")
        .join(claude_hash(&scope));
    let entries = snapshot_entries(&dir);
    let mut newest: Option<Snapshot> = None;
    for (path, name, _) in entries.into_iter().take(CLAUDE_SNAPSHOT_MAX_FILES) {
        if !name.ends_with(".json") {
            continue;
        }
        let Ok(mut snapshot) = read_snapshot(&path) else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if snapshot.session != stem {
            continue;
        }
        if fresh_only {
            if !valid_snapshot_window(&snapshot.five_hour, now) {
                snapshot.five_hour = SnapshotWindow::default();
            }
            if !valid_snapshot_window(&snapshot.seven_day, now) {
                snapshot.seven_day = SnapshotWindow::default();
            }
        } else {
            snapshot.five_hour = fallback_snapshot_window(snapshot.five_hour, now);
            snapshot.seven_day = fallback_snapshot_window(snapshot.seven_day, now);
        }
        if !snapshot.five_hour.present && !snapshot.seven_day.present {
            continue;
        }
        let Some(at) = DateTime::from_timestamp(
            snapshot.observed_at.div_euclid(1_000_000_000),
            (snapshot.observed_at.rem_euclid(1_000_000_000)) as u32,
        ) else {
            continue;
        };
        if at > now + Duration::seconds(30) {
            continue;
        }
        if fresh_only && now - at > snapshot_fresh() {
            continue;
        }
        if newest
            .as_ref()
            .is_none_or(|current| snapshot.observed_at > current.observed_at)
        {
            newest = Some(snapshot);
        }
    }
    newest
}

fn fallback_snapshot_window(window: SnapshotWindow, now: DateTime<Utc>) -> SnapshotWindow {
    if !window.present
        || !window.used.is_finite()
        || !(0.0..=100.0).contains(&window.used)
        || window.reset_at < 0
    {
        return SnapshotWindow::default();
    }
    if window.reset_at > 0 {
        let Some(reset) = DateTime::from_timestamp(window.reset_at, 0) else {
            return SnapshotWindow::default();
        };
        if reset > now + reset_horizon() {
            return SnapshotWindow::default();
        }
        if window.reset_at <= now.timestamp() {
            return SnapshotWindow {
                used: 0.0,
                reset_at: 0,
                present: true,
            };
        }
    }
    window
}

fn snapshot_reading_from(
    snapshot: &Snapshot,
    now: DateTime<Utc>,
    plan: Option<&str>,
    tie_prefers_reset: bool,
) -> Option<Reading> {
    struct Win {
        used: f64,
        label: &'static str,
        reset: i64,
    }
    let mut wins = Vec::with_capacity(2);
    if snapshot.five_hour.present {
        wins.push(Win {
            used: snapshot.five_hour.used,
            label: "5h",
            reset: snapshot.five_hour.reset_at,
        });
    }
    if snapshot.seven_day.present {
        wins.push(Win {
            used: snapshot.seven_day.used,
            label: "week",
            reset: snapshot.seven_day.reset_at,
        });
    }
    if wins.is_empty() {
        return None;
    }
    let mut top = 0usize;
    for index in 1..wins.len() {
        let better = wins[index].used > wins[top].used
            || (tie_prefers_reset
                && wins[index].used == wins[top].used
                && wins[top].reset == 0
                && wins[index].reset > 0);
        if better {
            top = index;
        }
    }
    let parts: Vec<String> = wins
        .iter()
        .map(|window| format!("{} {}%", window.label, crate::num::custom(window.used, 0)))
        .collect();
    let observed_at = DateTime::from_timestamp(
        snapshot.observed_at.div_euclid(1_000_000_000),
        snapshot.observed_at.rem_euclid(1_000_000_000) as u32,
    )?;
    let plan_text = plan
        .filter(|plan| !plan.is_empty())
        .map(|plan| format!("{} · ", capital(plan)))
        .unwrap_or_default();
    let mut detail =
        plan_text + &parts.join(" · ") + " · as of " + &format_local(observed_at, "HH:mm");
    if wins[top].reset > 0 {
        if let Some(reset) = DateTime::from_timestamp(wins[top].reset, 0) {
            let shown = if same_local_day(reset, now) {
                format_local(reset, "HH:mm")
            } else {
                format_local(reset, "d MMM HH:mm")
            };
            detail.push_str(" · resets ");
            detail.push_str(&shown);
        }
    }
    let used = wins[top].used;
    let mut reading = Reading::new(used, detail);
    reading.observed_at = Some(observed_at);
    if let Some(plan) = plan.filter(|plan| !plan.is_empty()) {
        reading.plan = capital(plan);
    }
    for window in &wins {
        reading.windows.push(Window {
            label: window.label.to_string(),
            used: window.used,
        });
        let reset = (window.reset > 0)
            .then(|| DateTime::from_timestamp(window.reset, 0))
            .flatten();
        reading
            .details
            .push(Reading::percent_detail(window.label, window.used, reset));
    }
    if snapshot.five_hour.present && snapshot.five_hour.reset_at > 0 {
        if let Some(reset) = DateTime::from_timestamp(snapshot.five_hour.reset_at, 0) {
            if reset > now {
                reading.reset5h = Some(reset);
            }
        }
    }
    Some(reading)
}

/// The freshest status-line snapshot, at most five minutes old.
pub fn claude_snapshot_reading(now: DateTime<Utc>) -> Option<Reading> {
    let snapshot = newest_snapshot(now, true)?;
    snapshot_reading_from(&snapshot, now, None, false)
}

fn claude_fallback_snapshot_reading(now: DateTime<Utc>) -> Option<Reading> {
    let snapshot = newest_snapshot(now, false)?;
    let plan = claude_local_plan();
    snapshot_reading_from(&snapshot, now, Some(&plan), true)
}

/// Persist a successful OAuth usage reading under the reserved `oauth-usage`
/// session, so rate limits and expired tokens still have the latest account
/// reading on disk.
pub fn record_claude_reading_snapshot(reading: &Reading, now: DateTime<Utc>) -> bool {
    if !reading.ok() {
        return false;
    }
    let Some(observed_at) = now.timestamp_nanos_opt().filter(|nanos| *nanos > 0) else {
        return false;
    };
    let scope = claude_scope();
    if scope.is_empty() {
        return false;
    }
    let mut snapshot = Snapshot {
        observed_at,
        session: claude_hash("oauth-usage"),
        fingerprint: String::new(),
        five_hour: SnapshotWindow::default(),
        seven_day: SnapshotWindow::default(),
    };
    for (index, window) in reading.windows.iter().enumerate() {
        let reset_at = reading
            .details
            .get(index)
            .and_then(|detail| detail.reset_at)
            .map(|reset| reset.timestamp())
            .unwrap_or(0);
        let stored = SnapshotWindow {
            used: window.used,
            reset_at,
            present: true,
        };
        match window.label.to_lowercase().as_str() {
            "5h" => snapshot.five_hour = stored,
            "week" => snapshot.seven_day = stored,
            _ => {}
        }
    }
    if !snapshot.five_hour.present && !snapshot.seven_day.present {
        return false;
    }
    snapshot.fingerprint = claude_hash(&material_windows(&snapshot.five_hour, &snapshot.seven_day));

    let _guard = snapshot_lock();
    let scope_hash = claude_hash(&scope);
    let path = snapshot_path(&scope_hash, &snapshot.session);
    let Some(parent) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let new_session_file = std::fs::symlink_metadata(&path).is_err();
    if write_snapshot(&path, &snapshot).is_err() {
        return false;
    }
    if new_session_file {
        prune_claude_snapshots(&scope_hash);
    }
    true
}

#[derive(Clone, Debug, Default, Deserialize)]
pub(crate) struct ClaudeConfigCache {
    #[serde(default, rename = "oauthAccount")]
    pub(crate) oauth_account: Option<ClaudeOAuthAccount>,
    #[serde(default, rename = "cachedUsageUtilization")]
    pub(crate) cached_usage_utilization: Option<ClaudeCachedUsage>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ClaudeOAuthAccount {
    #[serde(default, rename = "accountUuid")]
    pub(crate) account_uuid: String,
    #[serde(default, rename = "organizationType")]
    pub(crate) organization_type: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ClaudeCachedUsage {
    #[serde(default, rename = "fetchedAtMs")]
    pub(crate) fetched_at_ms: i64,
    #[serde(default, rename = "accountUuid")]
    pub(crate) account_uuid: String,
    #[serde(default)]
    pub(crate) utilization: Option<Value>,
}

pub(crate) fn read_claude_config(path: &Path) -> Option<ClaudeConfigCache> {
    let bytes = core_io::share_read_file(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// `claude_pro` → `pro`; only the four plan names are recognised.
pub fn normalize_claude_org_type(org_type: &str) -> String {
    let lowered = org_type.trim().to_lowercase();
    let name = lowered.strip_prefix("claude_").unwrap_or(&lowered);
    match name {
        "pro" | "max" | "team" | "enterprise" => name.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn from_unix_ms(ms: i64) -> Option<DateTime<Utc>> {
    const MIN_MS: i64 = -62_135_596_800_000;
    const MAX_MS: i64 = 253_402_300_799_999;
    if !(MIN_MS..=MAX_MS).contains(&ms) {
        return None;
    }
    DateTime::from_timestamp_millis(ms)
}

fn claude_credentials_plan(home: &Path) -> String {
    let Ok(bytes) = core_io::share_read_file(&home.join(".credentials.json")) else {
        return String::new();
    };
    let sign = claude_sign_in(&core_io::text_of(&bytes));
    sign.plan
        .map(|plan| plan.trim().to_string())
        .filter(|plan| !plan.is_empty())
        .unwrap_or_default()
}

/// Every config Claude Code may have written its account cache to, newest
/// backups last. The home config appears only when `CLAUDE_CONFIG_DIR` is unset.
pub fn claude_config_paths() -> Vec<PathBuf> {
    let home = claude_home();
    if home.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |path: PathBuf| {
        let clean = clean_path(&path);
        if clean.as_os_str().is_empty() {
            return;
        }
        if seen.insert(clean.to_string_lossy().into_owned()) {
            paths.push(clean);
        }
    };
    let config_dir_set = std::env::var("CLAUDE_CONFIG_DIR")
        .map(|dir| !dir.trim().is_empty())
        .unwrap_or(false);
    if !config_dir_set {
        let user_home = proc_win::home_dir();
        if !user_home.trim().is_empty() {
            add(PathBuf::from(user_home).join(".claude.json"));
        }
    }
    add(home.join(".claude.json"));
    add(home.join(".config.json"));
    let backup_dir = home.join("backups");
    if let Ok(entries) = std::fs::read_dir(&backup_dir) {
        let mut backups: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| {
                !entry.path().is_dir()
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".claude.json.backup.")
            })
            .map(|entry| entry.path())
            .collect();
        backups.sort_by(|a, b| b.cmp(a));
        for backup in backups.into_iter().take(8) {
            add(backup);
        }
    }
    paths
}

pub fn claude_local_plan() -> String {
    let home = claude_home();
    let from_credentials = claude_credentials_plan(&home);
    if !from_credentials.is_empty() {
        return from_credentials;
    }
    for path in claude_config_paths() {
        let Some(config) = read_claude_config(&path) else {
            continue;
        };
        if let Some(account) = config.oauth_account {
            let plan = normalize_claude_org_type(&account.organization_type);
            if !plan.is_empty() {
                return plan;
            }
        }
    }
    String::new()
}

/// The newest reading from `.claude.json` and its backups. A cache that names a
/// different account than the config that holds it is refused, and the Fable
/// row appears only for a fresh cache bound to the signed-in account.
pub fn claude_config_cached_reading(now: DateTime<Utc>) -> Option<Reading> {
    let paths = claude_config_paths();
    if paths.is_empty() {
        return None;
    }
    let credential_plan = claude_credentials_plan(&claude_home());
    let mut best: Option<Reading> = None;
    for path in paths {
        let Some(config) = read_claude_config(&path) else {
            continue;
        };
        let Some(cache) = config.cached_usage_utilization else {
            continue;
        };
        let Some(utilization) = cache.utilization else {
            continue;
        };
        if cache.fetched_at_ms <= 0 || utilization.is_null() {
            continue;
        }
        let config_account = config.oauth_account.as_ref();
        let config_uuid = config_account
            .map(|account| account.account_uuid.as_str())
            .unwrap_or_default();
        let account_matched = !config_uuid.is_empty()
            && !cache.account_uuid.is_empty()
            && config_uuid == cache.account_uuid;
        if !config_uuid.is_empty()
            && !cache.account_uuid.is_empty()
            && config_uuid != cache.account_uuid
        {
            continue;
        }
        let Some(observed_at) = from_unix_ms(cache.fetched_at_ms) else {
            continue;
        };
        if observed_at > now + Duration::seconds(30) {
            continue;
        }
        let mut plan = credential_plan.clone();
        if plan.is_empty() {
            if let Some(account) = config_account {
                plan = normalize_claude_org_type(&account.organization_type);
            }
        }
        let plan = (!plan.is_empty()).then_some(plan.as_str());
        let include_fable =
            account_matched && observed_at <= now && now - observed_at <= snapshot_fresh();
        let mut reading = parse_claude_usage_value(&utilization, plan, now, include_fable);
        if !reading.ok() {
            continue;
        }
        reading.observed_at = Some(observed_at);
        if best
            .as_ref()
            .is_none_or(|current| reading.observed_at > current.observed_at)
        {
            best = Some(reading);
        }
    }
    best
}

/// The freshest local reading when the authenticated request fails: status-line
/// or OAuth snapshots first, then Claude Code's own cache.
pub fn claude_cached_reading(now: DateTime<Utc>) -> Option<Reading> {
    let snapshot = claude_fallback_snapshot_reading(now);
    let config = claude_config_cached_reading(now);
    match (snapshot, config) {
        (Some(snapshot), Some(config)) => {
            if config.observed_at > snapshot.observed_at {
                Some(config)
            } else {
                Some(snapshot)
            }
        }
        (Some(snapshot), None) => Some(snapshot),
        (None, config) => config,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_hash_is_sha256_hex() {
        assert_eq!(
            claude_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert!(strict_claude_hash(&claude_hash("claude")));
        assert!(!strict_claude_hash(&claude_hash("claude").to_uppercase()));
        assert!(!strict_claude_hash("abc"));
    }

    #[test]
    fn claude_org_type_normalizes_only_plan_names() {
        assert_eq!(normalize_claude_org_type("CLAUDE_Pro "), "pro");
        assert_eq!(normalize_claude_org_type("max"), "max");
        assert_eq!(normalize_claude_org_type("team"), "team");
        assert_eq!(normalize_claude_org_type("enterprise"), "enterprise");
        assert_eq!(normalize_claude_org_type("claude_free"), "");
        assert_eq!(normalize_claude_org_type(""), "");
    }
}
