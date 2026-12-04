//! Local push-signal checks for the Codex rollout watch and the Grok Bot
//! cache watch (ADR 0001).
//!
//! Every test owns a temp dir and serializes the `CODEX_HOME` / `APPDATA`
//! overrides behind one static lock, restoring the previous values on drop so
//! parallel runs never leak env into each other. Tokens, accounts, and blobs
//! are synthetic.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use tidemark_quota::readers::codex::{self, CodexRolloutWatch};
use tidemark_quota::readers::grokbot::{self, GrokBotWatch};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Holds the env lock and restores every overridden variable on drop.
struct Env {
    _guard: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Env {
    fn set(pairs: &[(&'static str, &str)]) -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let saved = pairs
            .iter()
            .map(|(key, _)| (*key, std::env::var(key).ok()))
            .collect();
        for (key, value) in pairs {
            std::env::set_var(key, value);
        }
        Env {
            _guard: guard,
            saved,
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for (key, old) in self.saved.drain(..) {
            match old {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
        .unwrap()
}
fn rollout_line(stamp: &str, used: f64) -> String {
    format!(
        r#"{{"timestamp":"{stamp}","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":1795020626}}}}}}}}"#
    )
}

fn write_auth(home: &Path, token: &str) {
    std::fs::write(
        home.join("auth.json"),
        format!(r#"{{"tokens":{{"access_token":"{token}","account_id":"acct-1"}}}}"#),
    )
    .expect("auth.json");
}

fn write_rollout(home: &Path, name: &str, lines: &[String]) {
    let dir = home.join("sessions").join("2026").join("11").join("15");
    std::fs::create_dir_all(&dir).expect("sessions");
    std::fs::write(dir.join(name), lines.join("\n") + "\n").expect("rollout");
}

fn codex_usage(balance: &str) -> String {
    format!(
        r#"{{"rate_limit":{{"primary_window":{{"used_percent":10,"limit_window_seconds":18000,"reset_at":1795020626}},"secondary_window":{{"used_percent":20,"limit_window_seconds":604800,"reset_at":1795020626}}}},"credits":{{"has_credits":true,"balance":"{balance}"}}}}"#
    )
}

fn labels_of(reading: &tidemark_quota::model::Reading) -> Vec<&str> {
    reading
        .details
        .iter()
        .map(|detail| detail.label.as_str())
        .collect()
}

// MARK: Codex

#[test]
fn codex_first_tick_pushes_the_newest_rollout_with_its_event_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = Env::set(&[("CODEX_HOME", dir.path().to_str().unwrap())]);
    write_auth(dir.path(), "push-token-newest");
    write_rollout(
        dir.path(),
        "rollout-old.jsonl",
        &[rollout_line("2026-11-15T00:00:00Z", 20.0)],
    );
    write_rollout(
        dir.path(),
        "rollout-new.jsonl",
        &[rollout_line("2026-11-15T01:00:00Z", 41.0)],
    );
    let mut watch = CodexRolloutWatch::default();
    let signal = watch.tick(at(2026, 11, 15, 3, 0));
    let reading = signal.push.expect("first tick pushes");
    assert_eq!(reading.used, Some(41.0));
    assert_eq!(
        reading.observed_at,
        Some(Utc.with_ymd_and_hms(2026, 11, 15, 1, 0, 0).unwrap())
    );
    assert!(!signal.trigger);
}

#[test]
fn codex_appended_line_pushes_once_then_goes_quiet() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = Env::set(&[("CODEX_HOME", dir.path().to_str().unwrap())]);
    write_auth(dir.path(), "push-token-append");
    write_rollout(
        dir.path(),
        "rollout-1.jsonl",
        &[rollout_line("2026-11-15T00:00:00Z", 20.0)],
    );
    let mut watch = CodexRolloutWatch::default();
    let now = at(2026, 11, 15, 3, 0);
    assert_eq!(watch.tick(now).push.expect("first tick").used, Some(20.0));
    write_rollout(
        dir.path(),
        "rollout-1.jsonl",
        &[
            rollout_line("2026-11-15T00:00:00Z", 20.0),
            rollout_line("2026-11-15T02:00:00Z", 55.0),
        ],
    );
    let signal = watch.tick(now);
    let reading = signal.push.expect("appended line pushes");
    assert_eq!(reading.used, Some(55.0));
    assert_eq!(
        reading.observed_at,
        Some(Utc.with_ymd_and_hms(2026, 11, 15, 2, 0, 0).unwrap())
    );
    let quiet = watch.tick(now);
    assert!(quiet.push.is_none(), "unchanged file pushes nothing");
    assert!(!quiet.trigger);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_live_carry_attaches_for_the_same_identity_only() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_string(codex_usage("100.00")))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/rate-limit-reset-credits"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"available_count":3}"#))
        .mount(&server)
        .await;
    let url = format!("{}/backend-api/wham/usage", server.uri());

    let dir = tempfile::tempdir().expect("tempdir");
    let _env = Env::set(&[("CODEX_HOME", dir.path().to_str().unwrap())]);
    write_auth(dir.path(), "carry-token-a");
    write_rollout(
        dir.path(),
        "rollout-1.jsonl",
        &[rollout_line("2026-11-15T01:00:00Z", 41.0)],
    );
    let now = at(2026, 11, 15, 3, 0);
    let home = dir.path().to_path_buf();
    let url_clone = url.clone();
    let live = tokio::task::spawn_blocking(move || {
        codex::codex_live_with_timeout(&home, &url_clone, now, Duration::from_secs(5))
    })
    .await
    .expect("blocking");
    let live = live.reading().expect("live read");
    assert!(labels_of(&live).contains(&"Credits"));
    assert!(labels_of(&live).contains(&"Banked resets"));

    // Same identity: the rollout push carries both auxiliary rows.
    let mut watch = CodexRolloutWatch::default();
    let push = watch.tick(now).push.expect("rollout push");
    assert_eq!(push.used, Some(41.0));
    assert!(labels_of(&push).contains(&"Credits"));
    assert!(labels_of(&push).contains(&"Banked resets"));
    let credits = push.reset_credits.expect("carried reset credits");
    assert_eq!(credits.observed_at, Some(now));
    assert_eq!(credits.grants.len(), 1);

    // Another identity: nothing is carried.
    write_auth(dir.path(), "carry-token-b");
    write_rollout(
        dir.path(),
        "rollout-1.jsonl",
        &[
            rollout_line("2026-11-15T01:00:00Z", 41.0),
            rollout_line("2026-11-15T02:00:00Z", 42.0),
        ],
    );
    let push = watch.tick(now).push.expect("rollout push");
    assert!(!labels_of(&push).contains(&"Credits"));
    assert!(!labels_of(&push).contains(&"Banked resets"));
    assert!(push.reset_credits.is_none());

    // Missing identity: nothing is carried either.
    std::fs::remove_file(dir.path().join("auth.json")).expect("remove auth");
    write_rollout(
        dir.path(),
        "rollout-1.jsonl",
        &[
            rollout_line("2026-11-15T01:00:00Z", 41.0),
            rollout_line("2026-11-15T02:00:00Z", 42.0),
            rollout_line("2026-11-15T02:30:00Z", 43.0),
        ],
    );
    let push = watch.tick(now).push.expect("rollout push");
    assert!(!labels_of(&push).contains(&"Credits"));
    assert!(push.reset_credits.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_reset_credits_called_once_within_15min_again_on_balance_change() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_string(codex_usage("100.00")))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/rate-limit-reset-credits"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"available_count":2}"#))
        .mount(&server)
        .await;
    let url = format!("{}/backend-api/wham/usage", server.uri());

    let dir = tempfile::tempdir().expect("tempdir");
    let _env = Env::set(&[("CODEX_HOME", dir.path().to_str().unwrap())]);
    write_auth(dir.path(), "throttle-token");
    let now = at(2026, 11, 15, 3, 0);
    for _ in 0..2 {
        let home = dir.path().to_path_buf();
        let url_clone = url.clone();
        tokio::task::spawn_blocking(move || {
            codex::codex_live_with_timeout(&home, &url_clone, now, Duration::from_secs(5))
        })
        .await
        .expect("blocking")
        .reading()
        .expect("live read");
    }
    let reset_hits = |path: &str| path.ends_with("/rate-limit-reset-credits");
    let before = server
        .received_requests()
        .await
        .expect("requests")
        .iter()
        .filter(|request| reset_hits(request.url.path()))
        .count();
    assert_eq!(
        before, 1,
        "two live reads within 15 min share one reset call"
    );

    // A moved Credits balance refetches sooner, on a fresh server so the
    // usage body can change without touching the first server's stubs.
    let server2 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/usage"))
        .respond_with(ResponseTemplate::new(200).set_body_string(codex_usage("99.00")))
        .mount(&server2)
        .await;
    Mock::given(method("GET"))
        .and(path("/backend-api/wham/rate-limit-reset-credits"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"available_count":2}"#))
        .mount(&server2)
        .await;
    let url2 = format!("{}/backend-api/wham/usage", server2.uri());
    let home = dir.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        codex::codex_live_with_timeout(&home, &url2, now, Duration::from_secs(5))
    })
    .await
    .expect("blocking")
    .reading()
    .expect("live read");
    let after = server2
        .received_requests()
        .await
        .expect("requests")
        .iter()
        .filter(|request| reset_hits(request.url.path()))
        .count();
    assert_eq!(after, 1, "a changed Credits balance refetches");
}

// MARK: Grok Bot

/// Lowercase unpadded RFC 4648 base32, mirroring the blob names.
fn b32encode(text: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let mut acc = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        acc = (acc << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((acc << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn grok_cache(percent: f64, reset_ms: i64, read_ms: i64) -> String {
    format!(
        r#"{{"schemaVersion":3,"value":{{"kind":"present","selectedTeamId":null,"reading":{{"usage":{{"percentUsed":{percent},"nextResetMs":{reset_ms},"isSandTrial":false,"hasNonZeroIncludedLimit":true,"isTeamSeat":false,"onDemand":null,"prepaidBalanceCents":0,"wouldRefuseSend":false,"grokPlanLabel":"Grok Bot Plan","unifiedPlanName":"Premium","readForTeamId":null}},"readAtMs":{read_ms}}},"expiresAtMs":1796417958435}}}}"#
    )
}

struct GrokHome {
    _dir: tempfile::TempDir,
    persist: PathBuf,
    account: String,
}

impl GrokHome {
    fn new(account: &str) -> (Env, Self) {
        let dir = tempfile::tempdir().expect("tempdir");
        let env = Env::set(&[("APPDATA", dir.path().to_str().unwrap())]);
        let persist = dir.path().join("Grok Bot").join("sand-client-persistence");
        std::fs::create_dir_all(&persist).expect("persistence dir");
        let home = GrokHome {
            _dir: dir,
            persist,
            account: account.to_string(),
        };
        home.write_slot();
        (env, home)
    }

    fn key(&self, suffix: &str) -> String {
        format!(
            "{}.blob",
            b32encode(&format!(
                "sand.client.slice.account.{}{}",
                self.account, suffix
            ))
        )
    }

    fn write_slot(&self) {
        let name = format!(
            "{}.blob",
            b32encode("sand.client.slice.client-meta.account-slot")
        );
        // The slot holds the raw account id while the slice key encodes `|`.
        let raw = self.account.replace("%7C", "|");
        std::fs::write(
            self.persist.join(name),
            format!(r#"{{"schemaVersion":1,"value":"{raw}"}}"#),
        )
        .expect("slot");
    }

    fn write_cache(&self, body: &str) {
        std::fs::write(self.persist.join(self.key(".weekly-usage.cache")), body).expect("cache");
    }

    fn write_journal(&self, body: &str) {
        std::fs::write(self.persist.join(self.key(".send-journal")), body).expect("journal");
    }
}

const GROK_ACCOUNT: &str = "google-oauth2%7Cuser_TESTACCT";

#[test]
fn grok_cache_blob_pushes_percent_reset_and_read_at() {
    let (_env, home) = GrokHome::new(GROK_ACCOUNT);
    home.write_cache(&grok_cache(10.79, 1796736587639, 1796331557639));
    home.write_journal(r#"{"schemaVersion":3,"value":{"records":[]}}"#);
    let mut watch = GrokBotWatch::default();
    let signal = watch.tick(at(2026, 11, 15, 3, 0));
    let reading = signal.push.expect("cache push");
    assert_eq!(reading.used, Some(10.79));
    assert_eq!(reading.plan, "Premium");
    assert_eq!(reading.summary, "Weekly usage");
    assert_eq!(reading.details.len(), 1);
    assert_eq!(reading.details[0].label, "Week");
    assert_eq!(
        reading.details[0].reset_at,
        DateTime::from_timestamp_millis(1796736587639)
    );
    assert_eq!(
        reading.observed_at,
        DateTime::from_timestamp_millis(1796331557639)
    );
    // An unchanged cache pushes nothing more.
    let quiet = watch.tick(at(2026, 11, 15, 3, 0));
    assert!(quiet.push.is_none());
}

#[test]
fn grok_journal_touch_triggers_without_a_push() {
    let (_env, home) = GrokHome::new(GROK_ACCOUNT);
    home.write_cache(&grok_cache(10.79, 1796736587639, 1796331557639));
    home.write_journal(r#"{"schemaVersion":3,"value":{"records":[]}}"#);
    let mut watch = GrokBotWatch::default();
    let now = at(2026, 11, 15, 3, 0);
    let first = watch.tick(now);
    assert!(!first.trigger, "a journal present at startup is no trigger");
    let quiet = watch.tick(now);
    assert!(quiet.push.is_none());
    assert!(!quiet.trigger, "an untouched journal is no trigger");
    // A longer journal write changes the stat and becomes a trigger.
    home.write_journal(r#"{"schemaVersion":3,"value":{"records":[]}} "#);
    let signal = watch.tick(now);
    assert!(signal.push.is_none(), "journal alone never pushes");
    assert!(signal.trigger);
}

#[test]
fn grok_malformed_absent_or_oversize_cache_pushes_nothing() {
    // No slot blob here either: the newest cache is picked by mtime.
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = Env::set(&[("APPDATA", dir.path().to_str().unwrap())]);
    let persist = dir.path().join("Grok Bot").join("sand-client-persistence");
    std::fs::create_dir_all(&persist).expect("persistence dir");
    let cache = persist.join(format!(
        "{}.blob",
        b32encode(&format!(
            "sand.client.slice.account.{GROK_ACCOUNT}.weekly-usage.cache"
        ))
    ));
    let mut watch = GrokBotWatch::default();
    let now = at(2026, 11, 15, 3, 0);

    std::fs::write(&cache, "not json").expect("cache");
    assert!(watch.tick(now).push.is_none(), "bad JSON is no push");

    std::fs::write(&cache, r#"{"schemaVersion":3,"value":{"kind":"absent"}}"#).expect("cache");
    assert!(watch.tick(now).push.is_none(), "kind != present is no push");

    std::fs::write(&cache, vec![b'x'; 17 << 10]).expect("cache");
    assert!(watch.tick(now).push.is_none(), "oversize is no push");
}

#[test]
fn grok_cache_parser_shapes_the_reading_like_http() {
    let reading = grokbot::parse_grok_bot_cache(&grok_cache(10.79, 1796736587639, 1796331557639))
        .expect("cache");
    let http = grokbot::parse_grok_bot_usage(
        r#"{"usagePercent":10.79,"nextResetTimestampUtc":"2026-11-20T13:39:47.639Z","cursorPlanName":"Pro"}"#,
    );
    assert!(http.ok());
    assert_eq!(reading.used, http.used);
    assert_eq!(reading.summary, http.summary);
    assert_eq!(reading.details.len(), http.details.len());
    assert_eq!(reading.details[0].label, http.details[0].label);
    assert!(
        grokbot::parse_grok_bot_cache(r#"{"schemaVersion":3,"value":{"kind":"absent"}}"#).is_none()
    );
}
