//! ADR 0001 freshness checks for the direct-HTTP readers.
//!
//! The shared client carries each reader's own per-request deadline; Devin
//! latches `devin version` per installed binary; Command Code reuses its
//! subscriptions for 6 h; Qoder Desktop pushes `main.log` summaries with the
//! line's own observation time. Tests touching `APPDATA` hold one
//! process-wide env lock and restore every override.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, TimeZone, Utc};
use tempfile::TempDir;
use tidemark_quota::readers::qoder::QoderDesktopWatch;
use tidemark_quota::readers::{commandcode, devin, qoder};
use tidemark_quota::time_parse::parse_time;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/http")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|panic| panic!("{}: {panic}", path.display()))
}

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
        .unwrap()
}

async fn blocking<T, F>(f: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f).await.expect("blocking task")
}

async fn hits(server: &MockServer, route: &str) -> usize {
    server
        .received_requests()
        .await
        .expect("received requests")
        .iter()
        .filter(|request| request.url.path() == route)
        .count()
}

// MARK: per-request deadline through the shared client

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_response_fails_near_the_per_request_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sash/api/v2/me/usage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(10))
                .set_body_string("{}"),
        )
        .mount(&server)
        .await;
    let url = format!("{}{}", server.uri(), "/sash/api/v2/me/usage");
    let now = at(2026, 11, 3, 10, 0);
    let started = Instant::now();
    let reading = blocking(move || {
        qoder::qoder_with(&url, "synthetic-token", now, Duration::from_millis(300))
    })
    .await;
    let elapsed = started.elapsed();
    assert!(!reading.ok());
    assert_eq!(reading.detail, "Couldn’t reach openapi.qoder.sh.");
    assert!(
        elapsed < Duration::from_secs(5),
        "a 300 ms deadline took {elapsed:?}"
    );
}

// MARK: Devin version latch

fn counter_lines(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path)
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_version_latches_per_binary_and_gates_http() {
    let dir = tempfile::tempdir().expect("tempdir");
    let counter = dir.path().join("spawns.txt");
    let exe = dir.path().join("devin.cmd");
    std::fs::write(
        &exe,
        format!(
            "@echo off\r\necho spawn>>\"{}\"\r\necho devin 3000.11.3\r\n",
            counter.display()
        ),
    )
    .expect("fake devin");
    assert_eq!(devin::devin_version_for(&exe), "3000.11.3");
    assert_eq!(devin::devin_version_for(&exe), "3000.11.3");
    assert_eq!(
        counter_lines(&counter),
        1,
        "the second read reuses the latch"
    );

    // An upgraded binary (a new mtime) is probed again.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&exe)
        .expect("open fake devin")
        .set_modified(SystemTime::now() + Duration::from_secs(60))
        .expect("bump mtime");
    assert_eq!(devin::devin_version_for(&exe), "3000.11.3");
    assert_eq!(counter_lines(&counter), 2);

    // The latched version gates HTTP, and ok readings carry `now`.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(
            "/exa.seat_management_pb.SeatManagementService/GetUserStatus",
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(fixture("devin_get_user_status.json")),
        )
        .mount(&server)
        .await;
    let base_url = server.uri();
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking({
        let url = base_url.clone();
        move || {
            devin::devin_with(
                &url,
                "synthetic-key",
                "3000.11.3",
                now,
                Duration::from_secs(5),
            )
        }
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.observed_at, Some(now));

    for bad in ["", "3000.11"] {
        let url = base_url.clone();
        let reading = blocking(move || {
            devin::devin_with(&url, "synthetic-key", bad, now, Duration::from_secs(5))
        })
        .await;
        assert!(!reading.ok());
        assert!(
            reading.detail.to_lowercase().contains("version"),
            "{}",
            reading.detail
        );
    }
    assert_eq!(
        hits(
            &server,
            "/exa.seat_management_pb.SeatManagementService/GetUserStatus"
        )
        .await,
        1
    );
}

// MARK: Command Code subscriptions cache

const CC_CREDITS: &str = "/alpha/billing/credits";
const CC_SUBS: &str = "/alpha/billing/subscriptions";
const CC_SUMMARY: &str = "/alpha/usage/summary";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_caches_subscriptions_and_drops_them_on_401() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(CC_CREDITS))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(fixture("commandcode_credits.json")),
        )
        .expect(4)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(CC_SUBS))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(fixture("commandcode_subscriptions.json")),
        )
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(CC_SUMMARY))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(fixture("commandcode_summary.json")),
        )
        .expect(2)
        .mount(&server)
        .await;
    let base = server.uri();
    // A key no other test uses, so the process-wide cache starts empty here.
    let key = "freshness-cache-key";
    let t0 = at(2026, 11, 3, 1, 0);

    let first = blocking({
        let base = base.clone();
        move || commandcode::command_code_with_timeout(key, &base, t0, Duration::from_secs(5))
    })
    .await;
    assert!(first.ok(), "{}", first.detail);
    assert_eq!(first.plan, "Go");
    assert_eq!(first.observed_at, Some(t0));

    let second = blocking({
        let base = base.clone();
        move || {
            commandcode::command_code_with_timeout(
                key,
                &base,
                t0 + chrono::Duration::hours(1),
                Duration::from_secs(5),
            )
        }
    })
    .await;
    assert!(second.ok(), "{}", second.detail);
    assert_eq!(hits(&server, CC_SUBS).await, 1);
    assert_eq!(hits(&server, CC_CREDITS).await, 2);

    // A 401 on the summary (fetched every read) drops the cached plan, so the
    // next read fetches subscriptions again. The priority makes this mock win
    // over the 200 mounted above.
    Mock::given(method("GET"))
        .and(path(CC_SUMMARY))
        .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
        .with_priority(1)
        .expect(2)
        .mount(&server)
        .await;
    let third = blocking({
        let base = base.clone();
        move || {
            commandcode::command_code_with_timeout(
                key,
                &base,
                t0 + chrono::Duration::hours(2),
                Duration::from_secs(5),
            )
        }
    })
    .await;
    assert!(third.ok(), "{}", third.detail);
    assert_eq!(hits(&server, CC_SUBS).await, 1);

    let fourth = blocking({
        let base = base.clone();
        move || {
            commandcode::command_code_with_timeout(
                key,
                &base,
                t0 + chrono::Duration::hours(3),
                Duration::from_secs(5),
            )
        }
    })
    .await;
    assert!(fourth.ok(), "{}", fourth.detail);
    assert_eq!(hits(&server, CC_SUBS).await, 2);
}

// MARK: Qoder Desktop log watch

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn lock_env() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

struct TestHome {
    _dir: TempDir,
    _guard: MutexGuard<'static, ()>,
    old_appdata: Option<OsString>,
    old_support: Option<OsString>,
}

impl TestHome {
    fn new() -> Self {
        let guard = lock_env();
        let dir = tempfile::tempdir().expect("temp home");
        let old_appdata = std::env::var_os("APPDATA");
        let old_support = std::env::var_os("TIDEMARK_DATA_DIR");
        std::env::set_var("APPDATA", dir.path());
        std::env::set_var("TIDEMARK_DATA_DIR", dir.path().join("support"));
        TestHome {
            _dir: dir,
            _guard: guard,
            old_appdata,
            old_support,
        }
    }

    fn home(&self) -> PathBuf {
        self._dir.path().to_path_buf()
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        match &self.old_appdata {
            Some(value) => std::env::set_var("APPDATA", value),
            None => std::env::remove_var("APPDATA"),
        }
        match &self.old_support {
            Some(value) => std::env::set_var("TIDEMARK_DATA_DIR", value),
            None => std::env::remove_var("TIDEMARK_DATA_DIR"),
        }
    }
}

fn session_log(home: &TestHome, name: &str) -> PathBuf {
    let dir = home
        .home()
        .join("com.qoder.app.stable")
        .join("logs")
        .join(name);
    std::fs::create_dir_all(&dir).expect("session dir");
    dir.join("main.log")
}

fn summary_line(
    ts: &str,
    status: u16,
    user_pct: f64,
    total: f64,
    used: f64,
    exceeded: bool,
) -> String {
    format!(
        "[{ts}] [INFO] [main] [Auth] [AccountUsage] 用量响应摘要 {{\"operation\":\"account.getQuotaUsage\",\"requestId\":\"req-1\",\"method\":\"GET\",\"path\":\"/sash/api/v2/me/usage\",\"status\":{status},\"qoderUsage\":{{\"userType\":\"personal_professional_trial\",\"usageType\":\"credits\",\"expiresAt\":1794682223610,\"totalUsagePercentage\":0.38,\"isQuotaExceeded\":{},\"userQuota\":{{\"percentage\":{user_pct},\"total\":{total},\"used\":{used},\"remaining\":85,\"unit\":\"credits\"}},\"addOnQuota\":{{\"percentage\":0.04,\"total\":300,\"used\":12,\"remaining\":288,\"unit\":\"credits\"}}}}}}",
        if exceeded { "true" } else { "false" },
    )
}

fn append(path: &std::path::Path, text: &str) {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open log")
        .write_all(text.as_bytes())
        .expect("append log");
}

#[test]
fn qoder_desktop_pushes_newest_complete_summary() {
    let home = TestHome::new();
    let log = session_log(&home, "20261128-100000.000-1-aaaa");
    let t1 = "2026-11-28T10:00:01.000Z";
    let t2 = "2026-11-28T10:00:02.000Z";
    std::fs::write(
        &log,
        summary_line(t1, 200, 0.72, 300.0, 215.0, false)
            + "\n"
            + &summary_line(t2, 200, 0.5, 300.0, 150.0, false)
            + "\n",
    )
    .expect("write log");
    let mut watch = QoderDesktopWatch::default();
    let now = parse_time("2026-11-28T10:01:00Z").expect("tick time");

    // The newest complete line wins, stamped with its own timestamp.
    let signal = watch.tick(now);
    let reading = signal.push.expect("first push");
    assert!(!signal.trigger);
    assert_eq!(reading.used, Some(50.0));
    assert_eq!(reading.plan, "Pro Trial");
    assert_eq!(reading.observed_at, parse_time(t2));
    assert_eq!(watch.tick(now).push, None, "nothing new, no re-push");

    // An appended newer line pushes again.
    let t3 = "2026-11-28T10:00:03.000Z";
    append(
        &log,
        &(summary_line(t3, 200, 0.25, 300.0, 75.0, false) + "\n"),
    );
    let pushed = watch.tick(now).push.expect("newer push");
    assert_eq!(pushed.used, Some(25.0));
    assert_eq!(pushed.observed_at, parse_time(t3));

    // A half-written line is not parsed until it completes.
    let t4 = "2026-11-28T10:00:04.000Z";
    let whole = summary_line(t4, 200, 0.1, 300.0, 30.0, false) + "\n";
    let cut = whole.find("\"qoderUsage\"").expect("split point");
    append(&log, &whole[..cut]);
    assert_eq!(watch.tick(now).push, None, "partial line waits");
    append(&log, &whole[cut..]);
    let completed = watch.tick(now).push.expect("completed push");
    assert_eq!(completed.used, Some(10.0));
    assert_eq!(completed.observed_at, parse_time(t4));

    // A non-200 summary is ignored.
    let t5 = "2026-11-28T10:00:05.000Z";
    append(
        &log,
        &(summary_line(t5, 500, 0.9, 300.0, 270.0, false) + "\n"),
    );
    assert_eq!(watch.tick(now).push, None, "non-200 ignored");

    // A newer session dir replaces the tracked file, but only on rescan.
    let log_b = session_log(&home, "20261128-110000.000-2-bbbb");
    let t6 = "2026-11-28T11:00:00.000Z";
    std::fs::write(
        &log_b,
        summary_line(t6, 200, 0.9, 300.0, 270.0, false) + "\n",
    )
    .expect("write session b");
    assert_eq!(watch.tick(now).push, None, "rescan is gated");
    let later = now + chrono::Duration::seconds(11);
    let switched = watch.tick(later).push.expect("session switch");
    assert_eq!(switched.used, Some(90.0));
    assert_eq!(switched.observed_at, parse_time(t6));
}

#[test]
fn qoder_desktop_reads_only_the_tail_and_resets_on_truncation() {
    let home = TestHome::new();
    let log = session_log(&home, "20261128-120000.000-3-cccc");
    let mut big = String::new();
    for i in 0..700 {
        big.push_str(&format!(
            "[2026-11-28T11:59:{:02}.000Z] [INFO] [main] filler line {i:04} padding padding padding padding padding padding padding padding\n",
            i % 60
        ));
    }
    assert!(big.len() > 70 * 1024, "growth clears 64 KiB");
    let t = "2026-11-28T12:00:00.500Z";
    big.push_str(&(summary_line(t, 200, 0.72, 300.0, 215.0, false) + "\n"));
    std::fs::write(&log, &big).expect("write big log");

    // The first sight starts from the last 64 KiB and still finds the summary.
    let mut watch = QoderDesktopWatch::default();
    let now = parse_time("2026-11-28T12:01:00Z").expect("tick time");
    let pushed = watch.tick(now).push.expect("tail push");
    assert_eq!(pushed.used, Some(72.0));
    assert_eq!(pushed.observed_at, parse_time(t));

    // A truncated replacement resets and reads from the new tail.
    let t2 = "2026-11-28T12:02:00.000Z";
    std::fs::write(&log, summary_line(t2, 200, 0.5, 300.0, 150.0, false) + "\n")
        .expect("truncate log");
    let reset = watch.tick(now).push.expect("reset push");
    assert_eq!(reset.used, Some(50.0));
    assert_eq!(reset.observed_at, parse_time(t2));
}
