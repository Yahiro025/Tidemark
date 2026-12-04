//! P11 HTTP and DPAPI reader checks.
//!
//! Every HTTP reader gets the same matrix over `wiremock`: 200, 400, 401, 429
//! with and without `Retry-After`, malformed JSON, and a timeout. The named
//! tests pin the porting rules the plan calls out: Devin's version gate, Command
//! Code's partial failures, Grok Bot's read-only safe storage, Qoder's DPAPI
//! key, Codex's live-over-rollout preference, the rollout tail's UTF-16 BOM,
//! 256 KiB window and truncated final line, and the optional banked-reset count.
//!
//! Fixtures under `tests/fixtures/http/` are synthetic: no real token, cookie,
//! or DPAPI blob appears in any of them.

use std::cell::Cell;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use chrono::{DateTime, TimeZone, Utc};
use tidemark_quota::readers::{codex, codex_tail, commandcode, devin, grokbot, qoder};
use tidemark_quota::safe_storage;
use tidemark_quota::ResetCreditStatus;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/http")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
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

async fn mount(server: &MockServer, method_name: &str, route: &str, status: u16, body: &str) {
    Mock::given(method(method_name))
        .and(path(route))
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .mount(server)
        .await;
}

async fn mount_retry_after(server: &MockServer, route: &str, retry_after: &str) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", retry_after)
                .set_body_string("{}"),
        )
        .mount(server)
        .await;
}

async fn request_count(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .expect("received requests")
        .len()
}

// MARK: Devin

const DEVIN_PATH: &str = "/exa.seat_management_pb.SeatManagementService/GetUserStatus";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_200_reads_plan_usage() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        DEVIN_PATH,
        200,
        &fixture("devin_get_user_status.json"),
    )
    .await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.used, Some(34.0));
    assert_eq!(reading.plan, "Pro");
    assert!(reading.detail.contains("week 34%"), "{}", reading.detail);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_posts_the_released_cli_metadata() {
    let server = MockServer::start().await;
    let expected = serde_json::json!({
        "metadata": {
            "apiKey": "synthetic-key",
            "ideName": "devin-cli",
            "ideType": "chisel",
            "ideVersion": "3000.11.3",
            "extensionName": "chisel",
            "extensionVersion": "3000.11.3",
            "locale": "en",
            "os": "windows",
            "userJwt": ""
        }
    });
    Mock::given(method("POST"))
        .and(path(DEVIN_PATH))
        .and(header("connect-protocol-version", "1"))
        .and(body_json(expected))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(fixture("devin_get_user_status.json")),
        )
        .mount(&server)
        .await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_400_is_a_request_failure() {
    let server = MockServer::start().await;
    mount(&server, "POST", DEVIN_PATH, 400, "{}").await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(!reading.ok());
    assert_eq!(reading.detail, "Devin's server answered 400.");
    assert!(!reading.detail.to_lowercase().contains("sign in"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_401_is_a_sign_in_failure() {
    let server = MockServer::start().await;
    mount(&server, "POST", DEVIN_PATH, 401, "{}").await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert_eq!(
        reading.detail,
        "Devin's sign-in was refused — sign in again."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_429_without_retry_after_backs_off() {
    let server = MockServer::start().await;
    mount(&server, "POST", DEVIN_PATH, 429, "{}").await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(reading.detail.contains("Devin is limiting usage checks"));
    assert!(reading.detail.contains("five minutes"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_429_with_retry_after_backs_off() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(DEVIN_PATH))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "600")
                .set_body_string("{}"),
        )
        .mount(&server)
        .await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(reading.detail.contains("Devin is limiting usage checks"));
    assert!(reading.detail.contains("10 minutes"), "{}", reading.detail);
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_malformed_json() {
    let server = MockServer::start().await;
    mount(&server, "POST", DEVIN_PATH, 200, "not json").await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_secs(5),
        )
    })
    .await;
    assert_eq!(reading.detail, "Devin's answer couldn't be read.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_wiremock_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(DEVIN_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string(fixture("devin_get_user_status.json")),
        )
        .mount(&server)
        .await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    let reading = blocking(move || {
        devin::devin_with(
            &url,
            "synthetic-key",
            "3000.11.3",
            now,
            Duration::from_millis(100),
        )
    })
    .await;
    assert_eq!(reading.detail, "Couldn't reach Devin's server.");
}

#[test]
fn devin_version_ignores_build_hash() {
    assert_eq!(
        devin::parse_devin_version("devin 3000.11.3 (9c803229faa4)\r\n"),
        Some("3000.11.3".to_string())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devin_unknown_version_fails_before_http() {
    let server = MockServer::start().await;
    let url = server.uri();
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 13, 12, 0);
    for version in ["", "9c803229faa4", "3000.11"] {
        let url = url.clone();
        let reading = blocking(move || {
            devin::devin_with(&url, "synthetic-key", version, now, Duration::from_secs(5))
        })
        .await;
        assert!(!reading.ok());
        assert!(
            reading.detail.to_lowercase().contains("version"),
            "{}",
            reading.detail
        );
    }
    assert_eq!(request_count(&server).await, 0);
}

// MARK: Command Code

const CC_CREDITS: &str = "/alpha/billing/credits";
const CC_SUBS: &str = "/alpha/billing/subscriptions";
const CC_SUMMARY: &str = "/alpha/usage/summary";

async fn mount_command_code_200(server: &MockServer) {
    mount(
        server,
        "GET",
        CC_CREDITS,
        200,
        &fixture("commandcode_credits.json"),
    )
    .await;
    mount(
        server,
        "GET",
        CC_SUBS,
        200,
        &fixture("commandcode_subscriptions.json"),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_200_maps_the_windows() {
    let server = MockServer::start().await;
    mount_command_code_200(&server).await;
    mount(&server, "GET", CC_SUMMARY, 404, "{}").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.plan, "Go");
    assert_eq!(reading.windows.len(), 2);
    assert_eq!(reading.details[2].value, "8.39 remaining");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_400() {
    let server = MockServer::start().await;
    mount(&server, "GET", CC_CREDITS, 400, "{}").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(reading.detail, "api.commandcode.ai answered 400.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_401() {
    let server = MockServer::start().await;
    mount(&server, "GET", CC_CREDITS, 401, "{}").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(
        reading.detail,
        "Command Code refused your sign-in — run commandcode login to sign in again."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_429_without_retry_after() {
    let server = MockServer::start().await;
    mount(&server, "GET", CC_CREDITS, 429, "{}").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 10, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert!(reading
        .detail
        .contains("Command Code is limiting usage checks"));
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_429_with_retry_after() {
    let server = MockServer::start().await;
    mount_retry_after(&server, CC_CREDITS, "600").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 10, 0);
    let first = {
        let base = base.clone();
        blocking(move || {
            commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
        })
        .await
    };
    assert!(first.detail.contains("10 minutes"), "{}", first.detail);
    let second = blocking(move || {
        commandcode::command_code_with_timeout(
            "test-key",
            &base,
            now + chrono::Duration::minutes(1),
            Duration::from_secs(5),
        )
    })
    .await;
    assert!(second
        .detail
        .contains("Command Code is limiting usage checks"));
    assert_eq!(request_count(&server).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_malformed_json() {
    let server = MockServer::start().await;
    mount(&server, "GET", CC_CREDITS, 200, "not json").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(reading.detail, "Command Code’s answer couldn’t be read.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_wiremock_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(CC_CREDITS))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string(fixture("commandcode_credits.json")),
        )
        .mount(&server)
        .await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_millis(100))
    })
    .await;
    assert_eq!(reading.detail, "Couldn’t reach api.commandcode.ai.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_summary_failure_keeps_credits() {
    let server = MockServer::start().await;
    mount_command_code_200(&server).await;
    mount(&server, "GET", CC_SUMMARY, 500, "{}").await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 3, 1, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.plan, "Go");
    assert!(!reading.windows.iter().any(|w| w.label == "month"));
    let month = reading
        .details
        .iter()
        .find(|d| d.label == "Month")
        .expect("Month detail");
    assert_eq!(month.value, "8.39 remaining");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commandcode_month_window_uses_total_cost() {
    let server = MockServer::start().await;
    // The live-account vector: spend plus the small remaining balance.
    let credits = r#"{"credits":{"monthlyCredits":0.0994464285,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0,"cap":3,"resetAt":0},"weekly":{"used":0,"cap":6,"resetAt":0}}}"#;
    mount(&server, "GET", CC_CREDITS, 200, credits).await;
    mount(
        &server,
        "GET",
        CC_SUBS,
        200,
        &fixture("commandcode_subscriptions.json"),
    )
    .await;
    mount(
        &server,
        "GET",
        CC_SUMMARY,
        200,
        &fixture("commandcode_summary.json"),
    )
    .await;
    let base = server.uri();
    tidemark_quota::backoff::clear_backoff(&base);
    let now = at(2026, 11, 20, 12, 0);
    let reading = blocking(move || {
        commandcode::command_code_with_timeout("test-key", &base, now, Duration::from_secs(5))
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.windows.len(), 3);
    assert_eq!(reading.windows[2].label, "month");
    assert_eq!(reading.details[2].label, "Month");
    assert_eq!(reading.details[2].value, "99% used");
    assert!(reading.details[2].reset_at.is_some());
}

// MARK: Grok Bot

const GROK_PATH: &str = "/aiserver.v1.DashboardService/GetSandUsageStatus";

/// An unsigned JWT carrying only `exp`, enough for the reader's in-memory
/// expiry check. Base64url without padding, per RFC 7519.
fn test_jwt(exp: i64) -> String {
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = engine.encode(br#"{"alg":"none","typ":"JWT"}"#);
    let payload = engine.encode(format!(r#"{{"exp":{exp}}}"#));
    format!("{header}.{payload}.unsigned")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_200() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        GROK_PATH,
        200,
        &fixture("grokbot_usage.json"),
    )
    .await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert!(!reading.sign_in_expired);
    assert_eq!(reading.used, Some(95.54793));
    assert_eq!(reading.plan, "Pro");
    assert_eq!(reading.details[0].value, "96% used");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_expired_jwt_flags_sign_in_without_a_request() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        GROK_PATH,
        200,
        &fixture("grokbot_usage.json"),
    )
    .await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let token = test_jwt(now.timestamp() - 3600);
    let reading =
        blocking(move || grokbot::grok_bot_with(&url, &token, now, Duration::from_secs(5))).await;
    assert!(reading.sign_in_expired);
    assert_eq!(
        reading.detail,
        "Grok Bot’s sign-in has expired — open Grok Bot to renew it."
    );
    assert_eq!(request_count(&server).await, 0, "an expired token hit HTTP");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_400() {
    let server = MockServer::start().await;
    mount(&server, "POST", GROK_PATH, 400, "{}").await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(reading.detail, "api2.cursor.sh answered 400.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_401() {
    let server = MockServer::start().await;
    mount(&server, "POST", GROK_PATH, 401, "{}").await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(
        reading.detail,
        "api2.cursor.sh refused Grok Bot’s sign-in — open Grok Bot to renew it."
    );
    assert!(reading.sign_in_expired, "a refusal must ask for renewal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_429_without_retry_after() {
    let server = MockServer::start().await;
    mount(&server, "POST", GROK_PATH, 429, "{}").await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert!(reading
        .detail
        .contains("api2.cursor.sh is limiting usage checks"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_429_with_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(GROK_PATH))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "600")
                .set_body_string("{}"),
        )
        .mount(&server)
        .await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert!(reading
        .detail
        .contains("api2.cursor.sh is limiting usage checks"));
    assert!(reading.detail.contains("10 minutes"), "{}", reading.detail);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_malformed_json() {
    let server = MockServer::start().await;
    mount(&server, "POST", GROK_PATH, 200, "not json").await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_secs(5))
    })
    .await;
    assert_eq!(reading.detail, "Grok Bot’s answer couldn’t be read.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_wiremock_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(GROK_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string(fixture("grokbot_usage.json")),
        )
        .mount(&server)
        .await;
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || {
        grokbot::grok_bot_with(&url, "synthetic-token", now, Duration::from_millis(100))
    })
    .await;
    assert_eq!(reading.detail, "Couldn’t reach api2.cursor.sh.");
}

/// Deterministic bytes for a test vector. Built by a function instead of an
/// array literal so static analysis does not read the fixture as a shipped key
/// or nonce.
fn test_bytes<const N: usize>(seed: u8) -> [u8; N] {
    std::array::from_fn(|i| seed.wrapping_add(i as u8))
}

fn write_grok_bot_home(home: &Path, token: &str) -> PathBuf {
    let key = test_bytes::<32>(0x33);
    let sealed =
        safe_storage::encrypt_chromium_v10(&key, &test_bytes::<12>(0x11), token.as_bytes())
            .expect("seal");
    let sealed_text = base64::engine::general_purpose::STANDARD.encode(sealed);
    let accounts = serde_json::json!({
        "active": "acct-1",
        "accounts": { "acct-1": { "cursor-access-token": sealed_text } }
    });
    let secrets = serde_json::json!({ "cursor-accounts": accounts.to_string() });
    let secrets_path = home.join("sand-secrets.json");
    std::fs::write(&secrets_path, secrets.to_string()).expect("secrets");

    let wrapped = safe_storage::protect_dpapi(&key).expect("protect");
    let mut encoded = b"DPAPI".to_vec();
    encoded.extend_from_slice(&wrapped);
    let local_state = serde_json::json!({
        "os_crypt": {
            "encrypted_key": base64::engine::general_purpose::STANDARD.encode(encoded)
        }
    });
    std::fs::write(home.join("Local State"), local_state.to_string()).expect("local state");
    secrets_path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grokbot_reads_safe_storage_without_refresh() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(GROK_PATH))
        .and(header("authorization", "Bearer synthetic-grok-token"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fixture("grokbot_usage.json")))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().expect("tempdir");
    let secrets = write_grok_bot_home(dir.path(), "synthetic-grok-token");
    let before = std::fs::read(&secrets).expect("read before");
    let url = format!("{}{}", server.uri(), GROK_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let home = dir.path().to_path_buf();
    let secrets_path = secrets.clone();
    let now = at(2026, 10, 31, 10, 0);
    let reading = blocking(move || grokbot::grok_bot_at(&secrets_path, &home, &url, now)).await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.used, Some(95.54793));
    let after = std::fs::read(&secrets).expect("read after");
    assert_eq!(before, after, "the secrets file must never be rewritten");
    assert_eq!(request_count(&server).await, 1);
}

// MARK: Qoder

const QODER_PATH: &str = "/sash/api/v2/me/usage";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_200() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        QODER_PATH,
        200,
        &fixture("qoder_usage.json"),
    )
    .await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.used, Some(72.0));
    assert_eq!(reading.plan, "Pro Trial");
    assert_eq!(reading.details.len(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_400() {
    let server = MockServer::start().await;
    mount(&server, "GET", QODER_PATH, 400, "{}").await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.detail, "openapi.qoder.sh answered 400.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_401() {
    let server = MockServer::start().await;
    mount(&server, "GET", QODER_PATH, 401, "{}").await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert_eq!(
        reading.detail,
        "openapi.qoder.sh refused Qoder’s sign-in — open Qoder to renew it."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_429_without_retry_after() {
    let server = MockServer::start().await;
    mount(&server, "GET", QODER_PATH, 429, "{}").await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert!(reading.detail.contains("Qoder is limiting usage checks"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_429_with_retry_after() {
    let server = MockServer::start().await;
    mount_retry_after(&server, QODER_PATH, "600").await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert!(reading.detail.contains("Qoder is limiting usage checks"));
    assert!(reading.detail.contains("10 minutes"), "{}", reading.detail);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_malformed_json() {
    let server = MockServer::start().await;
    mount(&server, "GET", QODER_PATH, 200, "not json").await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading =
        blocking(move || qoder::qoder_with(&url, "synthetic-token", now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.detail, "Qoder’s answer couldn’t be read.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_wiremock_timeout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(QODER_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string(fixture("qoder_usage.json")),
        )
        .mount(&server)
        .await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let now = at(2026, 11, 3, 10, 0);
    let reading = blocking(move || {
        qoder::qoder_with(&url, "synthetic-token", now, Duration::from_millis(100))
    })
    .await;
    assert_eq!(reading.detail, "Couldn’t reach openapi.qoder.sh.");
}

fn write_qoder_home(home: &Path, key: &[u8; 32]) -> (PathBuf, PathBuf) {
    let sealed = safe_storage::encrypt_chromium_v10(
        key,
        &test_bytes::<12>(0x22),
        br#"{"token":"synthetic-qoder-token","expiresAt":1794682223610}"#,
    )
    .expect("seal");
    let auth = home.join("auth.v1.dat");
    std::fs::write(&auth, sealed).expect("auth");
    (auth, home.join("Local State"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qoder_v10_requires_the_dpapi_key() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        QODER_PATH,
        200,
        &fixture("qoder_usage.json"),
    )
    .await;
    let url = format!("{}{}", server.uri(), QODER_PATH);
    tidemark_quota::backoff::clear_backoff(&url);
    let dir = tempfile::tempdir().expect("tempdir");
    let key = test_bytes::<32>(0x42);
    let (auth, local_state) = write_qoder_home(dir.path(), &key);
    let now = at(2026, 11, 3, 10, 0);

    // No Local State: the DPAPI key is missing, so no token and no HTTP call.
    {
        let auth = auth.clone();
        let local_state = local_state.clone();
        let url = url.clone();
        let reading = blocking(move || qoder::qoder_at(&auth, &local_state, &url, now)).await;
        assert!(!reading.ok());
        assert!(
            reading.detail.contains("key file couldn’t be read"),
            "{}",
            reading.detail
        );
    }
    assert_eq!(request_count(&server).await, 0);

    // A Local State without the DPAPI prefix cannot unwrap the v10 blob.
    std::fs::write(
        &local_state,
        r#"{"os_crypt":{"encrypted_key":"bm90IGRwYXBp"}}"#,
    )
    .expect("local state");
    {
        let auth = auth.clone();
        let local_state = local_state.clone();
        let url = url.clone();
        let reading = blocking(move || qoder::qoder_at(&auth, &local_state, &url, now)).await;
        assert!(!reading.ok());
        assert!(
            reading.detail.contains("holds no DPAPI key"),
            "{}",
            reading.detail
        );
    }
    assert_eq!(request_count(&server).await, 0);

    // The real DPAPI key opens the blob and the token reaches the request.
    let wrapped = safe_storage::protect_dpapi(&key).expect("protect");
    let mut encoded = b"DPAPI".to_vec();
    encoded.extend_from_slice(&wrapped);
    let document = serde_json::json!({
        "os_crypt": {
            "encrypted_key": base64::engine::general_purpose::STANDARD.encode(encoded)
        }
    });
    std::fs::write(&local_state, document.to_string()).expect("local state");
    let reading = blocking(move || qoder::qoder_at(&auth, &local_state, &url, now)).await;
    assert!(reading.ok(), "{}", reading.detail);
    assert_eq!(reading.used, Some(72.0));
    assert_eq!(request_count(&server).await, 1);
}

// MARK: Codex

const CODEX_USAGE: &str = "/backend-api/wham/usage";
const CODEX_RESETS: &str = "/backend-api/wham/rate-limit-reset-credits";

fn rollout_line(used: f64) -> String {
    format!(
        r#"{{"timestamp":"2026-11-15T00:00:00Z","type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":1795020626}}}}}}}}"#
    )
}

fn codex_home_with_rollout(used: f64) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let sessions = dir
        .path()
        .join("sessions")
        .join("2026")
        .join("11")
        .join("15");
    std::fs::create_dir_all(&sessions).expect("sessions");
    std::fs::write(
        sessions.join("rollout-test.jsonl"),
        rollout_line(used) + "\n",
    )
    .expect("rollout");
    std::fs::write(
        dir.path().join("auth.json"),
        r#"{"auth_mode":"chatgpt","tokens":{"access_token":"synthetic-token","account_id":"acct-1"}}"#,
    )
    .expect("auth");
    dir
}

async fn mount_codex_usage(server: &MockServer) {
    mount(
        server,
        "GET",
        CODEX_USAGE,
        200,
        &fixture("codex_usage.json"),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_200_prefers_live_usage() {
    let server = MockServer::start().await;
    mount_codex_usage(&server).await;
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("auth.json"),
        r#"{"tokens":{"access_token":"synthetic-token","account_id":"acct-1"}}"#,
    )
    .expect("auth");
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(100.0));
    assert_eq!(reading.windows[0].used, 32.0);
    assert_eq!(reading.details[2].label, "Credits");
    assert!(!reading.sign_in_expired);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_400_falls_back_to_rollout() {
    let server = MockServer::start().await;
    mount(&server, "GET", CODEX_USAGE, 400, "{}").await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_401_falls_back_to_rollout() {
    let server = MockServer::start().await;
    mount(&server, "GET", CODEX_USAGE, 401, "{}").await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
    assert!(reading.sign_in_expired, "401 must ask for renewal");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_expired_jwt_flags_fallback_and_skips_http() {
    let server = MockServer::start().await;
    mount_codex_usage(&server).await;
    let dir = codex_home_with_rollout(41.0);
    // Payload {"exp":1700000000}: 2023, so expired at the 2026 test clock.
    std::fs::write(
        dir.path().join("auth.json"),
        r#"{"tokens":{"access_token":"eyJhbGciOiJub25lIn0.eyJleHAiOjE3MDAwMDAwMDB9.x","account_id":"acct-1"}}"#,
    )
    .expect("auth");
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
    assert!(reading.sign_in_expired);
    assert_eq!(request_count(&server).await, 0, "expired token hit HTTP");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_429_falls_back_to_rollout() {
    let server = MockServer::start().await;
    mount(&server, "GET", CODEX_USAGE, 429, "{}").await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_429_with_retry_after_falls_back_to_rollout() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(CODEX_USAGE))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "600")
                .set_body_string("{}"),
        )
        .mount(&server)
        .await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_malformed_json_falls_back() {
    let server = MockServer::start().await;
    mount(&server, "GET", CODEX_USAGE, 200, "not json").await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(41.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_wiremock_timeout_falls_back() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(CODEX_USAGE))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string(fixture("codex_usage.json")),
        )
        .mount(&server)
        .await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading = blocking(move || {
        codex::codex_at_with_timeout(&home, &url, now, Duration::from_millis(100))
    })
    .await;
    assert_eq!(reading.used, Some(41.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_live_usage_wins_over_rollout() {
    let server = MockServer::start().await;
    mount_codex_usage(&server).await;
    let dir = codex_home_with_rollout(41.0);
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    assert_eq!(reading.used, Some(100.0));
    assert_ne!(reading.used, Some(41.0));
}

#[test]
fn codex_rollout_tail_handles_utf16_bom() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("rollout.jsonl");
    let text = format!("{}\r\n", rollout_line(37.5));
    let mut bytes = vec![0xFFu8, 0xFE];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, bytes).expect("utf16 rollout");
    let reading = codex_tail::rollout_limits(&path, at(2026, 11, 15, 1, 30))
        .expect("scan")
        .expect("reading");
    assert_eq!(reading.used, Some(37.5));
}

#[test]
fn codex_tail_ignores_truncated_final_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("rollout.jsonl");
    let text = format!(
        "{}\n{}",
        rollout_line(37.5),
        r#"{"payload":{"rate_limits":{"primary":{"used_percent":4"#
    );
    std::fs::write(&path, text).expect("rollout");
    let reading = codex_tail::rollout_limits(&path, at(2026, 11, 15, 1, 30))
        .expect("scan")
        .expect("reading");
    assert_eq!(reading.used, Some(37.5));
}

struct CountingReader<'a> {
    file: &'a std::fs::File,
    bytes: Cell<u64>,
    max_read: Cell<usize>,
}

impl codex_tail::ReaderAt for CountingReader<'_> {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
        self.bytes.set(self.bytes.get() + buf.len() as u64);
        self.max_read.set(self.max_read.get().max(buf.len()));
        codex_tail::ReaderAt::read_at(self.file, buf, offset)
    }
}

#[test]
fn codex_tail_stops_at_256_kib() {
    const SIZE: u64 = 300 * 1024 * 1024;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("rollout-large.jsonl");
    let mut file = std::fs::File::create(&path).expect("create");
    file.set_len(SIZE).expect("sparse length");
    let tail = rollout_line(37.5) + "\n";
    let filler_len = 200_000usize;
    let start = SIZE - (tail.len() + filler_len) as u64;
    // The line must be terminated at its start too; the sparse prefix is zeros.
    file.seek(SeekFrom::Start(start - 1)).expect("seek");
    file.write_all(b"\n").expect("leading terminator");
    file.seek(SeekFrom::Start(start)).expect("seek");
    file.write_all(tail.as_bytes()).expect("accepted line");
    let mut filler = Vec::with_capacity(filler_len);
    while filler.len() < filler_len {
        filler.extend_from_slice(
            b"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n",
        );
    }
    filler.truncate(filler_len);
    if filler.last() != Some(&b'\n') {
        let last = filler.len() - 1;
        filler[last] = b'\n';
    }
    file.write_all(&filler).expect("filler");
    file.sync_all().expect("sync");
    drop(file);

    let file = std::fs::File::open(&path).expect("open");
    let counting = CountingReader {
        file: &file,
        bytes: Cell::new(0),
        max_read: Cell::new(0),
    };
    let started = Instant::now();
    let reading = codex_tail::last_rate_limits(
        &counting,
        SIZE as i64,
        at(2026, 11, 15, 1, 30),
        codex_tail::CODEX_TAIL_WINDOW,
        codex_tail::CODEX_LINE_CAP,
    )
    .expect("scan")
    .expect("reading");
    let elapsed = started.elapsed();
    assert_eq!(reading.used, Some(37.5));
    assert!(
        counting.bytes.get() <= 256 * 1024,
        "read {} bytes from the tail",
        counting.bytes.get()
    );
    assert!(
        counting.max_read.get() <= 256 * 1024,
        "one read asked for {} bytes",
        counting.max_read.get()
    );
    assert!(elapsed < Duration::from_millis(500), "took {elapsed:?}");
    eprintln!(
        "codex tail 300 MB: {elapsed:?}, {} bytes read",
        counting.bytes.get()
    );
}

async fn codex_reading_with_reset_endpoint(
    status: u16,
    body: &str,
) -> (tidemark_quota::Reading, usize) {
    let server = MockServer::start().await;
    mount_codex_usage(&server).await;
    mount(&server, "GET", CODEX_RESETS, status, body).await;
    let dir = tempfile::tempdir().expect("tempdir");
    // Wiremock can reuse a freed port between these cases, so a distinct
    // account keeps the reset cache from answering the next case.
    static NEXT_ACCOUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let account = NEXT_ACCOUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::fs::write(
        dir.path().join("auth.json"),
        format!(
            r#"{{"tokens":{{"access_token":"synthetic-token","account_id":"acct-{account}"}}}}"#
        ),
    )
    .expect("auth");
    let url = format!("{}{}", server.uri(), CODEX_USAGE);
    let home = dir.path().to_path_buf();
    let now = at(2026, 11, 15, 1, 30);
    let reading =
        blocking(move || codex::codex_at_with_timeout(&home, &url, now, Duration::from_secs(5)))
            .await;
    let count = request_count(&server).await;
    (reading, count)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn banked_reset_count_is_optional_and_never_fabricated() {
    // The follow-up failing leaves the status unavailable and adds no row.
    let (reading, count) = codex_reading_with_reset_endpoint(500, "{}").await;
    assert_eq!(count, 2);
    let credits = reading.reset_credits.expect("reset credits");
    assert_eq!(credits.status, ResetCreditStatus::Unavailable);
    assert!(credits.grants.is_empty());
    assert!(!reading.details.iter().any(|d| d.label == "Banked resets"));

    // A successful zero is a real answer and shows "0 available".
    let (reading, _) = codex_reading_with_reset_endpoint(200, r#"{"available_count":0}"#).await;
    let credits = reading.reset_credits.expect("reset credits");
    assert_eq!(credits.status, ResetCreditStatus::Available);
    assert!(credits.grants.is_empty());
    assert!(reading
        .details
        .iter()
        .any(|d| d.label == "Banked resets" && d.value == "0 available"));

    // A successful count becomes one unknown-kind grant.
    let (reading, _) =
        codex_reading_with_reset_endpoint(200, &fixture("codex_reset_credits.json")).await;
    let credits = reading.reset_credits.expect("reset credits");
    assert_eq!(credits.status, ResetCreditStatus::Available);
    assert_eq!(credits.grants.len(), 1);
    assert_eq!(credits.grants[0].count, 3);
    assert!(reading
        .details
        .iter()
        .any(|d| d.label == "Banked resets" && d.value == "3 available"));

    // A body without available_count is not a count, so nothing is fabricated.
    let (reading, _) = codex_reading_with_reset_endpoint(200, r#"{"credits":[]}"#).await;
    let credits = reading.reset_credits.expect("reset credits");
    assert_eq!(credits.status, ResetCreditStatus::Unavailable);
    assert!(credits.grants.is_empty());
    assert!(!reading.details.iter().any(|d| d.label == "Banked resets"));
}
