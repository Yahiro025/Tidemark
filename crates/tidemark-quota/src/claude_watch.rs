//! Active `.claude.json` watch for Claude Code's account-bound usage cache
//! (`quota/claude_watch.go`), and the status-line push.
//!
//! The watcher polls the active config and the sign-in file by stat only, reads
//! the config when either changes, and pushes a reading only when the cache is
//! fresh and bound to the signed-in account. Backups are never read, and a push
//! moves only Claude: it never starts a provider read or touches another agent.
//! The local watch ([`crate::local_watch`]) runs both on its one thread.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::claude_reset_cache::claude_reset_history;
use crate::claude_snapshot::{
    claude_credential_identity, claude_credentials_path, claude_snapshot_reading, from_unix_ms,
    normalize_claude_org_type, snapshot_fresh,
};
use crate::core_io;
use crate::model::{Reading, ResetCreditStatus, ResetCredits};
use crate::readers::claude::{
    carry_fable, claude_sign_in, parse_claude_usage_value, with_claude_reset,
};
use crate::roster::CLAUDE;
use crate::schedule::Poller;

/// Re-reads of a config that is still being written: four ticks, about 2 s.
pub const CLAUDE_CONFIG_RETRIES: u32 = 4;

/// One config read is capped at 8 MiB; the config on this machine is about 200 KB.
pub const CLAUDE_CONFIG_MAX_BYTES: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeConfigOutcome {
    /// Nothing to show from the config now; wait for the next change.
    Ineligible,
    /// The cache belongs to the signed-in account and is fresh.
    Verified,
    /// A read or parse failed, probably mid-write; try again next tick.
    Retry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FileStamp {
    modified: i64,
    size: u64,
    present: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WatchStamp {
    config: FileStamp,
    credentials: FileStamp,
}

fn file_stamp(path: &Path) -> FileStamp {
    let Ok(metadata) = std::fs::metadata(path) else {
        return FileStamp::default();
    };
    if !metadata.is_file() {
        return FileStamp::default();
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_nanos() as i64)
        .unwrap_or(0);
    FileStamp {
        modified,
        size: metadata.len(),
        present: true,
    }
}

fn watch_stamp() -> WatchStamp {
    let config = claude_active_config_path()
        .map(|path| file_stamp(&path))
        .unwrap_or_default();
    WatchStamp {
        config,
        credentials: file_stamp(&claude_credentials_path()),
    }
}

/// The global config Claude Code reads now: `CLAUDE_CONFIG_DIR/.claude.json`
/// when that is set, else `~/.claude.json`. Backups are never read.
pub fn claude_active_config_path() -> Option<PathBuf> {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => Some(PathBuf::from(dir.trim()).join(".claude.json")),
        _ => {
            let home = crate::proc_win::home_dir();
            if home.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(home).join(".claude.json"))
            }
        }
    }
}

/// A read of the sign-in file. The seam lets a test change the sign-in between
/// the watcher's two reads.
pub type CredentialReader = fn() -> io::Result<Vec<u8>>;

pub fn read_claude_credentials() -> io::Result<Vec<u8>> {
    core_io::share_read_file(&claude_credentials_path())
}

/// One published reading from the config cache. `None` means nothing may move
/// the widget; `Verified` only when the cache names the signed-in account.
pub fn claude_config_push(
    now: DateTime<Utc>,
    read_credentials: impl Fn() -> io::Result<Vec<u8>>,
) -> (Option<Reading>, ClaudeConfigOutcome) {
    let Some(path) = claude_active_config_path() else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    let before = match read_credentials() {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    let identity = claude_credential_identity(&core_io::text_of(&before));
    if identity.is_empty() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let raw = match read_config_bounded(&path) {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    let Ok(config) = serde_json::from_slice::<crate::claude_snapshot::ClaudeConfigCache>(&raw)
    else {
        return (None, ClaudeConfigOutcome::Retry);
    };
    let after = match read_credentials() {
        Ok(bytes) => bytes,
        Err(error) => return (None, read_outcome(&error)),
    };
    if claude_credential_identity(&core_io::text_of(&after)) != identity {
        return (None, ClaudeConfigOutcome::Retry);
    }
    let credentials_info = match std::fs::metadata(claude_credentials_path()) {
        Ok(metadata) => metadata,
        Err(error) => return (None, read_outcome(&error)),
    };
    let (Some(account), Some(cache)) = (
        config.oauth_account.as_ref(),
        config.cached_usage_utilization.as_ref(),
    ) else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    if account.account_uuid.is_empty()
        || cache.account_uuid != account.account_uuid
        || cache.fetched_at_ms <= 0
    {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let Some(utilization) = cache.utilization.as_ref() else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    if utilization.is_null() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let Some(observed_at) = from_unix_ms(cache.fetched_at_ms) else {
        return (None, ClaudeConfigOutcome::Ineligible);
    };
    let signed_in_at = credentials_info
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|age| DateTime::from_timestamp(age.as_secs() as i64, age.subsec_nanos()));
    if let Some(signed_in_at) = signed_in_at {
        if observed_at < signed_in_at {
            return (None, ClaudeConfigOutcome::Ineligible);
        }
    }
    if observed_at > now + chrono::Duration::seconds(30) || now - observed_at > snapshot_fresh() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    let mut plan = claude_sign_in(&core_io::text_of(&before))
        .plan
        .map(|plan| plan.trim().to_string())
        .unwrap_or_default();
    if plan.is_empty() {
        plan = normalize_claude_org_type(&account.organization_type);
    }
    let plan = (!plan.is_empty()).then_some(plan.as_str());
    let mut reading = parse_claude_usage_value(utilization, plan, now, true);
    if !reading.ok() {
        return (None, ClaudeConfigOutcome::Ineligible);
    }
    // The reading keeps the cache's own time, so the widget reports the data's
    // age, not the time the file was seen.
    reading.observed_at = Some(observed_at);
    // Usage, windows, `reset5h`, details and `observed_at` stay the cache's
    // own; verified resets and the Fable row ride along below, never over HTTP.
    let reading = with_carry_forward(reading, &identity, now);
    (Some(reading), ClaudeConfigOutcome::Verified)
}

/// The status-line relay's newest fresh snapshot as a push: usage and resets
/// straight from Claude Code, with no HTTP request. Banked resets come only
/// from history verified for the account signed in now.
pub fn claude_statusline_push(now: DateTime<Utc>) -> Option<Reading> {
    let reading = claude_snapshot_reading(now)?;
    let identity = read_claude_credentials()
        .map(|bytes| claude_credential_identity(&core_io::text_of(&bytes)))
        .unwrap_or_default();
    Some(with_carry_forward(reading, &identity, now))
}

/// A local push shaped like an HTTP reading: the push keeps its own usage,
/// windows, `reset5h`, details and `observed_at`, while the last verified
/// banked resets (with their own observation time) and the history's
/// `Weekly · Fable` row ride along. A different sign-in gets neither row.
/// Never an HTTP request.
fn with_carry_forward(mut reading: Reading, identity: &str, now: DateTime<Utc>) -> Reading {
    // One history read serves both rows; another sign-in's identity finds none.
    let history = (!identity.is_empty())
        .then(|| claude_reset_history(identity, now))
        .flatten();
    if let Some(history) = &history {
        carry_fable(&mut reading, history, now);
    }
    with_claude_reset(reading, verified_reset_credits(history))
}

/// Banked resets verified for the signed-in identity, or why none can be shown.
fn verified_reset_credits(history: Option<Reading>) -> ResetCredits {
    let verified = history
        .and_then(|history| history.reset_credits)
        .filter(|credits| !credits.grants.is_empty());
    match verified {
        Some(mut credits) => {
            // The grants were Available when verified; their own observation
            // time shows how old they are.
            credits.status = ResetCreditStatus::Available;
            credits
        }
        None => ResetCredits {
            status: ResetCreditStatus::Unavailable,
            reason: "Banked resets have not been verified for this sign-in.".to_string(),
            observed_at: None,
            grants: Vec::new(),
        },
    }
}

fn read_config_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = core_io::share_open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > CLAUDE_CONFIG_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Claude config is not a regular file within the read cap",
        ));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(CLAUDE_CONFIG_MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CLAUDE_CONFIG_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Claude config is not a regular file within the read cap",
        ));
    }
    Ok(bytes)
}

fn read_outcome(error: &io::Error) -> ClaudeConfigOutcome {
    if error.kind() == io::ErrorKind::NotFound || error.kind() == io::ErrorKind::InvalidData {
        ClaudeConfigOutcome::Ineligible
    } else {
        ClaudeConfigOutcome::Retry
    }
}

type WatchRead = Box<dyn Fn(DateTime<Utc>) -> (Option<Reading>, ClaudeConfigOutcome)>;

/// Reads the config only when one of its files changed, or while an incomplete
/// read is being retried. Tests drive `tick` directly, so no timing is involved.
pub struct ClaudeConfigWatch {
    poller: Arc<Poller>,
    read: WatchRead,
    seen: WatchStamp,
    retries: u32,
}

impl ClaudeConfigWatch {
    pub fn new(poller: Arc<Poller>) -> Self {
        Self::with_reader(poller, |now| {
            claude_config_push(now, read_claude_credentials)
        })
    }

    pub fn with_reader(
        poller: Arc<Poller>,
        read: impl Fn(DateTime<Utc>) -> (Option<Reading>, ClaudeConfigOutcome) + 'static,
    ) -> Self {
        ClaudeConfigWatch {
            poller,
            read: Box::new(read),
            seen: WatchStamp::default(),
            retries: 0,
        }
    }

    pub fn tick(&mut self, now: DateTime<Utc>) {
        let stamp = watch_stamp();
        if stamp != self.seen {
            self.seen = stamp;
            self.retries = CLAUDE_CONFIG_RETRIES;
        } else if self.retries == 0 {
            return;
        }
        let (reading, outcome) = (self.read)(now);
        match outcome {
            ClaudeConfigOutcome::Verified => {
                self.retries = 0;
                if let Some(reading) = reading {
                    // Observe moves the widget only for a newer observation, so
                    // an unchanged cache re-read after a redraw raises no change.
                    self.poller.observe(CLAUDE, reading);
                }
            }
            ClaudeConfigOutcome::Retry => self.retries = self.retries.saturating_sub(1),
            ClaudeConfigOutcome::Ineligible => self.retries = 0,
        }
    }
}

/// The status-line bridge's wake event. `tidemark-quota.exe` signals it after
/// writing a snapshot; the local watch then pushes that snapshot to Claude's
/// row without a provider read.
pub const CLAUDE_SNAPSHOT_EVENT: &str = "Local\\TidemarkClaudeSnapshotUpdated";

/// Signals the shipping wake event. Never fails the caller.
pub fn signal_claude_snapshot_event() -> bool {
    crate::local_watch::signal_named_event(CLAUDE_SNAPSHOT_EVENT)
}
