//! Command Code reader (`quota/commandcode.go`).
//!
//! `%USERPROFILE%\.commandcode\auth.json` holds the API key, read-only and
//! never logged. Three endpoints make one reading: credits, subscriptions (the
//! plan and period end), and the usage summary (billing-period spend). A failed
//! subscriptions or summary call never discards the credits reading, and only a
//! summary `totalCost` promotes `Month` to a real monthly window.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};

use crate::backoff::{check_backoff, clear_backoff, record_backoff};
use crate::core_io;
use crate::model::{Detail, QuotaReader, Reading, Window};
use crate::num;
use crate::time_parse::{format_local, parse_time, same_local_day};

use super::codex::{from_unix_ms, num_of, obj_of, str_of};

/// `quota.CommandCodeBaseURL`.
pub const COMMAND_CODE_BASE_URL: &str = "https://api.commandcode.ai";

/// The Go reader's whole-request deadline.
pub const HTTP_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a subscriptions answer is reused: `planId` and
/// `currentPeriodEnd` rarely change (ADR 0001). Credits and the usage summary
/// are still fetched on every read.
const SUBS_TTL_SECS: i64 = 6 * 60 * 60;

#[derive(Clone)]
struct SubsHit {
    key_hash: [u8; 32],
    base_url: String,
    plan_id: String,
    current_period_end: String,
    fetched_at: DateTime<Utc>,
}

fn subs_cache() -> &'static Mutex<Option<SubsHit>> {
    static CACHE: Mutex<Option<SubsHit>> = Mutex::new(None);
    &CACHE
}

/// The cache key: a sha256 of the API key, so the key itself is never stored.
fn subs_key_hash(api_key: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(api_key.as_bytes());
    hasher.finalize().into()
}

fn read_subs_cache(
    key_hash: &[u8; 32],
    base_url: &str,
    now: DateTime<Utc>,
) -> Option<(String, String)> {
    let hit = subs_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    if &hit.key_hash != key_hash || hit.base_url != base_url {
        return None;
    }
    if now.signed_duration_since(hit.fetched_at).num_seconds() >= SUBS_TTL_SECS {
        return None;
    }
    Some((hit.plan_id, hit.current_period_end))
}

fn write_subs_cache(
    key_hash: &[u8; 32],
    base_url: &str,
    plan_id: String,
    current_period_end: String,
    now: DateTime<Utc>,
) {
    *subs_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(SubsHit {
        key_hash: *key_hash,
        base_url: base_url.to_string(),
        plan_id,
        current_period_end,
        fetched_at: now,
    });
}

/// A 401/403 on any call drops the cached subscriptions.
fn drop_subs_cache(key_hash: &[u8; 32], base_url: &str) {
    let mut guard = subs_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard
        .as_ref()
        .is_some_and(|hit| &hit.key_hash == key_hash && hit.base_url == base_url)
    {
        *guard = None;
    }
}

pub struct CommandCodeReader;

impl QuotaReader for CommandCodeReader {
    fn id(&self) -> &'static str {
        "commandcode"
    }

    fn present(&self) -> bool {
        command_code_present()
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        command_code(now)
    }
}

pub fn command_code_home() -> PathBuf {
    PathBuf::from(crate::proc_win::home_dir()).join(".commandcode")
}

pub fn command_code_auth() -> PathBuf {
    command_code_home().join("auth.json")
}

pub fn command_code_present() -> bool {
    std::fs::metadata(command_code_auth()).is_ok_and(|meta| meta.is_file() || meta.is_dir())
}

/// `quota.CommandCode`.
pub fn command_code(now: DateTime<Utc>) -> Reading {
    command_code_at(&command_code_auth(), COMMAND_CODE_BASE_URL, now)
}

/// `quota.CommandCodeAt`.
pub fn command_code_at(auth_path: &std::path::Path, base_url: &str, now: DateTime<Utc>) -> Reading {
    let Ok(meta) = std::fs::metadata(auth_path) else {
        return Reading::fail("Sign in to Command Code first.");
    };
    if !meta.is_file() {
        return Reading::fail("Sign in to Command Code first.");
    }
    let bytes = match core_io::share_read_file(auth_path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Reading::fail(format!("Couldn’t read Command Code’s sign-in: {e}"));
        }
    };
    let Ok(root) = core_io::parse_json(&core_io::text_of(&bytes)) else {
        return Reading::fail("Couldn’t read Command Code’s sign-in.");
    };
    let api_key = str_of(&root, "apiKey")
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some(api_key) = api_key else {
        return Reading::fail("Sign in to Command Code first.");
    };
    command_code_with(api_key, base_url, now)
}

/// `quota.CommandCodeWith`.
pub fn command_code_with(api_key: &str, base_url: &str, now: DateTime<Utc>) -> Reading {
    command_code_with_timeout(api_key, base_url, now, HTTP_TIMEOUT)
}

/// [`command_code_with`] with the shared deadline injectable for the wiremock
/// suite. Go bounds all three calls with one 15 s context; this keeps that.
pub fn command_code_with_timeout(
    api_key: &str,
    base_url: &str,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Reading {
    let credits_url = format!("{base_url}/alpha/billing/credits");
    if let Some(blocked) = check_backoff(&credits_url, now) {
        return blocked;
    }
    let Some(client) = crate::http::client() else {
        return Reading::fail("Couldn’t reach api.commandcode.ai.");
    };
    // One shared deadline across the three calls, as Go's single 15 s
    // context; each request carries its own remaining budget.
    let deadline = Instant::now() + timeout;
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let key_hash = subs_key_hash(api_key);
    let cached = read_subs_cache(&key_hash, base_url, now);

    let Some((credits_body, status, retry_after)) =
        command_code_get(client, &credits_url, api_key, remaining())
    else {
        return Reading::fail("Couldn’t reach api.commandcode.ai.");
    };
    match status {
        401 | 403 => {
            drop_subs_cache(&key_hash, base_url);
            return Reading::fail(
                "Command Code refused your sign-in — run commandcode login to sign in again.",
            );
        }
        429 => return record_backoff(&credits_url, "Command Code", &retry_after, now),
        code if !(200..300).contains(&code) => {
            return Reading::fail(format!("api.commandcode.ai answered {code}."))
        }
        _ => {}
    }
    clear_backoff(&credits_url);

    // Subscriptions give the planId and currentPeriodEnd. A failure here does
    // not discard the usage reading.
    let mut plan_id = String::new();
    let mut current_period_end = String::new();
    let mut plan_from_cache = false;
    if let Some((plan, end)) = cached {
        plan_id = plan;
        current_period_end = end;
        plan_from_cache = true;
    }
    let subs_url = format!("{base_url}/alpha/billing/subscriptions");
    if !plan_from_cache {
        if let Some((body, status, retry_after)) =
            command_code_get(client, &subs_url, api_key, remaining())
        {
            match status {
                401 | 403 => drop_subs_cache(&key_hash, base_url),
                429 => {
                    record_backoff(&subs_url, "Command Code", &retry_after, now);
                }
                200 => {
                    if let Ok(root) = core_io::parse_json(&body) {
                        if root.get("success").and_then(|v| v.as_bool()) == Some(true) {
                            if let Some(data) = obj_of(&root, "data") {
                                plan_id = str_of(data, "planId").unwrap_or("").to_string();
                                current_period_end =
                                    str_of(data, "currentPeriodEnd").unwrap_or("").to_string();
                                write_subs_cache(
                                    &key_hash,
                                    base_url,
                                    plan_id.clone(),
                                    current_period_end.clone(),
                                    now,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // The usage summary gives the billing-period spend. A failure leaves the
    // spend unknown and does not discard the credits reading.
    let mut spend = None;
    let summary_url = format!("{base_url}/alpha/usage/summary");
    if let Some((body, status, retry_after)) =
        command_code_get(client, &summary_url, api_key, remaining())
    {
        match status {
            401 | 403 => drop_subs_cache(&key_hash, base_url),
            429 => {
                record_backoff(&summary_url, "Command Code", &retry_after, now);
            }
            200 => {
                if let Ok(root) = core_io::parse_json(&body) {
                    if let Some(total) = num_of(&root, "totalCost") {
                        if valid_credit_amount(total) {
                            spend = Some(total);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    parse_command_code(&credits_body, &plan_id, &current_period_end, spend, now)
}

fn command_code_get(
    client: &Client,
    url: &str,
    api_key: &str,
    budget: Duration,
) -> Option<(String, u16, String)> {
    if budget.is_zero() {
        return None;
    }
    let response = client
        .get(url)
        .timeout(budget)
        .header("Authorization", format!("Bearer {api_key}"))
        .header("Accept", "application/json")
        .header("User-Agent", "tidemark-quota")
        .send()
        .ok()?;
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes = Vec::new();
    response.take(16 << 20).read_to_end(&mut bytes).ok()?;
    Some((core_io::text_of(&bytes), status, retry_after))
}

/// `quota.ParseCommandCode`.
pub fn parse_command_code(
    credits_json: &str,
    plan_id: &str,
    current_period_end: &str,
    spend: Option<f64>,
    now: DateTime<Utc>,
) -> Reading {
    let Ok(root) = core_io::parse_json(credits_json) else {
        return Reading::fail("Command Code’s answer couldn’t be read.");
    };
    let Some(window_limits) = obj_of(&root, "windowLimits") else {
        return Reading::fail("Command Code reported no usage limits.");
    };

    if window_limits.get("limited").and_then(|v| v.as_bool()) == Some(false) {
        let mut plan = parse_command_code_plan(plan_id);
        let detail = if plan.is_empty() {
            plan = "Unlimited".to_string();
            "Unlimited".to_string()
        } else {
            format!("{plan} · Unlimited")
        };
        let mut reading = Reading::new(0.0, detail);
        reading.plan = plan;
        reading.summary = "Unlimited".to_string();
        if let Some(credits) = obj_of(&root, "credits") {
            // Unlimited accounts have no windows, so the month row stays the
            // balance text even when a spend is known.
            reading.details.extend(command_code_credit_details(
                credits,
                current_period_end,
                None,
            ));
        }
        reading.observed_at = Some(now);
        return reading;
    }

    struct RawWindow {
        used: f64,
        reset: Option<DateTime<Utc>>,
    }

    let read_window = |name: &str| -> Option<RawWindow> {
        let o = obj_of(window_limits, name)?;
        let used = num_of(o, "used")?;
        let cap = num_of(o, "cap")?;
        if cap <= 0.0 {
            return None;
        }
        let mut pct = (used / cap * 100.0).clamp(0.0, 100.0);
        let mut reset = num_of(o, "resetAt")
            .filter(|value| *value > 0.0)
            .and_then(from_unix_ms);
        if reset.is_some_and(|reset| reset <= now) {
            pct = 0.0;
            reset = None;
        }
        Some(RawWindow { used: pct, reset })
    };

    let five_hour = read_window("fiveHour");
    let week = read_window("weekly");
    if five_hour.is_none() && week.is_none() {
        return Reading::fail("Command Code reported no usage limits.");
    }

    let mut windows = Vec::new();
    let mut details = Vec::new();
    let mut top_used = 0.0f64;
    let mut top_reset = None;
    let mut reset5h = None;

    if let Some(window) = &five_hour {
        windows.push(Window {
            label: "5h".to_string(),
            used: window.used,
        });
        details.push(Reading::percent_detail("5h", window.used, window.reset));
        top_used = window.used;
        top_reset = window.reset;
        if window.reset.is_some_and(|reset| reset > now) {
            reset5h = window.reset;
        }
    }
    if let Some(window) = &week {
        windows.push(Window {
            label: "week".to_string(),
            used: window.used,
        });
        details.push(Reading::percent_detail("week", window.used, window.reset));
        if five_hour.is_none()
            || window.used > top_used
            || (top_reset.is_none() && window.reset.is_some())
        {
            top_used = window.used;
            top_reset = window.reset;
        }
    }

    // The month window comes from the billing-period spend plus every remaining
    // credit, matching the Command Code CLI's own bundle. Accounts without a
    // summary keep the balance-only Month text below.
    if let Some(credits) = obj_of(&root, "credits") {
        if let Some(month_used) = command_code_month_usage(credits, spend) {
            windows.push(Window {
                label: "month".to_string(),
                used: month_used,
            });
            if month_used > top_used {
                top_used = month_used;
                if let Some(end) = command_code_period_end(current_period_end) {
                    top_reset = Some(end);
                }
            }
        }
        details.extend(command_code_credit_details(
            credits,
            current_period_end,
            spend,
        ));
    }

    let plan = parse_command_code_plan(plan_id);
    let plan_text = if plan.is_empty() {
        String::new()
    } else {
        format!("{plan} · ")
    };
    let parts: Vec<String> = windows
        .iter()
        .map(|w| format!("{} {}%", w.label, num::custom(w.used, 0)))
        .collect();
    let mut reset_text = String::new();
    if let Some(reset) = top_reset {
        let shown = if same_local_day(reset, now) {
            format_local(reset, "HH:mm")
        } else {
            format_local(reset, "d MMM HH:mm")
        };
        reset_text = format!(" · resets {shown}");
    }
    let mut reading = Reading::new(top_used, plan_text + &parts.join(" · ") + &reset_text);
    reading.reset5h = reset5h;
    reading.plan = plan;
    reading.summary = "Usage limits".to_string();
    reading.windows = windows;
    reading.details = details;
    if reading.ok() {
        reading.observed_at = Some(now);
    }
    reading
}

/// `quota.commandCodeMonthUsage`: spend over spend plus every remaining credit.
/// A missing or invalid balance counts as zero; a spent-out month reads 100%.
pub(crate) fn command_code_month_usage(
    credits: &core_io::JsonValue,
    spend: Option<f64>,
) -> Option<f64> {
    let spend = spend.filter(|value| valid_credit_amount(*value))?;
    let mut remaining = 0.0;
    for field in ["monthlyCredits", "purchasedCredits", "freeCredits"] {
        if let Some(value) = num_of(credits, field) {
            if valid_credit_amount(value) {
                remaining += value;
            }
        }
    }
    let total = spend + remaining;
    if total <= 0.0 {
        return None;
    }
    Some((spend / total * 100.0).clamp(0.0, 100.0))
}

fn command_code_period_end(current_period_end: &str) -> Option<DateTime<Utc>> {
    if current_period_end.is_empty() {
        return None;
    }
    parse_time(current_period_end)
}

fn parse_command_code_month(
    credits: &core_io::JsonValue,
    current_period_end: &str,
    spend: Option<f64>,
) -> Option<Detail> {
    if let Some(spend) = spend.filter(|value| valid_credit_amount(*value)) {
        let used = command_code_month_usage(credits, Some(spend))?;
        return Some(Reading::percent_detail(
            "month",
            used,
            command_code_period_end(current_period_end),
        ));
    }
    let monthly = num_of(credits, "monthlyCredits").filter(|value| valid_credit_amount(*value))?;
    let mut detail = Detail {
        label: "Month".to_string(),
        value: String::new(),
        reset_at: command_code_period_end(current_period_end),
        reset_text: String::new(),
    };
    if let Some(granted) = num_of(credits, "monthlyCreditsGranted")
        .filter(|value| valid_credit_amount(*value) && *value > 0.0)
    {
        let used = ((granted - monthly) / granted * 100.0).clamp(0.0, 100.0);
        detail.value = format!("{}% used", num::custom(used, 0));
    } else {
        let purchased = num_of(credits, "purchasedCredits");
        let free = num_of(credits, "freeCredits");
        if let (Some(purchased), Some(free)) = (purchased, free) {
            if valid_credit_amount(purchased) && valid_credit_amount(free) {
                let remaining = monthly + purchased + free;
                if !valid_credit_amount(remaining) {
                    return None;
                }
                detail.value = format!("{} remaining", num::custom(remaining, 2));
            } else {
                detail.value = format!("{} monthly credits remaining", num::custom(monthly, 2));
            }
        } else {
            detail.value = format!("{} monthly credits remaining", num::custom(monthly, 2));
        }
    }
    Some(detail)
}

fn command_code_credit_details(
    credits: &core_io::JsonValue,
    current_period_end: &str,
    spend: Option<f64>,
) -> Vec<Detail> {
    let mut details = Vec::new();
    if let Some(month) = parse_command_code_month(credits, current_period_end, spend) {
        details.push(month);
    }
    for (field, label) in [
        ("monthlyCredits", "Monthly"),
        ("purchasedCredits", "Purchased"),
        ("freeCredits", "Free"),
    ] {
        if let Some(value) = num_of(credits, field) {
            if let Some(detail) = credits_remaining_detail(label, value) {
                details.push(detail);
            }
        }
    }
    details
}

/// `quota.validCreditAmount`.
pub(crate) fn valid_credit_amount(value: f64) -> bool {
    value >= 0.0 && value.is_finite()
}

/// `quota.creditsRemainingDetail`: a zero balance keeps its zero, never `-0`.
pub(crate) fn credits_remaining_detail(label: &str, value: f64) -> Option<Detail> {
    if !valid_credit_amount(value) {
        return None;
    }
    let value = if value == 0.0 { 0.0 } else { value };
    Some(Detail {
        label: format!("{label} credits remaining"),
        value: num::format_float_f(value),
        reset_at: None,
        reset_text: String::new(),
    })
}

/// `quota.parseCommandCodePlan`: `individual-go-v1` reads "Go",
/// `teams-enterprise-v2` reads "Teams Enterprise".
pub fn parse_command_code_plan(plan_id: &str) -> String {
    if plan_id.is_empty() {
        return String::new();
    }
    let is_teams = plan_id.starts_with("teams-");
    let mut name = plan_id.strip_prefix("individual-").unwrap_or(plan_id);
    name = name.strip_prefix("teams-").unwrap_or(name);
    if let Some(index) = name.rfind("-v") {
        let rest = &name[index + 2..];
        if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
            name = &name[..index];
        }
    }
    let parts: Vec<String> = name.split('-').map(num::capital).collect();
    let joined = parts.join(" ");
    if is_teams {
        format!("Teams {joined}")
    } else {
        joined
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const CREDITS: &str = r#"{"credits":{"monthlyCredits":8.39,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0.4775,"cap":3,"exceeded":false,"resetAt":1793678066798},"weekly":{"used":1.6081,"cap":6,"exceeded":false,"resetAt":1794246841606}}}"#;

    fn at(y: i32, mo: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
    }

    #[test]
    fn success_mapping_matches_the_go_vectors() {
        let now = at(2026, 11, 3, 1);
        let reading = parse_command_code(
            CREDITS,
            "individual-go-v1",
            "2026-12-02T17:48:57.000Z",
            None,
            now,
        );
        assert!(reading.ok());
        let want = 1.6081 / 6.0 * 100.0;
        assert!((reading.used.unwrap() - want).abs() < 1e-6);
        assert_eq!(reading.plan, "Go");
        assert_eq!(reading.reset5h, from_unix_ms(1793678066798.0));
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[0].label, "5h");
        assert_eq!(num::custom(reading.windows[0].used, 0), "16");
        assert_eq!(num::custom(reading.windows[1].used, 0), "27");
        assert_eq!(reading.details.len(), 6);
        assert_eq!(reading.details[2].label, "Month");
        assert_eq!(reading.details[2].value, "8.39 remaining");
        assert_eq!(reading.details[3].label, "Monthly credits remaining");
        assert_eq!(reading.details[3].value, "8.39");
        assert_eq!(reading.details[4].value, "0");
    }

    #[test]
    fn a_summary_spend_promotes_the_month_window() {
        let now = at(2026, 11, 20, 12);
        let spend = 9.9047016722;
        let credits = r#"{"credits":{"monthlyCredits":0.0994464285,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0,"cap":3,"resetAt":0},"weekly":{"used":0,"cap":6,"resetAt":0}}}"#;
        let reading = parse_command_code(
            credits,
            "individual-go-v1",
            "2026-12-02T17:48:57.000Z",
            Some(spend),
            now,
        );
        assert!(reading.ok());
        assert_eq!(reading.windows.len(), 3);
        assert_eq!(reading.windows[2].label, "month");
        assert_eq!(num::custom(reading.windows[2].used, 0), "99");
        assert_eq!(reading.details[2].label, "Month");
        assert_eq!(reading.details[2].value, "99% used");
        assert_eq!(reading.reset5h, None);
        assert!(reading.detail.contains("month 99%"));
    }

    #[test]
    fn a_spent_out_month_reads_100() {
        let raw = r#"{"credits":{"monthlyCredits":0,"purchasedCredits":0,"freeCredits":0},"windowLimits":{"limited":true,"fiveHour":{"used":0.5,"cap":3}}}"#;
        let reading = parse_command_code(
            raw,
            "individual-go-v1",
            "2026-12-02T17:48:57.000Z",
            Some(5.0),
            at(2026, 11, 20, 12),
        );
        assert_eq!(reading.used, Some(100.0));
        assert_eq!(reading.windows.len(), 2);
        assert_eq!(reading.windows[1].label, "month");
        assert_eq!(reading.details[1].value, "100% used");
    }

    #[test]
    fn granted_credits_make_a_month_detail() {
        let raw = r#"{"credits":{"monthlyCredits":2,"monthlyCreditsGranted":8},"windowLimits":{"limited":true,"weekly":{"used":1,"cap":6}}}"#;
        let reading = parse_command_code(
            raw,
            "individual-go-v1",
            "2026-12-02T17:48:57.000Z",
            None,
            at(2026, 11, 3, 10),
        );
        assert_eq!(reading.details.len(), 3);
        assert_eq!(reading.details[1].label, "Month");
        assert_eq!(reading.details[1].value, "75% used");
        assert_eq!(reading.details[2].value, "2");
    }

    #[test]
    fn an_expired_five_hour_window_reads_zero_without_a_reset() {
        let reading = parse_command_code(
            CREDITS,
            "individual-go-v1",
            "2026-12-02T17:48:57.000Z",
            None,
            at(2026, 11, 3, 10),
        );
        assert_eq!(reading.reset5h, None);
        assert_eq!(reading.windows[0].used, 0.0);
        assert_eq!(reading.details[0].value, "0% used");
        assert_eq!(reading.details[0].reset_at, None);
    }

    #[test]
    fn unlimited_and_missing_windows() {
        let raw = r#"{"credits":{"monthlyCredits":10},"windowLimits":{"limited":false}}"#;
        let reading = parse_command_code(raw, "", "", None, at(2026, 11, 3, 1));
        assert_eq!(reading.used, Some(0.0));
        assert_eq!(reading.plan, "Unlimited");
        assert_eq!(reading.summary, "Unlimited");
        assert_eq!(reading.detail, "Unlimited");
        assert_eq!(reading.details.len(), 2);
        let with_plan = parse_command_code(raw, "individual-go-v1", "", None, at(2026, 11, 3, 1));
        assert_eq!(with_plan.plan, "Go");
        assert_eq!(with_plan.detail, "Go · Unlimited");
        let none = parse_command_code(
            r#"{"credits":{"monthlyCredits":10},"windowLimits":{"limited":true}}"#,
            "",
            "",
            None,
            at(2026, 11, 3, 1),
        );
        assert_eq!(none.detail, "Command Code reported no usage limits.");
    }

    #[test]
    fn plans_parse_like_go() {
        for (id, want) in [
            ("individual-go-v1", "Go"),
            ("teams-pro", "Teams Pro"),
            ("teams-enterprise-v2", "Teams Enterprise"),
            ("starter", "Starter"),
            ("", ""),
        ] {
            assert_eq!(parse_command_code_plan(id), want, "{id}");
        }
    }

    #[test]
    fn invalid_balances_do_not_join_the_monthly_sum() {
        let raw = r#"{"credits":{"monthlyCredits":-1,"purchasedCredits":0},"windowLimits":{"limited":false}}"#;
        let reading = parse_command_code(raw, "", "", None, at(2026, 11, 3, 1));
        assert_eq!(reading.details.len(), 1);
        assert_eq!(reading.details[0].label, "Purchased credits remaining");
        assert_eq!(reading.details[0].value, "0");
    }
}
