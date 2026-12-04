//! Stat-only activity triggers through the public API: env-redirected roots,
//! plus the frozen watch thread's prompt stop. Every test holds `ENV_LOCK`
//! while it touches `LOCALAPPDATA`/`APPDATA`/`USERPROFILE`, and restores them
//! on drop so parallel runs in this binary never leak a redirect.

use chrono::{DateTime, TimeZone, Utc};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tidemark_quota::local_watch::{
    process_ids, start_local_watch_named, test_event_name, StatTriggers,
};
use tidemark_quota::model::Reading;
use tidemark_quota::roster::{COPILOT, DEVIN, KIRO};
use tidemark_quota::schedule::Poller;

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Restores the listed variables on drop, whatever the test did mid-run.
struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn redirect(local: &Path, roaming: &Path, home: &Path) -> Self {
        let vars: [(&str, &Path); 3] = [
            ("LOCALAPPDATA", local),
            ("APPDATA", roaming),
            ("USERPROFILE", home),
        ];
        let saved = vars
            .iter()
            .map(|(key, _)| (*key, std::env::var_os(key)))
            .collect();
        for (key, value) in &vars {
            std::env::set_var(key, value);
        }
        EnvGuard { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

fn tick_at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 15, hour, minute, second)
        .unwrap()
}

fn write_file(path: &Path, content: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("fixture dir");
    }
    std::fs::write(path, content).expect("fixture file");
}

#[test]
fn env_roots_are_reread_on_every_rescan() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let empty = tempfile::tempdir().expect("tempdir");
    let lived = tempfile::tempdir().expect("tempdir");
    let _guard = EnvGuard::redirect(
        &empty.path().join("local"),
        &empty.path().join("roaming"),
        empty.path(),
    );
    let mut triggers = StatTriggers::new();
    assert!(triggers.tick(tick_at(10, 0, 0)).is_empty());

    // Point the environment at a lived-in tree mid-run: the next tick picks
    // it up without rebuilding the watcher, baselining the new paths quietly
    // instead of firing once per provider.
    let kiro_db = lived
        .path()
        .join("local")
        .join("kiro-cli")
        .join("data.sqlite3");
    write_file(&kiro_db, b"v1");
    std::env::set_var("LOCALAPPDATA", lived.path().join("local"));
    std::env::set_var("APPDATA", lived.path().join("roaming"));
    std::env::set_var("USERPROFILE", lived.path());
    assert!(triggers.tick(tick_at(10, 0, 11)).is_empty());

    // And the new roots keep working tick to tick.
    write_file(&kiro_db, b"v1-turn-happened-here");
    assert_eq!(triggers.tick(tick_at(10, 0, 12)), [KIRO]);
    assert!(triggers.tick(tick_at(10, 0, 13)).is_empty());
}

#[test]
fn copilot_pattern_trigger_fires_only_for_its_provider() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let session = dir.path().join(".copilot").join("session-state");
    write_file(&session.join("s1").join("events.jsonl"), b"{}\n");
    let _guard = EnvGuard::redirect(
        &dir.path().join("local"),
        &dir.path().join("roaming"),
        dir.path(),
    );
    let mut triggers = StatTriggers::new();
    assert!(triggers.tick(tick_at(11, 0, 0)).is_empty());

    // Touched session: one trigger, only Copilot.
    write_file(&session.join("s1").join("events.jsonl"), b"{}\n{}\n");
    assert_eq!(triggers.tick(tick_at(11, 0, 1)), [COPILOT]);

    // A brand-new session fires after the rescan, still only Copilot.
    write_file(&session.join("s2").join("events.jsonl"), b"{}\n");
    assert!(triggers.tick(tick_at(11, 0, 2)).is_empty());
    assert_eq!(triggers.tick(tick_at(11, 0, 12)), [COPILOT]);
    assert!(triggers.tick(tick_at(11, 0, 13)).is_empty());

    // The other trigger providers stayed quiet throughout.
    let mut out = Vec::new();
    triggers.poll_filtered(|id| id == DEVIN, tick_at(11, 0, 14), &mut out);
    assert!(out.is_empty());
}

#[test]
fn kiro_turn_markers_new_entry_triggers() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let markers = dir
        .path()
        .join("local")
        .join("kiro-cli")
        .join("run")
        .join("turn-markers");
    write_file(&markers.join("m1.json"), b"{}");
    let _guard = EnvGuard::redirect(
        &dir.path().join("local"),
        &dir.path().join("roaming"),
        dir.path(),
    );
    let mut triggers = StatTriggers::new();
    assert!(triggers.tick(tick_at(12, 0, 0)).is_empty());
    write_file(&markers.join("m2.json"), b"{}");
    assert_eq!(triggers.tick(tick_at(12, 0, 11)), [KIRO]);
}

#[test]
fn process_ids_only_known_apps_map() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(
        process_ids(["Open Design.exe", "EXPLORER.EXE", "opencode.exe"]),
        ["opendesign", "opencode"]
    );
}

#[test]
fn frozen_watch_stops_and_joins_promptly() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let poller = Poller::new(|_| Reading::fail("frozen"), |_| true, || {});
    poller.freeze_reads();
    let claude_event = test_event_name("Local\\TidemarkTestClaude", "local-watch-stop");
    let antigravity_event = test_event_name("Local\\TidemarkTestAntigravity", "local-watch-stop");
    let mut watch = start_local_watch_named(poller, &claude_event, &antigravity_event);
    let started = Instant::now();
    watch.stop();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stop took {:?}",
        started.elapsed()
    );
}
