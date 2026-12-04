//! Claude Code reader (`quota/read.go` and `quota/quota.go`).
//!
//! The sign-in stays Claude Code's to own: Tidemark never refreshes it, and never
//! logs or caches credentials. Tidemark asks Claude Code to renew its own sign-in
//! when it has expired. Live authenticated usage is asked once with
//! `cedar_ember=1` and the CLI-shaped
//! User-Agent, returning the usage windows, the Fable row, and the banked-reset
//! inventory from the same response. When that fails, the reader keeps the
//! usage source with the newest `observed_at` among the last verified reset
//! history, a fresh status-line snapshot, and Claude Code's own `.claude.json`
//! cache, carrying the history's verified resets and Fable row onto newer
//! local usage, each keeping the failure reason beside the reading.

use std::collections::BTreeMap;
use std::io::Read;

use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};

use crate::backoff::{check_backoff, clear_backoff, record_backoff};
use crate::claude_reset_cache::{claude_reset_history, record_claude_reset_history};
use crate::claude_snapshot::{
    claude_cached_reading, claude_credential_identity, claude_snapshot_reading,
    record_claude_reading_snapshot,
};
use crate::core_io;
use crate::model::{
    Detail, QuotaReader, Reading, ResetCreditGrant, ResetCreditKind, ResetCreditStatus,
    ResetCredits,
};
use crate::num::{capital, custom};
use crate::time_parse::{format_local, parse_time, same_local_day};

pub const CLAUDE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CLAUDE_RESET_USER_AGENT: &str = "claude-cli/2.1.280 (external, cli)";

pub const CLAUDE_SIGN_IN: &str = "Sign in to Claude Code with a Claude plan (Pro or Max) first.";

/// A live request can be pointed elsewhere for tests; the backoff record stays
/// keyed by its own URL so an overridden endpoint cannot clear the real one.
#[derive(Clone, Debug)]
pub struct ClaudeEndpoints {
    pub request: String,
    pub backoff: String,
}

impl Default for ClaudeEndpoints {
    fn default() -> Self {
        ClaudeEndpoints {
            request: format!("{CLAUDE_URL}?cedar_ember=1"),
            backoff: CLAUDE_URL.to_string(),
        }
    }
}

pub struct ClaudeReader;

impl QuotaReader for ClaudeReader {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn present(&self) -> bool {
        match std::fs::metadata(crate::claude_snapshot::claude_home()) {
            Ok(meta) => meta.is_file() || meta.is_dir(),
            Err(_) => false,
        }
    }

    fn read(&self, now: DateTime<Utc>) -> Reading {
        read_claude(now)
    }
}

/// Claude Code's plan limits, as its `/usage` shows them.
pub fn read_claude(now: DateTime<Utc>) -> Reading {
    read_claude_at(now, &ClaudeEndpoints::default())
}

/// The same read against `endpoints`. Only the HTTP target changes.
pub fn read_claude_at(now: DateTime<Utc>, endpoints: &ClaudeEndpoints) -> Reading {
    let (mut reading, mut identity) = claude_oauth(now, endpoints);
    // The live failure's expiry signal must survive whichever fallback is shown:
    // the renewal wrapper reads it, and a stale cached row would otherwise look
    // healthy while the sign-in stays dead.
    let live_expired = reading.sign_in_expired;
    if !identity.is_empty() {
        let current = claude_credentials();
        let current_identity = current
            .as_deref()
            .map(claude_credential_identity)
            .unwrap_or_default();
        if current_identity != identity {
            reading = Reading::fail("Claude Code’s sign-in changed during the quota check.");
            identity = current_identity;
        }
    }
    let mut history = claude_reset_history(&identity, now);
    if reading.ok() {
        reading.observed_at = Some(now);
    }
    let verified_resets = reading.reset_credits.as_ref().is_some_and(|credits| {
        credits.status == ResetCreditStatus::Available
            || credits.status == ResetCreditStatus::Unsupported
    });
    if !identity.is_empty()
        && verified_resets
        && !record_claude_reset_history(&identity, &reading, now)
    {
        crate::logf!("claude: could not save verified reset history");
    }
    if reading.ok() {
        let unavailable_reason = reading
            .reset_credits
            .as_ref()
            .filter(|credits| credits.status == ResetCreditStatus::Unavailable)
            .map(|credits| credits.reason.clone());
        if let Some(reason) = unavailable_reason {
            if let Some(previous) = history
                .as_mut()
                .filter(|entry| entry.ok())
                .and_then(|entry| entry.reset_credits.as_mut())
            {
                previous.reason = reason;
                reading.reset_credits = Some(previous.clone());
            }
        }
        record_claude_reading_snapshot(&reading, now);
        return reading;
    }
    let reason = reading.detail.clone();
    // The failed live read loses to whichever usage was observed last: the
    // verified history, a fresh status-line snapshot, or Claude Code's cache.
    let mut history_ok = history.take().filter(|entry| entry.ok());
    if history_ok
        .as_ref()
        .is_some_and(|entry| entry.reset_credits.is_none())
    {
        history_ok = None;
    }
    let local = freshest_local_usage(now);
    let mut fallback = match (history_ok, local) {
        (Some(previous), Some(usage)) if usage.observed_at > previous.observed_at => {
            with_history_resets(usage, &previous, &reason, now)
        }
        (Some(mut previous), _) => {
            if let Some(credits) = previous.reset_credits.as_mut() {
                credits.reason = reason;
            }
            previous
        }
        (None, Some(usage)) => without_claude_reset_credits(usage, &reason),
        (None, None) => {
            if reading.detail.contains("sign-in has expired") {
                reading.detail =
                    "Claude Code’s sign-in has expired — Claude quota updates next time Claude Code runs."
                        .to_string();
            }
            let reason = reading.detail.clone();
            without_claude_reset_credits(reading, &reason)
        }
    };
    fallback.sign_in_expired = live_expired;
    fallback
}

/// The newest local usage when the live read fails: the fresh status-line
/// snapshot or Claude Code's own cache, whichever was observed later.
fn freshest_local_usage(now: DateTime<Utc>) -> Option<Reading> {
    let snapshot = claude_snapshot_reading(now);
    let cached = claude_cached_reading(now);
    match (snapshot, cached) {
        (Some(snapshot), Some(cached)) if cached.observed_at > snapshot.observed_at => Some(cached),
        (Some(snapshot), _) => Some(snapshot),
        (None, cached) => cached,
    }
}

/// A newer local usage carrying the last verified resets for this identity:
/// the history's own `reset_credits` (its own `observed_at`, the live failure
/// as `reason`) plus its `Weekly · Fable` row while that row's reset is still
/// in the future.
fn with_history_resets(
    mut usage: Reading,
    history: &Reading,
    reason: &str,
    now: DateTime<Utc>,
) -> Reading {
    if let Some(credits) = history.reset_credits.clone() {
        let mut credits = credits;
        credits.reason = reason.to_string();
        usage.reset_credits = Some(credits);
    }
    carry_fable(&mut usage, history, now);
    usage
}

/// Copies the verified history's `Weekly · Fable` row onto newer usage that
/// has none, while that row's reset is still ahead: local sources never carry
/// the Fable window themselves.
pub(crate) fn carry_fable(usage: &mut Reading, history: &Reading, now: DateTime<Utc>) {
    const FABLE: &str = "Weekly · Fable";
    if usage.details.iter().any(|detail| detail.label == FABLE) {
        return;
    }
    if let Some(fable) = history
        .details
        .iter()
        .find(|detail| detail.label == FABLE && detail.reset_at.is_none_or(|reset| reset > now))
    {
        usage.details.push(fable.clone());
    }
}

fn without_claude_reset_credits(mut reading: Reading, reason: &str) -> Reading {
    reading.reset_credits = Some(ResetCredits {
        status: ResetCreditStatus::Unavailable,
        reason: reason.to_string(),
        observed_at: None,
        grants: Vec::new(),
    });
    reading
}

/// The HTTP shape for a local usage reading: the `Banked resets` row appears
/// only while the grants are Available.
pub(crate) fn with_claude_reset(mut reading: Reading, credits: ResetCredits) -> Reading {
    if credits.status == ResetCreditStatus::Available {
        let total = credits
            .grants
            .iter()
            .try_fold(0i64, |total, grant| total.checked_add(grant.count));
        if let Some(total) = total {
            reading.details.push(Detail {
                label: "Banked resets".to_string(),
                value: format!("{total} available"),
                reset_at: None,
                reset_text: String::new(),
            });
        }
    }
    reading.reset_credits = Some(credits);
    reading
}

fn claude_oauth(now: DateTime<Utc>, endpoints: &ClaudeEndpoints) -> (Reading, String) {
    match claude_credentials() {
        Err(reason) => (Reading::fail(reason), String::new()),
        Ok(credentials) => {
            let identity = claude_credential_identity(&credentials);
            let reading = claude_with_request(
                &credentials,
                &endpoints.request,
                &endpoints.backoff,
                now,
                CLAUDE_RESET_USER_AGENT,
                true,
            );
            (reading, identity)
        }
    }
}

fn claude_credentials() -> Result<String, String> {
    let path = crate::claude_snapshot::claude_credentials_path();
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        _ => return Err(CLAUDE_SIGN_IN.to_string()),
    }
    match core_io::share_read_file(&path) {
        Ok(bytes) => Ok(core_io::text_of(&bytes)),
        Err(error) => Err(format!("Couldn’t read Claude Code’s sign-in: {error}")),
    }
}

#[derive(Clone, Debug, Default)]
pub struct SignIn {
    pub token: Option<String>,
    pub expires: Option<DateTime<Utc>>,
    pub plan: Option<String>,
}

/// Claude Code's sign-in from `.credentials.json`:
/// `{"claudeAiOauth":{"accessToken", "expiresAt" (ms), "subscriptionType"}}`.
pub fn claude_sign_in(text: &str) -> SignIn {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return SignIn::default();
    };
    let Some(oauth) = object(root.get("claudeAiOauth")) else {
        return SignIn::default();
    };
    let mut sign = SignIn {
        plan: string(oauth, "subscriptionType").map(str::to_string),
        ..SignIn::default()
    };
    if let Some(token) = string(oauth, "accessToken").filter(|token| !token.is_empty()) {
        sign.token = Some(token.to_string());
    }
    if let Some(ms) = number(oauth, "expiresAt") {
        let Some(expires) = crate::claude_snapshot::from_unix_ms(ms as i64) else {
            return SignIn::default();
        };
        sign.expires = Some(expires);
    }
    sign
}

fn claude_with_request(
    credentials: &str,
    request_url: &str,
    backoff_url: &str,
    now: DateTime<Utc>,
    user_agent: &str,
    include_reset: bool,
) -> Reading {
    let sign = claude_sign_in(credentials);
    let Some(token) = sign.token else {
        return Reading::fail(CLAUDE_SIGN_IN);
    };
    if let Some(expires) = sign.expires {
        if expires <= now + Duration::seconds(60) {
            return Reading::expired_sign_in(
                "Claude Code’s sign-in has expired — run claude to renew it.",
            );
        }
    }
    if let Some(blocked) = check_backoff(backoff_url, now) {
        return blocked;
    }
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("anthropic-beta", "oauth-2025-04-20".to_string()),
        ("Accept", "application/json".to_string()),
        ("User-Agent", user_agent.to_string()),
    ];
    let Some((status, response_headers, body)) = http_get(request_url, &headers) else {
        return Reading::fail("Couldn’t reach api.anthropic.com.");
    };
    match status {
        200..=299 => {}
        401 => {
            return Reading::expired_sign_in(
                "Anthropic refused Claude Code’s sign-in — run claude to renew it.",
            )
        }
        403 => {
            return Reading::fail(
                "This sign-in can’t read plan usage — run claude and sign in again.",
            )
        }
        429 => {
            let retry_after = response_headers
                .get("retry-after")
                .map(String::as_str)
                .unwrap_or_default();
            return record_backoff(backoff_url, "Anthropic", retry_after, now);
        }
        other => return Reading::fail(format!("api.anthropic.com answered {other}.")),
    }
    clear_backoff(backoff_url);
    if include_reset {
        let (reading, mut credits) = parse_claude_usage_and_reset(&body, sign.plan.as_deref(), now);
        if credits.status == ResetCreditStatus::Available
            || credits.status == ResetCreditStatus::Unsupported
        {
            credits.observed_at = Some(now);
        }
        return with_claude_reset(reading, credits);
    }
    parse_claude_usage(&body, sign.plan.as_deref(), now, true)
}

fn http_get(
    url: &str,
    headers: &[(&str, String)],
) -> Option<(u16, BTreeMap<String, String>, String)> {
    // One shared client (ADR guardrail 4); `None` keeps the caller's existing
    // "couldn't reach" failure. The deadline stays per request.
    let client = crate::http::client()?;
    let mut request = client.get(url).timeout(std::time::Duration::from_secs(15));
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().ok()?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_lowercase(), value.to_string()))
        })
        .collect();
    let mut body = Vec::new();
    response.take(16 << 20).read_to_end(&mut body).ok()?;
    Some((status, headers, core_io::text_of(&body)))
}

/// The usage answer: `five_hour` and `seven_day`, each a utilization in percent
/// and an ISO `resets_at` (null while the window has not begun). The notch shows
/// whichever is closer to the limit, as it does for Codex.
pub fn parse_claude_usage(
    text: &str,
    plan: Option<&str>,
    now: DateTime<Utc>,
    include_fable: bool,
) -> Reading {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return Reading::fail("Anthropic’s answer couldn’t be read.");
    };
    parse_claude_usage_value(&root, plan, now, include_fable)
}

pub fn parse_claude_usage_value(
    root: &Value,
    plan: Option<&str>,
    now: DateTime<Utc>,
    include_fable: bool,
) -> Reading {
    struct Win {
        used: f64,
        label: &'static str,
        reset: Option<DateTime<Utc>>,
    }
    let mut windows: Vec<Win> = Vec::with_capacity(2);
    let mut reset5h = None;
    for (key, label) in [("five_hour", "5h"), ("seven_day", "week")] {
        let Some(object) = object(root.get(key)) else {
            continue;
        };
        let Some(mut used) = number(object, "utilization") else {
            continue;
        };
        let parsed_reset = string(object, "resets_at").and_then(parse_time);
        let reset = parsed_reset.filter(|reset| *reset > now);
        if parsed_reset.is_some() && reset.is_none() {
            used = 0.0;
        }
        if key == "five_hour" {
            reset5h = reset;
        }
        windows.push(Win {
            used: used.clamp(0.0, 100.0),
            label,
            reset,
        });
    }
    if windows.is_empty() {
        return Reading::fail("Anthropic didn’t report plan usage.");
    }
    let mut top = 0usize;
    for index in 1..windows.len() {
        let better = windows[index].used > windows[top].used
            || (windows[index].used == windows[top].used
                && windows[top].reset.is_none()
                && windows[index].reset.is_some());
        if better {
            top = index;
        }
    }
    let plan_text = plan
        .filter(|plan| !plan.is_empty())
        .map(|plan| format!("{} · ", capital(plan)))
        .unwrap_or_default();
    let reset_text = windows[top]
        .reset
        .map(|reset| {
            let shown = if same_local_day(reset, now) {
                format_local(reset, "HH:mm")
            } else {
                format_local(reset, "d MMM HH:mm")
            };
            format!(" · resets {shown}")
        })
        .unwrap_or_default();
    let parts: Vec<String> = windows
        .iter()
        .map(|window| format!("{} {}%", window.label, custom(window.used, 0)))
        .collect();
    let detail = format!("{plan_text}{}{reset_text}", parts.join(" · "));
    let mut reading = Reading::new(windows[top].used, detail);
    reading.reset5h = reset5h;
    if let Some(plan) = plan.filter(|plan| !plan.is_empty()) {
        reading.plan = capital(plan);
    }
    for window in &windows {
        reading.windows.push(crate::model::Window {
            label: window.label.to_string(),
            used: window.used,
        });
        reading.details.push(Reading::percent_detail(
            window.label,
            window.used,
            window.reset,
        ));
    }
    if include_fable {
        if let Some(detail) = claude_fable_usage_from_limits(root, now) {
            reading.details.push(detail);
        }
    }
    reading
}

fn claude_fable_usage_from_limits(root: &Value, now: DateTime<Utc>) -> Option<Detail> {
    let items = root.get("limits")?.as_array()?;
    let mut detail = None;
    let mut matches = 0usize;
    for limit in items {
        let Some(limit) = object(Some(limit)) else {
            continue;
        };
        if string(limit, "kind") != Some("weekly_scoped") {
            continue;
        }
        if let Some(group) = string(limit, "group") {
            if group != "weekly" {
                continue;
            }
        }
        let Some(scope) = object(limit.get("scope")) else {
            continue;
        };
        let Some(model) = object(scope.get("model")) else {
            continue;
        };
        if string(model, "display_name") != Some("Fable") {
            continue;
        }
        let percent = number(limit, "percent")?;
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
            return None;
        }
        let reset = match limit.get("resets_at") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let stamp = value.as_str()?;
                let reset = parse_time(stamp)?;
                if reset <= now {
                    return None;
                }
                Some(reset)
            }
        };
        matches += 1;
        if matches > 1 {
            return None;
        }
        detail = Some(Detail {
            label: "Weekly · Fable".to_string(),
            value: format!("{}% used", custom(percent, 0)),
            reset_at: reset,
            reset_text: String::new(),
        });
    }
    if matches == 1 {
        detail
    } else {
        None
    }
}

/// The usage answer plus the banked-reset inventory from the same response.
pub fn parse_claude_usage_and_reset(
    text: &str,
    plan: Option<&str>,
    now: DateTime<Utc>,
) -> (Reading, ResetCredits) {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return (
            Reading::fail("Anthropic’s answer couldn’t be read."),
            ResetCredits::unavailable(),
        );
    };
    (
        parse_claude_usage_value(&root, plan, now, true),
        claude_reset_credits_from(&root, now),
    )
}

/// Keep each eligible grant separate so expiry stays truthful.
pub fn parse_claude_reset_credits(text: &str, now: DateTime<Utc>) -> ResetCredits {
    let Ok(root) = serde_json::from_str::<Value>(text) else {
        return ResetCredits::unavailable();
    };
    claude_reset_credits_from(&root, now)
}

fn claude_reset_credits_from(root: &Value, now: DateTime<Utc>) -> ResetCredits {
    let unavailable = ResetCredits::unavailable();
    let Some(cedar) = object(root.get("cedar_ember")) else {
        return unavailable;
    };
    let Some(eligible) = cedar.get("eligible").and_then(Value::as_bool) else {
        return unavailable;
    };
    if !eligible {
        return ResetCredits {
            status: ResetCreditStatus::Unsupported,
            ..ResetCredits::unsupported()
        };
    }
    let Some(grants) = cedar.get("grants").and_then(Value::as_array) else {
        return unavailable;
    };
    let mut credits = ResetCredits::available();
    let mut total = 0i64;
    for grant in grants {
        let Some(grant) = object(Some(grant)) else {
            return unavailable;
        };
        let Some(left) = number(grant, "resets_left") else {
            return unavailable;
        };
        const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;
        if !left.is_finite() || left < 0.0 || left.fract() != 0.0 || left >= TWO_POW_63 {
            return unavailable;
        }
        let count = left as i64;
        if count == 0 {
            continue;
        }
        if let Some(paused) = grant.get("paused") {
            match paused.as_bool() {
                Some(true) => continue,
                Some(false) => {}
                None => return unavailable,
            }
        }
        let Some(usable) = grant.get("usable_now").and_then(Value::as_bool) else {
            return unavailable;
        };
        if !usable {
            continue;
        }
        let mut starts_at = None;
        if let Some(start) = grant.get("starts_at").filter(|value| !value.is_null()) {
            let Some(stamp) = start.as_str() else {
                return unavailable;
            };
            let Some(parsed) = parse_time(stamp) else {
                return unavailable;
            };
            starts_at = Some(parsed);
        }
        let mut expires_at = None;
        if let Some(end) = grant.get("ends_at").filter(|value| !value.is_null()) {
            let Some(stamp) = end.as_str() else {
                return unavailable;
            };
            let Some(parsed) = parse_time(stamp) else {
                return unavailable;
            };
            expires_at = Some(parsed);
        }
        if let (Some(start), Some(end)) = (starts_at, expires_at) {
            if start >= end {
                return unavailable;
            }
        }
        if starts_at.is_some_and(|start| start > now) || expires_at.is_some_and(|end| end <= now) {
            continue;
        }
        if count > i64::MAX - total {
            return unavailable;
        }
        total += count;
        credits.grants.push(ResetCreditGrant {
            kind: claude_reset_credit_kind(grant),
            count,
            expires_at,
        });
    }
    credits
}

fn claude_reset_credit_kind(grant: &Map<String, Value>) -> ResetCreditKind {
    if let Some(gives_back) = grant.get("gives_back_weekly") {
        match gives_back.as_bool() {
            Some(false) => {}
            _ => return ResetCreditKind::Unknown,
        }
    }
    if let Some(kind) = string(grant, "type") {
        match kind {
            "session" => return ResetCreditKind::Session,
            "weekly" => return ResetCreditKind::Weekly,
            "full" => return ResetCreditKind::Full,
            _ => {}
        }
    }
    let Some(clears) = grant.get("clears").and_then(Value::as_array) else {
        return ResetCreditKind::Unknown;
    };
    if clears.is_empty() {
        return ResetCreditKind::Unknown;
    }
    let mut five_hour = false;
    let mut seven_day = false;
    for item in clears {
        let Some(value) = item.as_str() else {
            return ResetCreditKind::Unknown;
        };
        match value {
            "five_hour" => five_hour = true,
            "seven_day" => seven_day = true,
            _ => return ResetCreditKind::Unknown,
        }
    }
    match (five_hour, seven_day) {
        (true, true) => ResetCreditKind::Full,
        (true, false) => ResetCreditKind::Session,
        (false, true) => ResetCreditKind::Weekly,
        (false, false) => ResetCreditKind::Unknown,
    }
}

fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value?.as_object()
}

fn number(object: &Map<String, Value>, name: &str) -> Option<f64> {
    object.get(name)?.as_f64()
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    object.get(name)?.as_str()
}
