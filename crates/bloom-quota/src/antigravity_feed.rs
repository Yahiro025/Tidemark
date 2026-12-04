//! Antigravity status-line feed (ADR 0001): `--antigravity-statusline` relays
//! agy's own quota buckets to Bloom, and `--install-antigravity-feed` wires
//! that relay into agy's settings.
//!
//! Discovered schema (read-only: agy 1.5.22 Go binary strings plus the live
//! `/usage` answer on this machine; nothing was written to agy settings):
//! - `types.StatusLineData` carries quota under `quota` / `quotas`
//!   (`json:"quota,omitempty"`, `json:"quotas,omitempty"`), refreshed every
//!   60 s by `quota_manager.go` (`store.BuildStatusLineData`).
//! - `types.StatusLineQuotaBucket` carries one bucket: `RemainingFraction
//!   json:"remaining_fraction,omitempty"` (0..1), `reset_time
//!   json:"reset_time,omitempty"` (RFC 3339), plus id/label/model/window
//!   fields. `StackWithDefault json:"stack_with_default,omitempty"` sits on
//!   the settings side, not in a bucket.
//! - `~/.gemini/antigravity-cli/settings.json` `statusLine` is
//!   `{type, command, enabled, stack_with_default}`; this machine shows
//!   `{"type":"","command":"","enabled":true}`. `type: "command"` runs
//!   `command`; `stack_with_default: true` (per the agy changelog) renders
//!   the default line stacked above custom output.
//! - The `/usage` reader (`readers/antigravity.rs`) parses the same bucket
//!   shape from `command.data.groups[].buckets[]` (`id`, `name`, `window`,
//!   `remaining_fraction`, `reset_time`). The extractor below accepts that
//!   envelope as well as bare `StatusLineData` quota maps/lists, tolerating
//!   `label` for `name` and `model`/`group` for the group, and the push
//!   reuses the `/usage` bucket-to-reading builder so both rows match.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::core_io;
use crate::model::Reading;
use crate::readers::antigravity::{antigravity_reading, Bucket};
use crate::time_parse::parse_time;

/// Signalled by the relay after it writes a snapshot.
pub const ANTIGRAVITY_SNAPSHOT_EVENT: &str = "Local\\BloomAntigravitySnapshotUpdated";

/// Stdin bound, mirroring the Claude relay: oversize input is dropped unread.
pub const ANTIGRAVITY_STATUSLINE_MAX_INPUT: usize = 1 << 20;
/// Settings and snapshot bound, mirroring the Claude installer.
pub const ANTIGRAVITY_STATUSLINE_MAX_SETTINGS: u64 = 1 << 20;
/// Snapshot filename under the support dir. One agy config home exists, so one
/// snapshot file covers every session.
pub const ANTIGRAVITY_SNAPSHOT_NAME: &str = "antigravity-snapshot.json";
/// Snapshot backup filename prefix under the support dir.
pub const ANTIGRAVITY_STATUSLINE_BACKUP_NAME: &str = "antigravity-statusline.json";

/// `%USERPROFILE%\.gemini\antigravity-cli`, where agy keeps `settings.json`.
pub fn antigravity_home() -> PathBuf {
    PathBuf::from(crate::proc_win::home_dir())
        .join(".gemini")
        .join("antigravity-cli")
}

fn snapshot_path(support_dir: &Path) -> PathBuf {
    support_dir.join(ANTIGRAVITY_SNAPSHOT_NAME)
}

/// `antigravity-statusline.json-<sha256(scope)>`, scoped to the settings folder.
pub fn antigravity_statusline_backup_path(config_dir: &Path, support_dir: &Path) -> PathBuf {
    let scope = std::path::absolute(config_dir)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| config_dir.to_string_lossy().into_owned());
    let scope = scope.to_lowercase();
    support_dir.join(format!(
        "{ANTIGRAVITY_STATUSLINE_BACKUP_NAME}-{}",
        hex(&Sha256::digest(scope.as_bytes()))
    ))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One quota bucket as saved: labels, used percent and reset only, never the
/// raw status-line stdin around them.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct SnapshotBucket {
    #[serde(default)]
    group: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    window: String,
    #[serde(default)]
    used: f64,
    #[serde(default)]
    reset_at: Option<i64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Snapshot {
    observed_at: i64,
    fingerprint: String,
    #[serde(default)]
    buckets: Vec<SnapshotBucket>,
}

fn non_empty(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// A status-line object is a quota bucket when it carries a 0..1 remaining
/// fraction and is not disabled, mirroring the `/usage` bucket filter.
fn bucket_fraction(map: &Map<String, Value>) -> Option<f64> {
    if map.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let fraction = map.get("remaining_fraction")?.as_f64()?;
    if fraction.is_finite() && (0.0..=1.0).contains(&fraction) {
        Some(fraction)
    } else {
        None
    }
}

fn push_bucket(
    map: &Map<String, Value>,
    group: &str,
    fraction: f64,
    out: &mut Vec<SnapshotBucket>,
) {
    let id = non_empty(map.get("id")).unwrap_or_default();
    let name = non_empty(map.get("name"))
        .or_else(|| non_empty(map.get("label")))
        .unwrap_or_default();
    if id.is_empty() && name.is_empty() && group.trim().is_empty() {
        return;
    }
    let resolved = if group.trim().is_empty() {
        non_empty(map.get("group"))
            .or_else(|| non_empty(map.get("model")))
            .unwrap_or("Antigravity")
    } else {
        group.trim()
    };
    let window = non_empty(map.get("window")).unwrap_or_default();
    let reset = map
        .get("reset_time")
        .or_else(|| map.get("quota_reset_time"))
        .and_then(Value::as_str)
        .and_then(parse_time);
    out.push(SnapshotBucket {
        group: resolved.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        window: window.to_string(),
        used: (1.0 - fraction) * 100.0,
        reset_at: reset.map(|reset| reset.timestamp()),
    });
}

/// Container keys that may nest quota buckets: the `/usage` envelope
/// (`command`/`data`/`groups`/`buckets`) and bare `StatusLineData` quota
/// maps/lists (`quota`/`quotas`/`quota_buckets`).
const CONTAINERS: [&str; 7] = [
    "groups",
    "buckets",
    "quota",
    "quotas",
    "quota_buckets",
    "data",
    "command",
];

fn collect_buckets(value: &Value, group: &str, out: &mut Vec<SnapshotBucket>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_buckets(item, group, out);
            }
        }
        Value::Object(map) => {
            if let Some(fraction) = bucket_fraction(map) {
                push_bucket(map, group, fraction, out);
                return;
            }
            // A named group of buckets lends its name to its children.
            let mut child = group.to_string();
            let nests = ["buckets", "quota", "quotas", "quota_buckets", "groups"]
                .iter()
                .any(|key| map.contains_key(*key));
            if nests {
                if let Some(name) = non_empty(map.get("name")) {
                    child = name.to_string();
                }
            }
            let mut known = false;
            for key in CONTAINERS {
                if let Some(next) = map.get(key) {
                    known = true;
                    collect_buckets(next, &child, out);
                }
            }
            if !known {
                for next in map.values() {
                    collect_buckets(next, &child, out);
                }
            }
        }
        _ => {}
    }
}

fn extract_buckets(input: &[u8]) -> Vec<SnapshotBucket> {
    let Ok(value) = serde_json::from_slice::<Value>(input) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_buckets(&value, "", &mut out);
    // One bucket object appears once in its payload; drop exact doubles so a
    // repeated envelope cannot stack the same window twice.
    let mut seen = HashSet::new();
    out.retain(|bucket| {
        seen.insert((
            bucket.group.clone(),
            bucket.id.clone(),
            bucket.name.clone(),
            bucket.window.clone(),
            bucket.used.to_bits(),
            bucket.reset_at,
        ))
    });
    // Payload order is kept, so the push matches a `/usage` parse bucket for
    // bucket.
    out
}

/// Hash of the quota facts in payload order, so timer-redraw callbacks
/// repeating the same observation keep its original time.
fn fingerprint(buckets: &[SnapshotBucket]) -> String {
    let mut hash = Sha256::new();
    for bucket in buckets {
        hash.update(bucket.group.as_bytes());
        hash.update([0]);
        hash.update(bucket.id.as_bytes());
        hash.update([0]);
        hash.update(bucket.name.as_bytes());
        hash.update([0]);
        hash.update(bucket.window.as_bytes());
        hash.update([0]);
        hash.update(bucket.used.to_bits().to_le_bytes());
        hash.update([0]);
        hash.update(bucket.reset_at.unwrap_or(i64::MIN).to_le_bytes());
        hash.update([0]);
    }
    hex(&hash.finalize())
}

fn read_snapshot(path: &Path) -> Result<Snapshot, String> {
    let bytes =
        crate::hooks_statusline::read_bounded_file(path, ANTIGRAVITY_STATUSLINE_MAX_SETTINGS)
            .map_err(|error| error.to_string())?;
    let snapshot = serde_json::from_slice::<Snapshot>(&bytes).map_err(|error| error.to_string())?;
    if snapshot.observed_at <= 0 || snapshot.fingerprint.is_empty() || snapshot.buckets.is_empty() {
        return Err("invalid Antigravity snapshot".to_string());
    }
    Ok(snapshot)
}

/// Store only the quota buckets; an identical observation keeps its original
/// time. False means nothing was written.
pub fn capture_antigravity_snapshot(input: &[u8], now: DateTime<Utc>) -> bool {
    capture_antigravity_snapshot_at(input, core_io::support_dir(), now)
}

/// The same capture against an explicit support dir, so tests never touch the
/// real app data folder.
pub fn capture_antigravity_snapshot_at(
    input: &[u8],
    support_dir: &Path,
    now: DateTime<Utc>,
) -> bool {
    if input.is_empty() || input.len() > ANTIGRAVITY_STATUSLINE_MAX_INPUT {
        return false;
    }
    let Some(observed_at) = now.timestamp_nanos_opt().filter(|nanos| *nanos > 0) else {
        return false;
    };
    let buckets = extract_buckets(input);
    if buckets.is_empty() {
        return false;
    }
    let snapshot = Snapshot {
        observed_at,
        fingerprint: fingerprint(&buckets),
        buckets,
    };
    let path = snapshot_path(support_dir);
    if let Ok(old) = read_snapshot(&path) {
        if old.fingerprint == snapshot.fingerprint {
            return false;
        }
    }
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let Ok(bytes) = serde_json::to_vec(&snapshot) else {
        return false;
    };
    core_io::write_atomic(&path, &bytes).is_ok()
}

/// The newest fresh relayed snapshot as a push: the `/usage` shaping with the
/// snapshot's own observation time. No process, no HTTP.
pub fn antigravity_statusline_push(now: DateTime<Utc>) -> Option<Reading> {
    antigravity_snapshot_reading_at(core_io::support_dir(), now)
}

/// The same push against an explicit support dir, so tests never touch the
/// real app data folder.
pub fn antigravity_snapshot_reading_at(support_dir: &Path, now: DateTime<Utc>) -> Option<Reading> {
    let snapshot = read_snapshot(&snapshot_path(support_dir)).ok()?;
    let observed_at = DateTime::from_timestamp(
        snapshot.observed_at.div_euclid(1_000_000_000),
        snapshot.observed_at.rem_euclid(1_000_000_000) as u32,
    )?;
    if observed_at > now + chrono::Duration::seconds(30) {
        return None;
    }
    if now - observed_at > chrono::Duration::minutes(5) {
        return None;
    }
    let mut buckets = Vec::with_capacity(snapshot.buckets.len());
    for saved in &snapshot.buckets {
        if !saved.used.is_finite() || !(0.0..=100.0).contains(&saved.used) {
            continue;
        }
        buckets.push(Bucket {
            group: saved.group.clone(),
            id: saved.id.clone(),
            name: saved.name.clone(),
            window: saved.window.clone(),
            used: saved.used,
            reset: saved
                .reset_at
                .and_then(|secs| DateTime::from_timestamp(secs, 0)),
        });
    }
    if buckets.is_empty() {
        return None;
    }
    let mut reading = antigravity_reading(&buckets, now);
    if !reading.ok() {
        return None;
    }
    // The reading keeps the snapshot's observation time, never the poll time.
    reading.observed_at = Some(observed_at);
    Some(reading)
}

/// `--antigravity-statusline`: snapshot agy's quota, signal Bloom, then relay
/// the user's renderer. Always exits 0; never persists raw stdin.
pub fn run_antigravity_statusline() -> i32 {
    let mut input = Vec::new();
    let read = std::io::stdin()
        .lock()
        .take((ANTIGRAVITY_STATUSLINE_MAX_INPUT + 1) as u64)
        .read_to_end(&mut input);
    if read.is_err() || input.len() > ANTIGRAVITY_STATUSLINE_MAX_INPUT {
        return 0;
    }
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    run_antigravity_statusline_at(
        &input,
        &antigravity_home(),
        core_io::support_dir(),
        Utc::now(),
        &mut stdout,
        &mut stderr,
    )
}

/// The same relay against explicit dirs and streams, so tests call the library
/// instead of spawning the binary.
pub fn run_antigravity_statusline_at(
    input: &[u8],
    config_dir: &Path,
    support_dir: &Path,
    now: DateTime<Utc>,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> i32 {
    if input.len() > ANTIGRAVITY_STATUSLINE_MAX_INPUT {
        return 0;
    }
    capture_antigravity_snapshot_at(input, support_dir, now);
    // Wake a running Bloom now; with no Bloom the open fails in under a
    // millisecond and the status line is unaffected.
    signal_antigravity_snapshot_event();
    let command = original_antigravity_statusline(config_dir, support_dir);
    if !command.is_empty() {
        let _ = crate::hooks_statusline::run_statusline_command(
            command.as_str(),
            input,
            stdout,
            stderr,
        );
    }
    0
}

/// Signals the shipping wake event. Never fails the caller.
pub fn signal_antigravity_snapshot_event() -> bool {
    crate::local_watch::signal_named_event(ANTIGRAVITY_SNAPSHOT_EVENT)
}

/// Whether a command is Agent Quota's own status-line bridge, by flag plus the
/// executable's name or absolute path.
pub fn is_antigravity_statusline_bridge(command: &str, expected_exe: &Path) -> bool {
    let expected = std::path::absolute(expected_exe).unwrap_or_else(|_| expected_exe.to_path_buf());
    let mut has_flag = false;
    let mut has_exe = false;
    for token in crate::hooks_statusline::command_tokens(command) {
        if token == "--antigravity-statusline" {
            has_flag = true;
        }
        let base = token
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(token.as_str())
            .to_lowercase();
        if base == "agentquota.exe" || base == "agent-quota.exe" {
            has_exe = true;
        }
        if let Ok(candidate) = std::path::absolute(Path::new(&token)) {
            if candidate
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.to_string_lossy())
            {
                has_exe = true;
            }
        }
    }
    has_flag && has_exe
}

/// `"C:/path/agentquota.exe" --antigravity-statusline` for Git Bash, or
/// PowerShell's call operator form.
pub fn antigravity_bridge_command(exe: &Path, has_git_bash: bool) -> String {
    let quoted = format!("\"{}\"", exe.to_string_lossy().replace('\\', "/"));
    if has_git_bash {
        format!("{quoted} --antigravity-statusline")
    } else {
        format!("& {quoted} --antigravity-statusline")
    }
}

fn read_antigravity_settings(
    path: &Path,
    missing_is_empty: bool,
) -> Result<BTreeMap<String, Value>, String> {
    let bytes =
        match crate::hooks_statusline::read_bounded_file(path, ANTIGRAVITY_STATUSLINE_MAX_SETTINGS)
        {
            Ok(bytes) => bytes,
            Err(error) if missing_is_empty && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new())
            }
            Err(_) => return Err("could not read Antigravity settings".to_string()),
        };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| "invalid Antigravity settings".to_string())?;
    let Value::Object(map) = value else {
        return Err("invalid Antigravity settings".to_string());
    };
    Ok(map.into_iter().collect())
}

/// The user's renderer when Agent Quota currently owns `statusLine`; empty
/// when there is none or it cannot be recovered.
pub fn original_antigravity_statusline(config_dir: &Path, support_dir: &Path) -> String {
    let Ok(root) = read_antigravity_settings(&config_dir.join("settings.json"), false) else {
        return String::new();
    };
    let current = root
        .get("statusLine")
        .and_then(|status| status.get("command"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let exe = std::env::current_exe().unwrap_or_default();
    if !is_antigravity_statusline_bridge(current, &exe) {
        return current.to_string();
    }
    let Ok(bytes) = crate::hooks_statusline::read_bounded_file(
        &antigravity_statusline_backup_path(config_dir, support_dir),
        ANTIGRAVITY_STATUSLINE_MAX_SETTINGS,
    ) else {
        return String::new();
    };
    let Ok(backup) = serde_json::from_slice::<StatuslineBackup>(&bytes) else {
        return String::new();
    };
    if !backup.present {
        return String::new();
    }
    let Ok(scope) = std::path::absolute(config_dir) else {
        return String::new();
    };
    if !scope.to_string_lossy().eq_ignore_ascii_case(&backup.scope) {
        return String::new();
    }
    backup
        .status_line
        .and_then(|status| {
            status
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct StatuslineBackup {
    scope: String,
    present: bool,
    #[serde(rename = "statusLine", skip_serializing_if = "Option::is_none")]
    status_line: Option<Value>,
}

/// `--install-antigravity-feed`: connect agy's statusLine to Agent Quota.
pub fn install_antigravity_feed() -> i32 {
    let result = std::env::current_exe()
        .map_err(|error| format!("could not resolve Agent Quota executable: {error}"))
        .and_then(|exe| {
            install_antigravity_feed_at(&antigravity_home(), core_io::support_dir(), &exe)
        });
    match result {
        Ok(()) => 0,
        Err(_) => {
            eprintln!("Could not connect Antigravity to Agent Quota.");
            1
        }
    }
}

/// Install the relay and save only the previous `statusLine` object.
pub fn install_antigravity_feed_at(
    config_dir: &Path,
    support_dir: &Path,
    exe: &Path,
) -> Result<(), String> {
    let settings_path = config_dir.join("settings.json");
    let mut root = read_antigravity_settings(&settings_path, true)?;
    let status = root.get("statusLine").cloned();
    let has_status = status.is_some();
    let mut status_fields: Option<Map<String, Value>> = None;
    if let Some(status) = &status {
        let fields = status
            .as_object()
            .cloned()
            .ok_or_else(|| "unexpected statusLine setting".to_string())?;
        if let Some(kind) = fields.get("type") {
            // agy ships `"type": ""` beside an empty command; only that empty
            // default or a command renderer can host the relay.
            if !matches!(kind.as_str(), Some("") | Some("command")) {
                return Err("unexpected statusLine type".to_string());
            }
        }
        if let Some(command) = fields.get("command") {
            let command = command
                .as_str()
                .ok_or_else(|| "unexpected statusLine command".to_string())?;
            if is_antigravity_statusline_bridge(command, exe) {
                return Ok(());
            }
        }
        status_fields = Some(fields);
    }

    let scope = std::path::absolute(config_dir)
        .map_err(|_| "could not resolve Antigravity config scope".to_string())?;
    let backup = StatuslineBackup {
        scope: scope.to_string_lossy().into_owned(),
        present: has_status,
        status_line: status.clone(),
    };
    let encoded = serde_json::to_vec(&backup)
        .map_err(|_| "could not save existing Antigravity statusLine".to_string())?;
    core_io::write_atomic(
        &antigravity_statusline_backup_path(config_dir, support_dir),
        &encoded,
    )
    .map_err(|_| "could not save existing Antigravity statusLine".to_string())?;

    let absolute_exe = std::path::absolute(exe)
        .map_err(|_| "could not resolve Agent Quota executable".to_string())?;
    let command = antigravity_bridge_command(
        &absolute_exe,
        crate::hooks_statusline::claude_git_bash_path().is_some(),
    );
    let mut fields = status_fields.unwrap_or_default();
    fields.insert("type".to_string(), Value::String("command".to_string()));
    fields.insert("command".to_string(), Value::String(command));
    fields.insert("enabled".to_string(), Value::Bool(true));
    fields.insert("stack_with_default".to_string(), Value::Bool(true));
    root.insert("statusLine".to_string(), Value::Object(fields));
    crate::hooks_statusline::write_sorted_settings(&settings_path, &root)
        .map_err(|_| "could not update Antigravity settings".to_string())
}
