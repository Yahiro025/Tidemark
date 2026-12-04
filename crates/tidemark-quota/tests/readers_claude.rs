//! P13 Claude reader, reset-history, snapshot, and watcher checks.
//!
//! Every test that touches Claude config or the support folder holds one
//! process-wide env lock, so `CLAUDE_CONFIG_DIR` and `TIDEMARK_DATA_DIR`
//! cannot race across tests in this binary.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use tidemark_quota::backoff::reset_backoff;
use tidemark_quota::claude_reset_cache::{
    claude_reset_history, claude_reset_history_path, record_claude_reset_history,
};
use tidemark_quota::claude_snapshot::{
    capture_claude_snapshot, claude_credential_identity, claude_hash, claude_scope,
    claude_snapshot_reading, record_claude_reading_snapshot,
};
use tidemark_quota::claude_watch::{
    claude_config_push, claude_statusline_push, read_claude_credentials, ClaudeConfigOutcome,
    ClaudeConfigWatch, CLAUDE_CONFIG_RETRIES,
};
use tidemark_quota::model::{
    Reading, ResetCreditGrant, ResetCreditKind, ResetCreditStatus, ResetCredits,
};
use tidemark_quota::readers::claude::{
    parse_claude_reset_credits, parse_claude_usage, read_claude, read_claude_at, ClaudeEndpoints,
    CLAUDE_RESET_USER_AGENT,
};
use tidemark_quota::schedule::{visibility_on, Book, Poller, Visibility};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static SUPPORT: OnceLock<PathBuf> = OnceLock::new();

fn lock_env() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn init_support() -> PathBuf {
    SUPPORT
        .get_or_init(|| {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|age| age.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "tidemark-quota-p13-readers-{}-{stamp}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("test support dir");
            std::env::set_var("TIDEMARK_DATA_DIR", &dir);
            dir
        })
        .clone()
}

struct TestEnv {
    _guard: MutexGuard<'static, ()>,
    _dirs: Vec<TempDir>,
    config: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = lock_env();
        init_support();
        let dir = tempfile::tempdir().expect("config dir");
        std::env::set_var("CLAUDE_CONFIG_DIR", dir.path());
        reset_backoff();
        TestEnv {
            _guard: guard,
            config: dir.path().to_path_buf(),
            _dirs: vec![dir],
        }
    }

    fn config(&self) -> &Path {
        &self.config
    }

    fn credentials(&self, token: &str, expires_at: DateTime<Utc>) {
        write_credentials(&self.config, token, expires_at);
    }

    fn switch_config(&mut self) -> PathBuf {
        let dir = tempfile::tempdir().expect("second config dir");
        std::env::set_var("CLAUDE_CONFIG_DIR", dir.path());
        let path = dir.path().to_path_buf();
        self._dirs.push(dir);
        path
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        reset_backoff();
    }
}

fn write_credentials(config: &Path, token: &str, expires_at: DateTime<Utc>) {
    let body = format!(
        "{{\"claudeAiOauth\":{{\"accessToken\":\"{token}\",\"expiresAt\":{},\"subscriptionType\":\"max\"}}}}",
        expires_at.timestamp_millis()
    );
    let path = config.join(".credentials.json");
    std::fs::write(&path, body).expect("credentials");
    // Claude Code's cache must postdate the sign-in file; a fresh test write
    // would otherwise look newer than every cached observation.
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
        let modified = expires_at - chrono::Duration::hours(3);
        let stamp = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(modified.timestamp().max(0) as u64);
        let _ = file.set_modified(stamp);
    }
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures_dir().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).unwrap()
}

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 17, 12, 0, 0).unwrap()
}

fn statusline_input(
    session: &str,
    used: f64,
    five_reset: i64,
    week_reset: i64,
    duration: u64,
) -> Vec<u8> {
    format!(
        "{{\"session_id\":\"{session}\",\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":{used},\"resets_at\":{five_reset}}},\"seven_day\":{{\"used_percentage\":{},\"resets_at\":{week_reset}}}}},\"cost\":{{\"total_api_duration_ms\":{duration}}},\"transcript\":\"never persist this\",\"account\":{{\"secret\":\"never persist this either\"}}}}",
        used / 2.0
    )
    .into_bytes()
}

fn verified_reading(now: DateTime<Utc>, used: f64) -> Reading {
    let mut reading = Reading::new(used, "live");
    reading.observed_at = Some(now);
    reading.windows = vec![
        tidemark_quota::Window {
            label: "5h".to_string(),
            used,
        },
        tidemark_quota::Window {
            label: "week".to_string(),
            used: used / 2.0,
        },
    ];
    reading.details = vec![
        Reading::percent_detail("5h", used, Some(now + chrono::Duration::hours(1))),
        Reading::percent_detail("week", used / 2.0, Some(now + chrono::Duration::hours(48))),
    ];
    reading.reset5h = Some(now + chrono::Duration::hours(1));
    reading.reset_credits = Some(ResetCredits {
        status: ResetCreditStatus::Available,
        reason: "private reset reason".to_string(),
        observed_at: Some(now),
        grants: vec![ResetCreditGrant {
            kind: ResetCreditKind::Weekly,
            count: 1,
            expires_at: Some(now + chrono::Duration::hours(2)),
        }],
    });
    reading
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn claude_reset_identity_is_sha256_scope_nul_token() {
    // Independent Go vector: sha256("c:\\users\\test\\.claude" + NUL + "tok-123").
    assert_eq!(
        tidemark_quota::claude_snapshot::claude_identity_for_scope(
            r"c:\users\test\.claude",
            "tok-123"
        ),
        "3efac438196d9848b98cdf10c4ee3d17875b46ae2bc37a1c3dfcf3ecae97afd5"
    );
    assert_ne!(
        tidemark_quota::claude_snapshot::claude_identity_for_scope("a", "bc"),
        tidemark_quota::claude_snapshot::claude_identity_for_scope("ab", "c")
    );

    let _env = TestEnv::new();
    write_credentials(
        _env.config(),
        "tok-123",
        fixed_now() + chrono::Duration::hours(1),
    );
    let expected = sha256_hex(&format!("{}\0tok-123", claude_scope()));
    let body = std::fs::read_to_string(_env.config().join(".credentials.json")).expect("read");
    assert_eq!(claude_credential_identity(&body), expected);
    assert!(!expected.contains("tok-123"));
}

#[test]
fn claude_reset_cache_rejects_v2() {
    let env = TestEnv::new();
    let now = fixed_now();
    let identity = "a".repeat(64);
    let scope_hash = claude_hash(&claude_scope());
    let path = claude_reset_history_path(&scope_hash, &identity).expect("path");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    let record = format!(
        "{{\"version\":2,\"scope\":\"{scope_hash}\",\"identity\":\"{identity}\",\"observed_at\":{},\"windows\":[],\"status\":\"available\",\"grants\":[]}}",
        now.timestamp_nanos_opt().unwrap()
    );
    std::fs::write(&path, record).expect("write v2");
    assert!(claude_reset_history(&identity, now + chrono::Duration::minutes(1)).is_none());
    let _ = env;
}

#[test]
fn claude_reset_cache_caps_at_16_kib() {
    let env = TestEnv::new();
    let now = fixed_now();
    let identity = "b".repeat(64);
    let scope_hash = claude_hash(&claude_scope());
    let path = claude_reset_history_path(&scope_hash, &identity).expect("path");
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    std::fs::write(&path, vec![b'x'; (16 << 10) + 1]).expect("oversized file");
    assert!(claude_reset_history(&identity, now).is_none());
    std::fs::remove_file(&path).expect("remove");

    let reading = Reading {
        observed_at: Some(now),
        reset_credits: Some(ResetCredits {
            status: ResetCreditStatus::Available,
            reason: String::new(),
            observed_at: Some(now),
            grants: (0..256)
                .map(|_| ResetCreditGrant {
                    kind: ResetCreditKind::Weekly,
                    count: 1_000_000_000,
                    expires_at: Some(now + chrono::Duration::hours(1)),
                })
                .collect(),
        }),
        ..Reading::default()
    };
    assert!(!record_claude_reset_history(&identity, &reading, now));
    assert!(!path.exists(), "an oversized record was written");
    let _ = env;
}

#[test]
fn claude_reset_cache_never_crosses_accounts() {
    let mut env = TestEnv::new();
    let now = fixed_now();
    let identity_a = "c".repeat(64);
    let identity_b = "d".repeat(64);
    let reading = verified_reading(now, 62.0);
    assert!(record_claude_reset_history(&identity_a, &reading, now));
    let history = claude_reset_history(&identity_a, now + chrono::Duration::minutes(1))
        .expect("account A history");
    assert_eq!(history.used, Some(62.0));
    assert_eq!(
        history.reset_credits.as_ref().map(|credits| credits.status),
        Some(ResetCreditStatus::Stale)
    );
    assert!(claude_reset_history(&identity_b, now + chrono::Duration::minutes(1)).is_none());
    let _ = env.switch_config();
    assert!(claude_reset_history(&identity_a, now + chrono::Duration::minutes(1)).is_none());
}

#[test]
fn claude_reset_cache_saves_no_private_strings() {
    let env = TestEnv::new();
    let now = fixed_now();
    let identity = "e".repeat(64);
    let reading = verified_reading(now, 61.0);
    assert!(record_claude_reset_history(&identity, &reading, now));
    let scope_hash = claude_hash(&claude_scope());
    let path = claude_reset_history_path(&scope_hash, &identity).expect("path");
    let stored = std::fs::read_to_string(&path).expect("stored");
    for (index, secret) in ["live", "private reset reason", &"c".repeat(64)]
        .iter()
        .enumerate()
    {
        assert!(!stored.contains(secret), "secret #{index} persisted");
    }
    assert!(!stored.contains("5h 61%"));
    let _ = env;
}

#[test]
fn claude_cached_usage_explains_unavailable_resets() {
    let env = TestEnv::new();
    let now = fixed_now();
    env.credentials("expired-token", now - chrono::Duration::minutes(1));
    let config = format!(
        "{{\"oauthAccount\":{{\"accountUuid\":\"same-account\"}},\"cachedUsageUtilization\":{{\"accountUuid\":\"same-account\",\"fetchedAtMs\":{},\"utilization\":{{\"five_hour\":{{\"utilization\":62,\"resets_at\":\"{}\"}},\"seven_day\":{{\"utilization\":51,\"resets_at\":\"{}\"}},\"cedar_ember\":null}}}}}}",
        (now - chrono::Duration::hours(1)).timestamp_millis(),
        (now + chrono::Duration::hours(1)).to_rfc3339(),
        (now + chrono::Duration::hours(48)).to_rfc3339()
    );
    std::fs::write(env.config().join(".claude.json"), config).expect("config");
    let reading = read_claude(now);
    assert!(reading.ok());
    assert_eq!(reading.used, Some(62.0));
    let credits = reading.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Unavailable);
    assert!(credits.grants.is_empty());
    assert!(
        credits.reason.contains("sign-in has expired"),
        "the unavailable reason should name the expired sign-in"
    );
}

#[test]
fn expired_sign_in_fallback_keeps_the_renewal_signal() {
    let env = TestEnv::new();
    let now = fixed_now();
    env.credentials("expired-token", now - chrono::Duration::minutes(1));
    let config = format!(
        "{{\"oauthAccount\":{{\"accountUuid\":\"same-account\"}},\"cachedUsageUtilization\":{{\"accountUuid\":\"same-account\",\"fetchedAtMs\":{},\"utilization\":{{\"five_hour\":{{\"utilization\":62,\"resets_at\":\"{}\"}},\"seven_day\":{{\"utilization\":51,\"resets_at\":\"{}\"}},\"cedar_ember\":null}}}}}}",
        (now - chrono::Duration::hours(1)).timestamp_millis(),
        (now + chrono::Duration::hours(1)).to_rfc3339(),
        (now + chrono::Duration::hours(48)).to_rfc3339()
    );
    std::fs::write(env.config().join(".claude.json"), config).expect("config");
    let reading = read_claude(now);
    assert!(
        reading.ok(),
        "the cached usage should still show: {reading:?}"
    );
    assert!(
        reading.sign_in_expired,
        "a cached fallback must keep the renewal signal"
    );
    let _ = env;
}

#[test]
fn claude_snapshot_is_scoped_by_config_and_session() {
    let mut env = TestEnv::new();
    let base = fixed_now();
    let first = statusline_input("session-a", 37.0, 1794920400, 1795089600, 1000);
    assert!(capture_claude_snapshot(&first, base));
    let reading = claude_snapshot_reading(base).expect("first snapshot");
    assert_eq!(reading.used, Some(37.0));

    let second = statusline_input("session-b", 91.0, 1794920400, 1795089600, 2000);
    assert!(capture_claude_snapshot(
        &second,
        base + chrono::Duration::minutes(1)
    ));
    let reading = claude_snapshot_reading(base + chrono::Duration::minutes(1)).expect("newest");
    assert_eq!(reading.used, Some(91.0));

    let _ = env.switch_config();
    assert!(claude_snapshot_reading(base + chrono::Duration::minutes(1)).is_none());
}

#[test]
fn claude_snapshot_saves_no_credentials() {
    let env = TestEnv::new();
    let now = fixed_now();
    env.credentials("REDACTED_TEST_TOKEN", now + chrono::Duration::hours(1));
    assert!(capture_claude_snapshot(&fixture("statusline.json"), now));
    let scope = claude_hash(&claude_scope());
    let dir = tidemark_quota::core_io::support_dir()
        .join("claude-snapshots")
        .join(scope);
    let mut stored = String::new();
    for entry in std::fs::read_dir(&dir).expect("snapshots") {
        let entry = entry.expect("entry");
        stored.push_str(&std::fs::read_to_string(entry.path()).expect("snapshot"));
    }
    assert!(stored.contains("\"used\":37"));
    assert!(stored.contains("\"observed_at\""));
    for (index, secret) in [
        "transcript",
        "account",
        "never persist",
        "fixture-session",
        "REDACTED_TEST_TOKEN",
    ]
    .iter()
    .enumerate()
    {
        assert!(!stored.contains(secret), "secret #{index} persisted");
    }
}

#[test]
fn identical_statusline_callbacks_keep_the_original_observation_time() {
    let env = TestEnv::new();
    let base = fixed_now();
    let input = statusline_input("session", 37.0, 1794920400, 1795089600, 1000);
    assert!(capture_claude_snapshot(&input, base));
    assert!(!capture_claude_snapshot(
        &input,
        base + chrono::Duration::minutes(1)
    ));
    let reading = claude_snapshot_reading(base + chrono::Duration::minutes(1)).expect("snapshot");
    assert_eq!(reading.observed_at, Some(base));

    let changed = statusline_input("session", 37.0, 1794920400, 1795089600, 2000);
    assert!(capture_claude_snapshot(
        &changed,
        base + chrono::Duration::minutes(2)
    ));
    let reading = claude_snapshot_reading(base + chrono::Duration::minutes(2)).expect("changed");
    assert_eq!(
        reading.observed_at,
        Some(base + chrono::Duration::minutes(2))
    );
    let _ = env;
}

#[test]
fn older_than_good_never_moves_display_backward() {
    let now = fixed_now();
    let mut book = Book::new();
    let mut newer = Reading::new(20.0, "newer");
    newer.observed_at = Some(now + chrono::Duration::seconds(100));
    assert!(book.finished("claude", newer, true, now));
    let mut older = Reading::new(30.0, "older");
    older.observed_at = Some(now + chrono::Duration::seconds(50));
    assert!(!book.finished("claude", older, true, now + chrono::Duration::seconds(1)));
    assert_eq!(book.state_of("claude").1.used, Some(20.0));
}

#[test]
fn claude_snapshot_history_fallback_keeps_a_stale_reading() {
    let env = TestEnv::new();
    let now = fixed_now();
    let reading = verified_reading(now, 62.0);
    assert!(record_claude_reading_snapshot(&reading, now));
    let cached =
        tidemark_quota::claude_snapshot::claude_cached_reading(now + chrono::Duration::minutes(30));
    assert_eq!(cached.and_then(|reading| reading.used), Some(62.0));
    let _ = env;
}

#[test]
fn refresh_one_reads_only_the_requested_agent() {
    let visible = Visibility::new();
    let claude_reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let other_reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (release, released) = std::sync::mpsc::channel::<()>();
    let released = std::sync::Arc::new(Mutex::new(released));
    let claude_counter = std::sync::Arc::clone(&claude_reads);
    let other_counter = std::sync::Arc::clone(&other_reads);
    let blocking_reader = std::sync::Arc::clone(&released);
    let poller = Poller::new(
        move |id| {
            if id == "claude" {
                claude_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let receiver = blocking_reader.lock().unwrap_or_else(|e| e.into_inner());
                let _ = receiver.recv_timeout(Duration::from_secs(5));
            } else {
                other_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Reading::new(1.0, "ok")
        },
        visibility_on(&visible),
        || {},
    );
    poller.refresh_one("claude");
    poller.refresh_one("claude");
    let deadline = Instant::now() + Duration::from_secs(2);
    while claude_reads.load(std::sync::atomic::Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(claude_reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(other_reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let _ = release.send(());
    let deadline = Instant::now() + Duration::from_secs(2);
    while poller.busy("claude") && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!poller.busy("claude"));
}

fn bind_cache_with(
    config_account: &str,
    cache_account: &str,
    fetched_at: DateTime<Utc>,
    week_used: f64,
) -> String {
    format!(
        "{{\"oauthAccount\":{{\"accountUuid\":\"{config_account}\",\"organizationType\":\"claude_pro\"}},\"cachedUsageUtilization\":{{\"fetchedAtMs\":{},\"accountUuid\":\"{cache_account}\",\"utilization\":{{\"five_hour\":{{\"utilization\":4,\"resets_at\":\"{}\"}},\"seven_day\":{{\"utilization\":{week_used},\"resets_at\":\"{}\"}}}}}}}}",
        fetched_at.timestamp_millis(),
        (fetched_at + chrono::Duration::hours(1)).to_rfc3339(),
        (fetched_at + chrono::Duration::hours(48)).to_rfc3339()
    )
}

fn bind_cache(account: &str, fetched_at: DateTime<Utc>, week_used: f64) -> String {
    bind_cache_with(account, account, fetched_at, week_used)
}

#[test]
fn claude_config_watch_retries_incomplete_write_then_waits_for_change() {
    let env = TestEnv::new();
    let now = fixed_now();
    let config = env.config();
    write_credentials(config, "token-a", now + chrono::Duration::hours(1));
    std::fs::write(
        config.join(".claude.json"),
        b"{\"oauthAccount\":{\"accountUuid\":\"acct-a\"",
    )
    .expect("truncated config");
    let visible = Visibility::new();
    let changes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&changes);
    let poller = Poller::new(
        |_| panic!("a config push must not start a read"),
        visibility_on(&visible),
        move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        },
    );
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let read_counter = std::sync::Arc::clone(&reads);
    let mut watch = ClaudeConfigWatch::with_reader(std::sync::Arc::clone(&poller), move |now| {
        read_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (reading, outcome) = claude_config_push(now, read_claude_credentials);
        (reading, outcome)
    });
    for _ in 0..CLAUDE_CONFIG_RETRIES {
        watch.tick(now);
    }
    assert_eq!(
        reads.load(std::sync::atomic::Ordering::SeqCst),
        CLAUDE_CONFIG_RETRIES as usize
    );
    watch.tick(now);
    assert_eq!(
        reads.load(std::sync::atomic::Ordering::SeqCst),
        CLAUDE_CONFIG_RETRIES as usize
    );
    std::fs::write(
        config.join(".claude.json"),
        bind_cache("acct-a", now - chrono::Duration::minutes(1), 8.0),
    )
    .expect("completed config");
    watch.tick(now);
    assert_eq!(changes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(poller.display("claude").1.used, Some(8.0));
}

#[test]
fn claude_config_watch_honors_visibility() {
    let env = TestEnv::new();
    let now = fixed_now();
    let config = env.config();
    write_credentials(config, "token-a", now + chrono::Duration::hours(1));
    std::fs::write(
        config.join(".claude.json"),
        bind_cache("acct-a", now - chrono::Duration::minutes(1), 60.0),
    )
    .expect("config");
    let visible = Visibility::new();
    visible.set_hidden(&["claude".to_string()]);
    let changes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&changes);
    let poller = Poller::new(
        |_| panic!("a config push must not start a read"),
        visibility_on(&visible),
        move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        },
    );
    let mut watch = ClaudeConfigWatch::new(std::sync::Arc::clone(&poller));
    watch.tick(now);
    assert_eq!(changes.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(poller.display("claude").0, tidemark_quota::State::Waiting);
}

#[test]
fn claude_config_push_requires_a_bound_fresh_cache() {
    let env = TestEnv::new();
    let now = fixed_now();
    let config = env.config();
    write_credentials(config, "token-a", now + chrono::Duration::hours(1));
    std::fs::write(
        config.join(".claude.json"),
        bind_cache_with("acct-a", "acct-b", now - chrono::Duration::minutes(1), 9.0),
    )
    .expect("mismatched config");
    let (reading, outcome) = claude_config_push(now, read_claude_credentials);
    assert_eq!(outcome, ClaudeConfigOutcome::Ineligible);
    assert!(reading.is_none());
    std::fs::write(
        config.join(".claude.json"),
        bind_cache("acct-a", now - chrono::Duration::minutes(1), 9.0),
    )
    .expect("bound config");
    let (reading, outcome) = claude_config_push(now, read_claude_credentials);
    assert_eq!(outcome, ClaudeConfigOutcome::Verified);
    assert_eq!(reading.and_then(|reading| reading.used), Some(9.0));
}

#[test]
fn claude_reset_credits_keep_kinds_and_expiry_per_grant() {
    let now = fixed_now();
    let body = fixture("usage-live.json");
    let body = String::from_utf8(body).expect("utf8");
    let credits = parse_claude_reset_credits(&body, now);
    assert_eq!(credits.status, ResetCreditStatus::Available);
    assert_eq!(credits.grants.len(), 1);
    assert_eq!(credits.grants[0].kind, ResetCreditKind::Full);
    assert_eq!(credits.grants[0].count, 1);
    assert_eq!(credits.grants[0].expires_at, Some(at(1797292800)));
}

#[test]
fn claude_usage_adds_only_the_named_weekly_fable_limit() {
    let now = fixed_now();
    let reading = parse_claude_usage(
        &String::from_utf8(fixture("usage-live.json")).expect("utf8"),
        None,
        now,
        true,
    );
    assert_eq!(reading.used, Some(43.0));
    assert_eq!(reading.details.len(), 3);
    assert_eq!(reading.details[2].label, "Weekly · Fable");
    assert_eq!(reading.details[2].value, "57% used");
    assert_eq!(reading.details[2].reset_at, Some(at(1795176000)));

    let without_reset = r#"{"five_hour":{"utilization":5},"limits":[{"kind":"weekly_scoped","percent":57,"scope":{"model":{"display_name":"Fable"}}}]}"#;
    let reading = parse_claude_usage(without_reset, None, now, true);
    assert_eq!(reading.details.len(), 2);
    assert_eq!(reading.details[1].label, "Weekly · Fable");
    assert_eq!(reading.details[1].reset_at, None);
}

#[tokio::test]
async fn wiremock_claude_live_usage_reads_cedar_ember_fable_and_banked_resets() {
    let now = fixed_now();
    reset_backoff();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/oauth/usage"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_raw(fixture("usage-live.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let endpoints = ClaudeEndpoints {
        request: format!("{}/api/oauth/usage?cedar_ember=1", server.uri()),
        backoff: format!("{}/api/oauth/usage", server.uri()),
    };
    let reading = tokio::task::spawn_blocking(move || {
        let env = TestEnv::new();
        env.credentials("REDACTED_TEST_TOKEN", now + chrono::Duration::hours(1));
        read_claude_at(now, &endpoints)
    })
    .await
    .expect("read task");
    let requests = server.received_requests().await.expect("requests");
    assert_eq!(
        reading.used,
        Some(43.0),
        "detail: {}; requests: {requests:?}",
        reading.detail
    );
    assert_eq!(reading.details.len(), 4);
    assert_eq!(reading.details[2].label, "Weekly · Fable");
    assert_eq!(reading.details[3].label, "Banked resets");
    assert_eq!(reading.details[3].value, "1 available");
    let credits = reading.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Available);
    assert_eq!(credits.grants.len(), 1);
    assert_eq!(credits.grants[0].count, 1);
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url.query(), Some("cedar_ember=1"));
    assert_eq!(
        request
            .headers
            .get("user-agent")
            .and_then(|value| value.to_str().ok()),
        Some(CLAUDE_RESET_USER_AGENT)
    );
    assert_eq!(
        request
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer REDACTED_TEST_TOKEN")
    );
    reset_backoff();
}

#[tokio::test]
async fn wiremock_claude_429_backs_off_and_falls_back_with_reason() {
    let now = fixed_now();
    reset_backoff();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/oauth/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "600")
                .set_body_raw(b"{}".to_vec(), "application/json"),
        )
        .mount(&server)
        .await;
    let endpoints = ClaudeEndpoints {
        request: format!("{}/api/oauth/usage?cedar_ember=1", server.uri()),
        backoff: format!("{}/api/oauth/usage", server.uri()),
    };
    let (first, second) = tokio::task::spawn_blocking(move || {
        let env = TestEnv::new();
        env.credentials("REDACTED_TEST_TOKEN", now + chrono::Duration::hours(1));
        assert!(capture_claude_snapshot(
            &statusline_input("session", 37.0, 1794920400, 1795089600, 1000),
            now - chrono::Duration::minutes(1)
        ));
        let first = read_claude_at(now, &endpoints);
        let second = read_claude_at(now + chrono::Duration::seconds(5), &endpoints);
        (first, second)
    })
    .await
    .expect("read task");
    assert_eq!(first.used, Some(37.0));
    let credits = first.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Unavailable);
    assert!(
        credits.reason.contains("limiting usage checks"),
        "reason = {}",
        credits.reason
    );
    assert_eq!(second.used, Some(37.0));
    assert_eq!(server.received_requests().await.expect("requests").len(), 1);
    reset_backoff();
}

#[test]
fn claude_redacted_fixture_has_no_live_secret() {
    let credentials = String::from_utf8(fixture("credentials.json")).expect("utf8");
    let value: Value = serde_json::from_str(&credentials).expect("credentials json");
    assert_eq!(
        value["claudeAiOauth"]["accessToken"].as_str(),
        Some("REDACTED_TEST_TOKEN")
    );
}

#[test]
fn claude_statusline_push_carries_verified_resets_and_fable() {
    let env = TestEnv::new();
    let now = fixed_now();
    let history_at = now - chrono::Duration::minutes(10);
    let snap_at = now - chrono::Duration::minutes(1);
    env.credentials("token-push-a", now + chrono::Duration::hours(3));
    let identity = claude_credential_identity(
        &std::fs::read_to_string(env.config().join(".credentials.json")).expect("credentials"),
    );
    assert!(!identity.is_empty());
    let mut history = verified_reading(history_at, 62.0);
    history.details.push(Reading::percent_detail(
        "Weekly · Fable",
        57.0,
        Some(history_at + chrono::Duration::hours(48)),
    ));
    assert!(record_claude_reset_history(&identity, &history, history_at));
    assert!(capture_claude_snapshot(
        &statusline_input("push-session", 37.0, 1794920400, 1795089600, 1000),
        snap_at
    ));
    let push = claude_statusline_push(now).expect("push");
    assert_eq!(push.used, Some(37.0));
    assert_eq!(push.observed_at, Some(snap_at));
    let credits = push.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Available);
    assert_eq!(credits.observed_at, Some(history_at));
    assert_eq!(credits.grants.len(), 1);
    assert_eq!(credits.grants[0].count, 1);
    let banked = push
        .details
        .iter()
        .find(|detail| detail.label == "Banked resets")
        .expect("Banked resets row");
    assert_eq!(banked.value, "1 available");
    let fable = push
        .details
        .iter()
        .find(|detail| detail.label == "Weekly · Fable")
        .expect("Fable row");
    assert_eq!(fable.value, "57% used");
    assert_eq!(
        fable.reset_at,
        Some(history_at + chrono::Duration::hours(48))
    );

    env.credentials("token-push-b", now + chrono::Duration::hours(3));
    let push = claude_statusline_push(now).expect("push for the new sign-in");
    assert_eq!(push.used, Some(37.0));
    let credits = push.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Unavailable);
    assert_eq!(
        credits.reason,
        "Banked resets have not been verified for this sign-in."
    );
    assert!(credits.grants.is_empty());
    assert!(!push
        .details
        .iter()
        .any(|detail| detail.label == "Banked resets"));
    assert!(!push
        .details
        .iter()
        .any(|detail| detail.label == "Weekly · Fable"));
}

#[tokio::test]
async fn wiremock_claude_fallback_prefers_the_newest_local_usage() {
    let now = fixed_now();
    reset_backoff();
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/oauth/usage"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "600")
                .set_body_raw(b"{}".to_vec(), "application/json"),
        )
        .mount(&server)
        .await;
    let endpoints = ClaudeEndpoints {
        request: format!("{}/api/oauth/usage?cedar_ember=1", server.uri()),
        backoff: format!("{}/api/oauth/usage", server.uri()),
    };
    let (fresh, history_wins) = tokio::task::spawn_blocking(move || {
        let mut env = TestEnv::new();
        // A fresh snapshot beats older verified history: the snapshot's usage
        // wins, with the history's resets and Fable row riding along.
        env.credentials("token-fallback", now + chrono::Duration::hours(3));
        let identity = claude_credential_identity(
            &std::fs::read_to_string(env.config().join(".credentials.json")).expect("credentials"),
        );
        let history_at = now - chrono::Duration::minutes(4);
        let mut history = verified_reading(history_at, 62.0);
        history.details.push(Reading::percent_detail(
            "Weekly · Fable",
            57.0,
            Some(history_at + chrono::Duration::hours(48)),
        ));
        assert!(record_claude_reset_history(&identity, &history, history_at));
        let snap_at = now - chrono::Duration::minutes(1);
        assert!(capture_claude_snapshot(
            &statusline_input("fresh-session", 37.0, 1794920400, 1795089600, 1000),
            snap_at
        ));
        let fresh = read_claude_at(now, &endpoints);
        // Newer verified history beats an older snapshot outright. The switched
        // config dir is a new scope, so credentials go there, not `env.config()`.
        let scope_dir = env.switch_config();
        write_credentials(
            &scope_dir,
            "token-fallback",
            now + chrono::Duration::hours(3),
        );
        let identity = claude_credential_identity(
            &std::fs::read_to_string(scope_dir.join(".credentials.json")).expect("credentials"),
        );
        assert!(capture_claude_snapshot(
            &statusline_input("stale-session", 41.0, 1794920400, 1795089600, 1000),
            now - chrono::Duration::minutes(4)
        ));
        let history_at = now - chrono::Duration::minutes(1);
        assert!(record_claude_reset_history(
            &identity,
            &verified_reading(history_at, 62.0),
            history_at
        ));
        let history_wins = read_claude_at(now, &endpoints);
        (fresh, history_wins)
    })
    .await
    .expect("read task");
    assert_eq!(fresh.used, Some(37.0));
    assert_eq!(fresh.observed_at, Some(now - chrono::Duration::minutes(1)));
    let credits = fresh.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Stale);
    assert_eq!(credits.grants.len(), 1);
    assert_eq!(
        credits.observed_at,
        Some(now - chrono::Duration::minutes(4))
    );
    assert!(
        credits.reason.contains("limiting usage checks"),
        "reason = {}",
        credits.reason
    );
    assert!(fresh
        .details
        .iter()
        .any(|detail| detail.label == "Weekly · Fable" && detail.value == "57% used"));
    assert_eq!(history_wins.used, Some(62.0));
    assert_eq!(
        history_wins.observed_at,
        Some(now - chrono::Duration::minutes(1))
    );
    let credits = history_wins.reset_credits.expect("credits");
    assert_eq!(credits.status, ResetCreditStatus::Stale);
    assert_eq!(credits.grants.len(), 1);
    assert!(
        credits.reason.contains("limiting usage checks"),
        "reason = {}",
        credits.reason
    );
    reset_backoff();
}
