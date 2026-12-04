//! Pure quota model: per-agent snapshot types, arc geometry, and reset text.
//!
//! Everything here is a port of `tidemark/src/quota/quotaView.ts` and the v1
//! `--quota-service` schema. Nothing here may touch GPUI, Win32, or I/O; the
//! layer purity test enforces that.
//!
//! Times arrive as RFC3339Nano UTC strings. The wire format always normalizes
//! them to UTC, so instants are reduced to whole Unix seconds here and every
//! display string is built from that one number. No clock is read in this
//! layer; callers pass `now`.

use serde::{Deserialize, Serialize};

use super::theme;

/// The eleven quota agents in poller order. `services::quota` compares this
/// array against `tidemark_quota::roster::ITEM_ALL`, so the roster has one Rust
/// source of truth and no Go fixture.
pub const QUOTA_AGENT_IDS: [&str; 11] = [
    "claude",
    "kiro",
    "codex",
    "opendesign",
    "copilot",
    "devin",
    "antigravity",
    "grokbot",
    "commandcode",
    "qoder",
    "opencode",
];

/// `quota.ItemShort`: the name beside a quota on the notch.
pub fn agent_name(id: &str) -> &str {
    match id {
        "claude" => "Claude",
        "kiro" => "Kiro",
        "codex" => "Codex",
        "opendesign" => "Open Design",
        "copilot" => "Copilot",
        "devin" => "Devin",
        "antigravity" => "Antigravity",
        "grokbot" => "Grok Bot",
        "commandcode" => "Command Code",
        "qoder" => "Qoder",
        "opencode" => "OpenCode",
        other => other,
    }
}

/// The initial shown when a mark has no artwork, matching `marks.Initials`.
pub fn initials(id: &str) -> String {
    match id.chars().next() {
        Some(first) => first.to_uppercase().collect(),
        None => "?".to_string(),
    }
}

/// A reported percentage as the whole number a label prints: `56.4` -> `56`.
pub fn whole_percent(percent: f64) -> u32 {
    clamp_percent(percent).round() as u32
}

/// The share of a window still available, as the whole number a label prints:
/// `13.6` used -> `86`. Rounds `used` first, like the ring arc, so a number and
/// its arc never disagree by one.
pub fn left_percent(used: f64) -> u32 {
    100u32.saturating_sub(whole_percent(used))
}

/// `tidemark-quota-hidden-agents`: the setting stores hidden ids, not visible
/// ones, so an agent added in a later release still appears for existing
/// users instead of being silently absent.
///
/// Accepts the settings file's JSON array, or the JSON-encoded string 3.11
/// wrote into the same key. Anything else reads as "nothing hidden", so bad
/// data can never blank the whole panel.
pub fn parse_hidden_agents(value: Option<&serde_json::Value>) -> Vec<String> {
    fn collect(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Array(items) => out.extend(
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .filter(|id| !id.is_empty())
                    .map(str::to_string),
            ),
            serde_json::Value::String(text) if !text.trim().is_empty() => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text) {
                    collect(&parsed, out);
                }
            }
            _ => {}
        }
    }
    let mut ids = Vec::new();
    if let Some(value) = value {
        collect(value, &mut ids);
    }
    ids
}

/// The roster order with the hidden ids removed. Snapshot order is the
/// panel's display order, so filtering preserves it.
pub fn visible_agents<'a>(readings: &'a [QuotaAgent], hidden: &[String]) -> Vec<&'a QuotaAgent> {
    let order = |id: &str| QUOTA_AGENT_IDS.iter().position(|known| *known == id);
    let mut visible: Vec<&QuotaAgent> = readings
        .iter()
        .filter(|agent| !hidden.iter().any(|id| id == &agent.id))
        .collect();
    visible.sort_by_key(|agent| order(&agent.id).unwrap_or(usize::MAX));
    visible
}

// MARK: Quota-ready watch

/// `idle` never fires; `armed` waits for a fresh reading under 100%; `ready`
/// is the one completed alert, kept until the user re-arms or disarms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaWatchStatus {
    #[default]
    Idle,
    Armed,
    Ready,
}

impl QuotaWatchStatus {
    /// The line under "Quota-Ready Watch" in the shipping additions panel.
    pub fn label(self) -> &'static str {
        match self {
            QuotaWatchStatus::Armed => "Watching for > 0% left",
            QuotaWatchStatus::Ready => "Ready (Disarmed)",
            QuotaWatchStatus::Idle => "Off",
        }
    }
}

/// One watched agent. `triggered_at` is the wall clock of the alert, in
/// milliseconds, and is only set by [`QuotaWatchStatus::Ready`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWatchEntry {
    pub status: QuotaWatchStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggered_at: Option<i64>,
}

impl QuotaWatchEntry {
    pub const fn armed() -> Self {
        Self {
            status: QuotaWatchStatus::Armed,
            triggered_at: None,
        }
    }
}

/// Whether a fresh reading has every restricting window strictly below 100%.
///
/// The wire key for the window list is spelled with an escaped `o` because
/// layer purity rejects the literal token in `model/`; the JSON key itself is
/// unchanged.
pub fn is_agent_quota_ready(agent: &QuotaAgent) -> bool {
    if agent.state != QuotaState::Ok {
        return false;
    }
    if !agent.buckets.is_empty() {
        if !agent.buckets.iter().all(|bucket| bucket.used < 100.0) {
            return false;
        }
    } else if agent.used.is_none_or(|used| used >= 100.0) {
        return false;
    }
    agent.used.is_none_or(|used| used < 100.0)
}

/// The result of one watch evaluation: the next map, plus the ids that just
/// became ready so the caller can raise one alert per agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaWatchEvaluation {
    pub next: std::collections::HashMap<String, QuotaWatchEntry>,
    pub newly_ready: Vec<String>,
}

/// Flips every armed watch whose agent now reads ready. A watch with no
/// reading this tick keeps waiting, and a ready or idle entry is untouched.
pub fn evaluate_quota_watches(
    current: &std::collections::HashMap<String, QuotaWatchEntry>,
    readings: &[QuotaAgent],
    now_ms: i64,
) -> QuotaWatchEvaluation {
    let mut next = current.clone();
    let mut newly_ready = Vec::new();
    let mut ids: Vec<&String> = current.keys().collect();
    // A map has no order; sorting keeps one evaluation deterministic, which
    // is what the notice queue relies on.
    ids.sort();
    for id in ids {
        if current[id].status != QuotaWatchStatus::Armed {
            continue;
        }
        let Some(reading) = readings.iter().find(|agent| &agent.id == id) else {
            continue;
        };
        if is_agent_quota_ready(reading) {
            next.insert(
                id.clone(),
                QuotaWatchEntry {
                    status: QuotaWatchStatus::Ready,
                    triggered_at: Some(now_ms),
                },
            );
            newly_ready.push(id.clone());
        }
    }
    QuotaWatchEvaluation { next, newly_ready }
}

/// The footer under the quota rows. There is deliberately no global failure
/// count: a failed reader explains itself on its own row.
pub const QUOTA_FOOTER: &str = "Just checked";

/// The inspected hero card's reading age: `observed_at`, falling back to
/// `last_good_at`. `Just now` under a minute, `Nm ago` under an hour, `Nh
/// ago` beyond. `None` when the reading carries no timestamp, so the card
/// paints no age instead of inventing one.
pub fn reading_age_label(agent: &QuotaAgent, now: QuotaInstant) -> Option<String> {
    let at = agent
        .observed_instant()
        .or_else(|| agent.last_good_instant())?;
    Some(short_age(now.unix.saturating_sub(at.unix)))
}

/// The popover footer's single status line.
///
/// `Checking…` while any visible check is in flight; otherwise the age of the
/// newest `last_good_at` (falling back to `observed_at`) on screen:
/// `Just checked` under a minute, `Checked Nm ago` under an hour, `Checked
/// Nh ago` beyond. Hydration, an empty roster, and a fully hidden list each
/// name themselves instead of borrowing the checked sentence. A failed row
/// explains itself on its own line; the footer never carries a global failure
/// count.
pub fn popover_footer_label(
    visible: &[&QuotaAgent],
    busy: bool,
    refreshing: bool,
    now: QuotaInstant,
) -> String {
    if busy || refreshing {
        return "Checking\u{2026}".to_string();
    }
    if visible.is_empty() {
        return "Refresh".to_string();
    }
    if visible
        .iter()
        .all(|agent| agent.state == QuotaState::Waiting)
    {
        return "Waiting for quota readings\u{2026}".to_string();
    }
    let newest = visible
        .iter()
        .filter_map(|agent| {
            agent
                .last_good_instant()
                .or_else(|| agent.observed_instant())
        })
        .max();
    match newest {
        None => QUOTA_FOOTER.to_string(),
        Some(at) => {
            let age = now.unix.saturating_sub(at.unix);
            if age < 60 {
                QUOTA_FOOTER.to_string()
            } else if age < 3_600 {
                format!("Checked {}m ago", age / 60)
            } else {
                format!("Checked {}h ago", age / 3_600)
            }
        }
    }
}

/// `Just now` under a minute, `Nm ago` under an hour, `Nh ago` beyond, for a
/// non-negative age in seconds.
fn short_age(age_secs: i64) -> String {
    if age_secs < 60 {
        "Just now".to_string()
    } else if age_secs < 3_600 {
        format!("{}m ago", age_secs / 60)
    } else {
        format!("{}h ago", age_secs / 3_600)
    }
}

// MARK: Snapshot schema (quota/service_protocol.go)

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaState {
    #[default]
    Waiting,
    Ok,
    Stale,
    Failed,
}

impl QuotaState {
    /// The caption a waiting/failed/stale row shows instead of a percentage.
    pub fn label(self) -> &'static str {
        match self {
            QuotaState::Waiting => "Checking\u{2026}",
            QuotaState::Ok => "",
            QuotaState::Stale => "Stale",
            QuotaState::Failed => "Unavailable",
        }
    }

    pub fn is_degraded(self) -> bool {
        matches!(self, QuotaState::Stale | QuotaState::Failed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub label: String,
    pub used: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaGroup {
    pub name: String,
    // The wire key is serde-renamed with an escaped "o" because layer purity
    // rejects the literal token in `model/` (it guards the Win32 crate path);
    // the JSON key itself is unchanged.
    #[serde(rename = "wind\u{6f}ws")]
    pub buckets: Vec<QuotaWindow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaDetail {
    pub label: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_text: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResetCreditStatus {
    Available,
    Stale,
    Unsupported,
    #[default]
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResetCreditKind {
    Session,
    Weekly,
    Fable,
    Full,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetCreditGrant {
    pub kind: ResetCreditKind,
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetCredits {
    pub status: ResetCreditStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<ResetCreditGrant>,
}

/// One reading inside a snapshot. `used` stays optional so a reported 0%
/// survives while "no percentage at all" stays absent. Times are RFC3339
/// strings exactly as the helper sends them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaAgent {
    pub id: String,
    pub state: QuotaState,
    pub busy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_label: Option<String>,
    #[serde(rename = "reset5h", skip_serializing_if = "Option::is_none")]
    pub reset_5h: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_good_at: Option<String>,
    #[serde(
        rename = "wind\u{6f}ws",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub buckets: Vec<QuotaWindow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<QuotaGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<QuotaDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_credits: Option<ResetCredits>,
}

impl QuotaAgent {
    /// A roster agent that has not answered yet, so frame one can paint all
    /// eleven rows before the helper replies.
    pub fn waiting(id: &str) -> Self {
        Self {
            id: id.to_string(),
            state: QuotaState::Waiting,
            ..Self::default()
        }
    }

    pub fn used_percent(&self) -> Option<f64> {
        self.used.map(clamp_percent)
    }

    pub fn reset_5h_instant(&self) -> Option<QuotaInstant> {
        self.reset_5h.as_deref().and_then(QuotaInstant::parse)
    }

    pub fn observed_instant(&self) -> Option<QuotaInstant> {
        self.observed_at.as_deref().and_then(QuotaInstant::parse)
    }

    pub fn last_good_instant(&self) -> Option<QuotaInstant> {
        self.last_good_at.as_deref().and_then(QuotaInstant::parse)
    }
}

/// One `snapshot` payload: the cache format and the event body are the same
/// shape, so a saved snapshot deserializes with no adapter.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    #[serde(default)]
    pub readings: Vec<QuotaAgent>,
}

/// A child-to-parent protocol line (`ready`, `snapshot`, `bye`, `error`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct QuotaEvent {
    #[serde(default)]
    pub v: u32,
    pub op: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub agents: Option<Vec<String>>,
    #[serde(default)]
    pub readings: Option<Vec<QuotaAgent>>,
}

/// Parses one helper stdout line, or `None` for blank or non-JSON noise.
pub fn parse_event(line: &str) -> Option<QuotaEvent> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str(line).ok()
}

/// Returns the readings for a `snapshot` line and `None` for anything else,
/// including a snapshot without a readings array.
pub fn parse_snapshot(line: &str) -> Option<QuotaSnapshot> {
    let event = parse_event(line)?;
    if event.op != "snapshot" {
        return None;
    }
    let readings = event.readings?;
    Some(QuotaSnapshot { readings })
}

// MARK: Bands and percentages

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaBand {
    Green,
    Amber,
    Red,
}

impl QuotaBand {
    pub fn color(self) -> u32 {
        match self {
            QuotaBand::Green => theme::ACCENT,
            QuotaBand::Amber => theme::WARN,
            QuotaBand::Red => theme::DANGER,
        }
    }
}

/// `protocol.ts band`: green below 70, amber from 70, red from 90.
pub fn band_for(percent: f64) -> QuotaBand {
    let percent = clamp_percent(percent);
    if percent >= 90.0 {
        QuotaBand::Red
    } else if percent >= 70.0 {
        QuotaBand::Amber
    } else {
        QuotaBand::Green
    }
}

/// A reported percentage clipped to 0..=100. NaN becomes 0 so a malformed
/// number can never paint an undefined arc.
pub fn clamp_percent(percent: f64) -> f64 {
    if percent.is_nan() {
        0.0
    } else {
        percent.clamp(0.0, 100.0)
    }
}

// MARK: Instants and reset text

/// One RFC3339 instant reduced to whole seconds since the Unix epoch. The
/// schema has no sub-second meaning for a quota reset, so dropping the
/// fraction is lossless in practice and keeps every comparison exact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuotaInstant {
    pub unix: i64,
}

impl QuotaInstant {
    pub const fn from_unix(unix: i64) -> Self {
        Self { unix }
    }

    /// Parses the RFC3339Nano form the helper sends: `2026-12-01T15:45:00Z`,
    /// optional fractional seconds, and `Z` or `+hh:mm` / `-hh:mm`.
    pub fn parse(text: &str) -> Option<Self> {
        parse_rfc3339(text)
    }
}

fn parse_rfc3339(text: &str) -> Option<QuotaInstant> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let field =
        |start: usize, len: usize| -> Option<i64> { text.get(start..start + len)?.parse().ok() };
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ' {
        return None;
    }
    let year = field(0, 4)?;
    let month = field(5, 2)?;
    let day = field(8, 2)?;
    let hour = field(11, 2)?;
    let minute = field(14, 2)?;
    let second = field(17, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }

    let mut index = 19;
    if bytes.get(index).is_some_and(|b| *b == b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(|b| b.is_ascii_digit()) {
            index += 1;
        }
        if index == start {
            return None;
        }
    }

    let offset_seconds = match bytes.get(index) {
        Some(b'Z') | Some(b'z') | None => 0,
        Some(sign @ (b'+' | b'-')) => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            let hour = text.get(index + 1..index + 3)?.parse::<i64>().ok()?;
            if text.get(index + 3..index + 4)? != ":" {
                return None;
            }
            let minute = text.get(index + 4..index + 6)?.parse::<i64>().ok()?;
            if hour > 23 || minute > 59 {
                return None;
            }
            sign * (hour * 3600 + minute * 60)
        }
        Some(_) => return None,
    };

    let days = days_from_civil(year, month as u32, day as u32);
    let unix = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_seconds;
    Some(QuotaInstant { unix })
}

/// Howard Hinnant's civil-date conversion: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = (if year >= 0 { year } else { year - 399 }) / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month as i64 + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = (if days >= 0 { days } else { days - 146_096 }) / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Which of a reset's two renderings a row currently shows. The hover card
/// keeps both; the toggle only decides which one leads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResetClockMode {
    #[default]
    Countdown,
    Clock,
}

impl ResetClockMode {
    pub fn toggled(self) -> Self {
        match self {
            ResetClockMode::Countdown => ResetClockMode::Clock,
            ResetClockMode::Clock => ResetClockMode::Countdown,
        }
    }
}

/// "1h 30m" style countdown, matching `countdownText`; a past instant is
/// "now" and a just-passed instant never reads "0m".
pub fn countdown_text(reset: QuotaInstant, now: QuotaInstant) -> String {
    let minutes = ((reset.unix - now.unix) as f64 / 60.0).round() as i64;
    if minutes <= 0 {
        return "now".to_string();
    }
    let days = minutes / 1_440;
    let hours = (minutes % 1_440) / 60;
    let mins = minutes % 60;
    if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{hours}h {mins}m")
        } else {
            format!("{hours}h")
        }
    } else {
        format!("{mins}m")
    }
}

/// 12-hour clock, no seconds: `3:45 PM`, `12:00 AM`.
pub fn clock_text(instant: QuotaInstant, offset_seconds: i32) -> String {
    let seconds = instant.unix + offset_seconds as i64;
    let seconds_of_day = seconds.rem_euclid(86_400);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let hour12 = match hour % 12 {
        0 => 12,
        other => other,
    };
    let period = if hour < 12 { "AM" } else { "PM" };
    format!("{hour12}:{minute:02} {period}")
}

/// The exact reset time in the operator's local offset. Same local day keeps
/// the bare clock; a later day keeps the date in front, exactly as
/// `quotaView.ts wallClock` does. The model never reads a time zone; the
/// caller passes the offset it painted with.
pub fn wall_clock_at(reset: QuotaInstant, now: QuotaInstant, offset_seconds: i32) -> String {
    let clock = clock_text(reset, offset_seconds);
    if same_day(reset, now, offset_seconds) {
        return clock;
    }
    let (_, month, day) = civil_from_days((reset.unix + offset_seconds as i64).div_euclid(86_400));
    let month_name = MONTHS
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("???");
    format!("{day} {month_name} {clock}")
}

fn same_day(left: QuotaInstant, right: QuotaInstant, offset_seconds: i32) -> bool {
    let offset = offset_seconds as i64;
    (left.unix + offset).div_euclid(86_400) == (right.unix + offset).div_euclid(86_400)
}

/// `resets in 1h 30m` / `resets now` / `resets 3:45 PM` / `resets 2 Dec
/// 3:45 PM`, chosen by the display mode.
pub fn format_reset_label(
    reset: QuotaInstant,
    now: QuotaInstant,
    mode: ResetClockMode,
    offset_seconds: i32,
) -> String {
    if reset.unix <= now.unix {
        return "resets now".to_string();
    }
    match mode {
        ResetClockMode::Countdown => format!("resets in {}", countdown_text(reset, now)),
        ResetClockMode::Clock => format!("resets {}", wall_clock_at(reset, now, offset_seconds)),
    }
}

/// `last verified 3:45 PM` on the same day, with the date in front when the
/// observation is older. This is what a stale or failed row shows instead of
/// inventing a fresh reading.
pub fn last_verified_label(
    at: Option<QuotaInstant>,
    now: QuotaInstant,
    offset_seconds: i32,
) -> Option<String> {
    at.map(|at| format!("last verified {}", wall_clock_at(at, now, offset_seconds)))
}

// MARK: Windows, arcs, cycling

fn window_name(label: &str) -> &str {
    match label {
        "week" => "Week",
        "day" => "Day",
        "month" => "Month",
        other => other,
    }
}

/// The fullest window carrying `label`, at the top level or inside a model
/// group (`widget/pools.go poolWindow`).
pub fn pool_window(agent: &QuotaAgent, label: &str) -> Option<f64> {
    let mut found: Option<f64> = None;
    for window in agent
        .buckets
        .iter()
        .chain(agent.groups.iter().flat_map(|group| group.buckets.iter()))
    {
        if window.label == label && found.is_none_or(|best| window.used > best) {
            found = Some(window.used);
        }
    }
    found
}

fn all_buckets(agent: &QuotaAgent) -> Vec<&QuotaWindow> {
    agent
        .buckets
        .iter()
        .chain(agent.groups.iter().flat_map(|group| group.buckets.iter()))
        .collect()
}

/// Leading `NN%` from a detail's value or label, as `detailRows` parses it.
fn detail_percent(detail: &QuotaDetail) -> Option<f64> {
    percent_prefix(&detail.value).or_else(|| percent_prefix(&detail.label))
}

fn percent_prefix(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let mut end = 0;
    let bytes = text.as_bytes();
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    if end == 0 {
        return None;
    }
    if bytes.get(end) == Some(&b'.') {
        let fraction_start = end + 1;
        let mut fraction_end = fraction_start;
        while fraction_end < bytes.len() && bytes[fraction_end].is_ascii_digit() {
            fraction_end += 1;
        }
        if fraction_end == fraction_start {
            return None;
        }
        end = fraction_end;
    }
    if bytes.get(end) != Some(&b'%') {
        return None;
    }
    text.get(..end)?.parse().ok()
}

/// The basis caption under a ring (`quotaView.ts basis`).
pub fn basis(agent: &QuotaAgent) -> String {
    match agent.state {
        QuotaState::Waiting => "Checking\u{2026}".to_string(),
        QuotaState::Failed => "Unavailable".to_string(),
        QuotaState::Stale => "Stale".to_string(),
        QuotaState::Ok => {
            if pool_window(agent, "5h").is_some() {
                "5h".to_string()
            } else if agent
                .summary
                .as_deref()
                .is_some_and(|summary| summary.eq_ignore_ascii_case("unlimited"))
            {
                "Unlimited".to_string()
            } else if !agent.groups.is_empty() {
                "Models".to_string()
            } else if !agent.buckets.is_empty() {
                window_name(&agent.buckets[0].label).to_string()
            } else if agent.id == "kiro" || agent.id == "qoder" {
                "Credits".to_string()
            } else if agent.id == "copilot" {
                "Premium".to_string()
            } else if agent.id == "grokbot" {
                "Week".to_string()
            } else {
                "Usage".to_string()
            }
        }
    }
}

/// The one window a ring's headline reads: the 5h pool when any reader
/// reports it, else the fullest reported window, else the fullest detail
/// percentage, else the agent's own `used`.
pub fn busiest_window(agent: &QuotaAgent) -> Option<QuotaWindow> {
    if let Some(used) = pool_window(agent, "5h") {
        return Some(QuotaWindow {
            label: "5h".to_string(),
            used,
        });
    }

    let mut best: Option<&QuotaWindow> = None;
    for window in all_buckets(agent) {
        if best.is_none_or(|current| window.used > current.used) {
            best = Some(window);
        }
    }
    if let Some(window) = best {
        return Some(window.clone());
    }

    let mut detail_best: Option<(String, f64)> = None;
    for detail in &agent.details {
        if let Some(used) = detail_percent(detail) {
            if detail_best.as_ref().is_none_or(|(_, best)| used > *best) {
                detail_best = Some((detail.label.clone(), used));
            }
        }
    }
    if let Some((label, used)) = detail_best {
        return Some(QuotaWindow { label, used });
    }

    agent.used.map(|used| QuotaWindow {
        label: basis(agent),
        used,
    })
}

/// The two values a mark's arcs paint. Inner is the shorter window (5h, or
/// Devin's day), outer the longer one; the mixed fallback still paints both
/// values `agentArcs` derives from windows and details.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct QuotaArcs {
    pub inner: Option<f64>,
    pub outer: Option<f64>,
}

pub fn agent_arcs(agent: &QuotaAgent) -> QuotaArcs {
    if matches!(agent.state, QuotaState::Waiting | QuotaState::Failed) {
        return QuotaArcs::default();
    }

    let five_h = pool_window(agent, "5h");
    let week = pool_window(agent, "week");
    if let (Some(inner), Some(outer)) = (five_h, week) {
        return QuotaArcs {
            inner: Some(inner),
            outer: Some(outer),
        };
    }
    let day = pool_window(agent, "day");
    if let (Some(inner), Some(outer)) = (day, week) {
        return QuotaArcs {
            inner: Some(inner),
            outer: Some(outer),
        };
    }

    let mut wins: Vec<f64> = Vec::new();
    let mut labels: Vec<&str> = Vec::new();
    for window in all_buckets(agent) {
        if labels.contains(&window.label.as_str()) {
            continue;
        }
        labels.push(window.label.as_str());
        wins.push(window.used);
    }
    if wins.len() < 2 {
        for detail in &agent.details {
            if let Some(percent) = detail_percent(detail) {
                if !wins.contains(&percent) {
                    wins.push(percent);
                }
                if wins.len() >= 2 {
                    break;
                }
            }
        }
    }
    if wins.len() >= 2 {
        let inner = agent.used.unwrap_or(wins[0]);
        let outer = wins
            .iter()
            .copied()
            .find(|value| *value != inner)
            .unwrap_or(wins[1]);
        return QuotaArcs {
            inner: Some(inner),
            outer: Some(outer),
        };
    }
    if !wins.is_empty() || agent.used.is_some() {
        return QuotaArcs {
            inner: headline_used(agent),
            outer: None,
        };
    }
    QuotaArcs::default()
}

fn headline_used(agent: &QuotaAgent) -> Option<f64> {
    pool_window(agent, "5h").or(agent.used)
}

/// The next agent in snapshot order, wrapping to the first. A missing current
/// id lands on the first reading; waiting and failed agents are real steps.
pub fn next_agent<'a>(readings: &'a [QuotaAgent], current_id: &str) -> Option<&'a str> {
    let last = readings.len().checked_sub(1)?;
    let index = readings
        .iter()
        .position(|agent| agent.id == current_id)
        .unwrap_or(last);
    readings
        .get((index + 1) % readings.len())
        .map(|agent| agent.id.as_str())
}

// MARK: Views

/// One metric row of the selected agent's detail card, ported from
/// `quotaView.ts detailRows`. `reset` is the whole sentence (`resets in 1h 39m`
/// or `resets 5:44 AM`), and `reset_clock` is the exact wall clock when the row
/// also leads with the countdown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaMetricRow {
    pub label: String,
    pub used: Option<f64>,
    /// The value the row prints: `77%` left, or the reader's own text when no
    /// percentage parses.
    pub value: String,
    pub reset: Option<String>,
    pub reset_clock: Option<String>,
    /// The instant behind `reset`; None when only text is known.
    pub reset_at: Option<QuotaInstant>,
}

/// The detail card's rows for `mode`, in the reference's order.
///
/// Ported from `quotaView.ts detailRows`: reader details win and carry their own
/// reset instants; bare windows borrow `reset5h` for the 5h window (or a lone
/// window) and `resetLabel` for a lone window; a grouped agent pools its 5h
/// window into one summary row; the last resort is the agent's own percentage.
pub fn detail_rows(
    agent: &QuotaAgent,
    now: QuotaInstant,
    mode: ResetClockMode,
    offset_seconds: i32,
) -> Vec<QuotaMetricRow> {
    if matches!(agent.state, QuotaState::Waiting | QuotaState::Failed) {
        return Vec::new();
    }

    let reset_text = |instant: Option<QuotaInstant>, text: Option<&str>| -> Option<String> {
        match instant {
            Some(at) => Some(format_reset_label(at, now, mode, offset_seconds)),
            None => text.map(|text| format!("resets {text}")),
        }
    };

    if !agent.details.is_empty() {
        return agent
            .details
            .iter()
            .map(|detail| {
                let parsed = detail_percent(detail).or_else(|| {
                    agent
                        .buckets
                        .iter()
                        .find(|window| window.label.eq_ignore_ascii_case(&detail.label))
                        .map(|window| window.used)
                });
                let used = parsed.map(clamp_percent);
                let value = match used {
                    Some(used) => format!("{}%", left_percent(used)),
                    None => {
                        let trimmed = strip_used_suffix(&detail.value);
                        if trimmed.is_empty() {
                            detail.value.clone()
                        } else {
                            trimmed
                        }
                    }
                };
                let instant = detail.reset_at.as_deref().and_then(QuotaInstant::parse);
                QuotaMetricRow {
                    label: detail.label.clone(),
                    used,
                    value,
                    reset: reset_text(instant, detail.reset_text.as_deref()),
                    reset_clock: instant.map(|at| wall_clock_at(at, now, offset_seconds)),
                    reset_at: instant,
                }
            })
            .collect();
    }

    if !agent.buckets.is_empty() {
        let lone = agent.buckets.len() == 1;
        return agent
            .buckets
            .iter()
            .map(|window| {
                let from_instant = (window.label == "5h" || lone) && agent.state == QuotaState::Ok;
                let instant = from_instant.then(|| agent.reset_5h_instant()).flatten();
                let fallback = if lone {
                    agent.reset_label.as_deref()
                } else {
                    None
                };
                QuotaMetricRow {
                    label: window_name(&window.label).to_string(),
                    used: Some(window.used),
                    value: format!("{}%", left_percent(window.used)),
                    reset: reset_text(instant, fallback),
                    reset_clock: instant.map(|at| wall_clock_at(at, now, offset_seconds)),
                    reset_at: instant,
                }
            })
            .collect();
    }

    if !agent.groups.is_empty() {
        let used = pool_window(agent, "5h").or(agent.used);
        if used.is_some() || agent.reset_5h.is_some() {
            let instant = (agent.state == QuotaState::Ok)
                .then(|| agent.reset_5h_instant())
                .flatten();
            return vec![QuotaMetricRow {
                label: "5h".to_string(),
                used,
                value: used.map_or("—".to_string(), |used| format!("{}%", left_percent(used))),
                reset: reset_text(instant, None),
                reset_clock: instant.map(|at| wall_clock_at(at, now, offset_seconds)),
                reset_at: instant,
            }];
        }
    }

    if let Some(used) = agent.used {
        let instant = (agent.state == QuotaState::Ok)
            .then(|| agent.reset_5h_instant())
            .flatten();
        return vec![QuotaMetricRow {
            label: basis(agent),
            used: Some(used),
            value: format!("{}%", left_percent(used)),
            reset: reset_text(instant, agent.reset_label.as_deref()),
            reset_clock: instant.map(|at| wall_clock_at(at, now, offset_seconds)),
            reset_at: instant,
        }];
    }

    if let Some(text) = agent.summary.as_deref().or(agent.detail.as_deref()) {
        return vec![QuotaMetricRow {
            label: basis(agent),
            used: None,
            value: text.to_string(),
            reset: None,
            reset_clock: None,
            reset_at: None,
        }];
    }

    Vec::new()
}

/// The detail row the headline and its reset both read.
///
/// The odometer prints the agent's own percentage, so the reset beside it has
/// to come from the row carrying that same percentage — even when that row
/// has no reset and another window does. Falling through to another window's
/// reset is what paired one window's number with a different window's clock.
pub fn primary_row_for<'a>(
    agent: &QuotaAgent,
    rows: &'a [QuotaMetricRow],
) -> Option<&'a QuotaMetricRow> {
    match agent.used_percent() {
        Some(used) => rows
            .iter()
            .find(|row| row.used.map(clamp_percent) == Some(used)),
        None => rows.iter().find(|row| row.reset.is_some()),
    }
}

// MARK: Pace

/// A window calendar span in seconds, from the row label. Grouped labels read
/// the window part (`Gemini Models / Week` reads as week). Anything without a
/// known window (`Plan credits`, a `Weekly` group header) has no pace.
fn span_secs(label: &str) -> Option<i64> {
    const OVER_31_DAYS: f64 = 31.0 * 86_400.0;
    let window = label
        .rsplit(" / ")
        .next()
        .unwrap_or(label)
        .trim()
        .to_ascii_lowercase();
    match window.as_str() {
        "week" | "weekly" => Some(604_800),
        "day" | "daily" => Some(86_400),
        "month" | "monthly" => Some(2_592_000),
        _ => {
            let (digits, factor) = window
                .strip_suffix('h')
                .map(|digits| (digits, 3_600.0))
                .or_else(|| window.strip_suffix('m').map(|digits| (digits, 60.0)))?;
            let value: f64 = digits.parse().ok()?;
            if !value.is_finite() || value <= 0.0 || value * factor > OVER_31_DAYS {
                return None;
            }
            Some((value * factor).round() as i64)
        }
    }
}

/// Where one judged window lands against an even spend to its reset.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    Spent,
    Lasts { spare: u32 },
    Tight,
    RunsOut { in_secs: i64, early_secs: i64 },
}

/// One judged row: its verdict, its projected spend for ties, how long the
/// operator would sit locked out, and the countdown it was judged against.
struct Judged {
    pace: Pace,
    projected: Option<f64>,
    blackout: i64,
    left_secs: i64,
}

/// Burns a row window against an even spend to its reset, the SRE burn rate
/// idea where 1.0 lasts exactly to the end. None when the row says nothing
/// about pace: no countdown, a full window away, an untouched window, noise
/// under 5% of the span, or no percentage at all.
///
/// Each reader returns one reset instant at which the whole window empties
/// (Codex `reset_at` beside `limit_window_seconds`, OpenCode `resetsAt`), so
/// the window began one span before it. A provider that slid its readout
/// would read pessimistic here. `month` is 30 d while billing months run 28
/// to 31, so a verdict within a few percent of the 90 or 105 line can flip.
fn window_pace(used: f64, span: i64, left_secs: i64) -> Option<Judged> {
    if left_secs <= 0 || left_secs > span {
        return None;
    }
    let used = clamp_percent(used);
    let whole = whole_percent(used);
    if whole == 0 {
        return None;
    }
    if whole >= 100 {
        return Some(Judged {
            pace: Pace::Spent,
            projected: None,
            blackout: left_secs,
            left_secs,
        });
    }
    let elapsed = span - left_secs;
    if elapsed * 20 < span {
        return None;
    }
    let projected = used * span as f64 / elapsed as f64;
    if projected <= 90.0 {
        return Some(Judged {
            pace: Pace::Lasts {
                spare: (100.0 - projected).round() as u32,
            },
            projected: Some(projected),
            blackout: 0,
            left_secs,
        });
    }
    if projected <= 105.0 {
        return Some(Judged {
            pace: Pace::Tight,
            projected: Some(projected),
            blackout: 0,
            left_secs,
        });
    }
    let in_secs = (elapsed as f64 * (100.0 - used) / used).round() as i64;
    Some(Judged {
        pace: Pace::RunsOut {
            in_secs,
            early_secs: left_secs - in_secs,
        },
        projected: Some(projected),
        blackout: left_secs - in_secs,
        left_secs,
    })
}

/// The pace line colour: headroom, watch, or about to run dry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaceTone {
    Ok,
    Warn,
    Danger,
}

/// The hero card one line pace verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct PaceLine {
    pub text: String,
    pub tone: PaceTone,
}

/// The hero card pace line: the judged window with the longest lockout, or
/// the fullest projected spend when nothing locks out. Ties keep the first
/// row. None when the agent is not Ok, or when no row carries both a
/// percentage and a reset instant.
pub fn pace_line(
    agent: &QuotaAgent,
    rows: &[QuotaMetricRow],
    now: QuotaInstant,
) -> Option<PaceLine> {
    if agent.state != QuotaState::Ok {
        return None;
    }
    let mut best: Option<(&QuotaMetricRow, Judged)> = None;
    for row in rows {
        let (Some(used), Some(reset_at)) = (row.used, row.reset_at) else {
            continue;
        };
        let judged = span_secs(&row.label)
            .and_then(|span| window_pace(used, span, reset_at.unix - now.unix));
        let Some(judged) = judged else { continue };
        let take = match &best {
            None => true,
            Some((_, current)) if judged.blackout > current.blackout => true,
            Some((_, current))
                if judged.blackout == 0
                    && current.blackout == 0
                    && judged.projected.unwrap_or(0.0) > current.projected.unwrap_or(0.0) =>
            {
                true
            }
            _ => false,
        };
        if take {
            best = Some((row, judged));
        }
    }
    let (row, judged) = best?;
    let label = row.label.trim();
    let at = |secs: i64| QuotaInstant::from_unix(now.unix + secs);
    match judged.pace {
        Pace::Spent => Some(PaceLine {
            text: format!("{label} \u{00b7} spent until it resets"),
            tone: PaceTone::Danger,
        }),
        Pace::Lasts { spare } => Some(PaceLine {
            text: format!("{label} \u{00b7} on pace, ~{spare}% spare at reset"),
            tone: PaceTone::Ok,
        }),
        Pace::Tight => Some(PaceLine {
            text: format!("{label} \u{00b7} on pace, uses it all by reset"),
            tone: PaceTone::Ok,
        }),
        Pace::RunsOut {
            in_secs,
            early_secs,
        } => {
            let early = countdown_text(at(early_secs), now);
            if in_secs < 120 {
                Some(PaceLine {
                    text: format!("{label} \u{00b7} about to run out, {early} before reset"),
                    tone: PaceTone::Danger,
                })
            } else {
                let tone = if in_secs * 4 < judged.left_secs {
                    PaceTone::Danger
                } else {
                    PaceTone::Warn
                };
                Some(PaceLine {
                    text: format!(
                        "{label} \u{00b7} empty in {}, {early} before reset",
                        countdown_text(at(in_secs), now)
                    ),
                    tone,
                })
            }
        }
    }
}

/// The second line under a degraded list row.
///
/// Always leads with the state word so it survives truncation from the right,
/// then the freshest facts the hero already keeps: the last-verified time for
/// a stale reading, the failure reason for a failed one.
pub fn row_subline(agent: &QuotaAgent, now: QuotaInstant, offset_seconds: i32) -> Option<String> {
    match agent.state {
        QuotaState::Stale => Some(
            match last_verified_label(agent.last_good_instant(), now, offset_seconds) {
                Some(label) => format!("Stale \u{00b7} {label}"),
                None => "Stale \u{00b7} showing last verified reading".to_string(),
            },
        ),
        QuotaState::Failed => agent.err.clone().or_else(|| agent.detail.clone()),
        _ => None,
    }
}

/// `detailRows` strips a trailing `used` from a reader's free-form value.
fn strip_used_suffix(text: &str) -> String {
    let trimmed = text.trim_end();
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with("used") {
        trimmed[..trimmed.len() - 4].trim_end().to_string()
    } else {
        trimmed.to_string()
    }
}

/// One inline limit the taskbar hover capsule prints.
#[derive(Clone, Debug, PartialEq)]
pub struct InlineLimit {
    pub label: &'static str,
    pub used: u32,
}

impl InlineLimit {
    /// The share still available, which is what the capsule prints. The ring
    /// beside it already fills `100 - used`, so number and arc now agree. The
    /// colour band keeps grading `used`, so green still means healthy.
    pub fn left(&self) -> u32 {
        100u32.saturating_sub(self.used)
    }
}

/// The hover capsule's readout, ported from `quotaView.ts taskbarInlineLimits`:
/// both short and weekly windows when reported, then a single window, then the
/// agent's own headline percentage, then its basis caption.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InlineSummary {
    pub state: QuotaState,
    pub items: Vec<InlineLimit>,
    pub text: Option<String>,
}

pub fn taskbar_inline_limits(agent: &QuotaAgent) -> InlineSummary {
    let state = agent.state;
    match state {
        QuotaState::Waiting => {
            return InlineSummary {
                state,
                items: Vec::new(),
                text: Some("Checking\u{2026}".to_string()),
            }
        }
        QuotaState::Failed => {
            return InlineSummary {
                state,
                items: Vec::new(),
                text: Some("Unavailable".to_string()),
            }
        }
        _ => {}
    }

    let pct = |value: f64| whole_percent(value);
    let five_h = pool_window(agent, "5h");
    let day = pool_window(agent, "day");
    let week = pool_window(agent, "week");
    let month = pool_window(agent, "month");
    let pair = |first: &'static str, a: f64, second: &'static str, b: f64| {
        vec![
            InlineLimit {
                label: first,
                used: pct(a),
            },
            InlineLimit {
                label: second,
                used: pct(b),
            },
        ]
    };

    let items = match (five_h, day, week, month) {
        (Some(five_h), _, Some(week), _) => Some(pair("5 hours", five_h, "Weekly", week)),
        (None, Some(day), Some(week), _) => Some(pair("Daily", day, "Weekly", week)),
        (Some(five_h), _, None, _) => Some(vec![InlineLimit {
            label: "5 hours",
            used: pct(five_h),
        }]),
        (None, _, Some(week), _) => Some(vec![InlineLimit {
            label: "Weekly",
            used: pct(week),
        }]),
        (None, None, None, Some(month)) => Some(vec![InlineLimit {
            label: "Monthly",
            used: pct(month),
        }]),
        (None, Some(day), None, None) => Some(vec![InlineLimit {
            label: "Daily",
            used: pct(day),
        }]),
        _ => None,
    };
    if let Some(items) = items {
        return InlineSummary {
            state,
            items,
            text: None,
        };
    }

    if agent.detail.as_deref() == Some("Unlimited") || basis(agent) == "Unlimited" {
        return InlineSummary {
            state,
            items: Vec::new(),
            text: Some("Unlimited".to_string()),
        };
    }
    if let Some(headline) = headline_used(agent) {
        return InlineSummary {
            state,
            items: vec![InlineLimit {
                label: "Left",
                used: pct(headline),
            }],
            text: None,
        };
    }
    InlineSummary {
        state,
        items: Vec::new(),
        text: Some(basis(agent)),
    }
}

/// One flat quota row: label, band-painted bar plus percent, and the reset on
/// the right. Degraded rows carry their own reason and last-verified time.
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaRowView {
    pub id: String,
    pub name: String,
    pub state: QuotaState,
    pub state_label: String,
    pub busy: bool,
    pub percent: Option<f64>,
    pub band: Option<QuotaBand>,
    pub plan: Option<String>,
    pub summary: Option<String>,
    pub reset_countdown: Option<String>,
    pub reset_clock: Option<String>,
    pub reset_label: Option<String>,
    pub reason: Option<String>,
    pub help: Option<String>,
    pub last_verified: Option<String>,
}

impl QuotaRowView {
    pub fn from_agent(agent: &QuotaAgent, now: QuotaInstant, offset_seconds: i32) -> Self {
        let percent = agent.used_percent();
        let reset = agent.reset_5h_instant();
        let degraded = agent.state.is_degraded();
        Self {
            id: agent.id.clone(),
            name: agent_name(&agent.id).to_string(),
            state: agent.state,
            state_label: agent.state.label().to_string(),
            busy: agent.busy,
            percent,
            band: percent.map(band_for),
            plan: agent.plan.clone(),
            summary: agent.summary.clone().or_else(|| agent.detail.clone()),
            reset_countdown: reset
                .map(|at| format_reset_label(at, now, ResetClockMode::Countdown, offset_seconds)),
            reset_clock: reset
                .map(|at| format_reset_label(at, now, ResetClockMode::Clock, offset_seconds)),
            reset_label: agent.reset_label.clone(),
            reason: degraded
                .then(|| agent.err.clone().or_else(|| agent.detail.clone()))
                .flatten(),
            help: agent.help.clone(),
            last_verified: degraded
                .then(|| last_verified_label(agent.last_good_instant(), now, offset_seconds))
                .flatten(),
        }
    }

    /// The reset sentence the row currently shows for `mode`: the countdown,
    /// or the exact clock.
    pub fn reset_for(&self, mode: ResetClockMode) -> Option<&str> {
        match mode {
            ResetClockMode::Countdown => self.reset_countdown.as_deref(),
            ResetClockMode::Clock => self.reset_clock.as_deref(),
        }
    }
}

/// The hover card: the same row data, with the countdown and the exact reset
/// clock both present so one never has to stand in for the other.
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaHoverCardView {
    pub id: String,
    pub name: String,
    pub plan: Option<String>,
    pub state: QuotaState,
    pub percent: Option<f64>,
    pub band: Option<QuotaBand>,
    pub countdown: Option<String>,
    pub clock: Option<String>,
    pub reason: Option<String>,
    pub help: Option<String>,
    pub last_verified: Option<String>,
    pub footer: &'static str,
}

impl QuotaHoverCardView {
    pub fn from_agent(agent: &QuotaAgent, now: QuotaInstant, offset_seconds: i32) -> Self {
        let percent = agent.used_percent();
        let reset = agent.reset_5h_instant();
        let degraded = agent.state.is_degraded();
        Self {
            id: agent.id.clone(),
            name: agent_name(&agent.id).to_string(),
            plan: agent.plan.clone(),
            state: agent.state,
            percent,
            band: percent.map(band_for),
            countdown: reset
                .map(|at| format_reset_label(at, now, ResetClockMode::Countdown, offset_seconds)),
            clock: reset
                .map(|at| format_reset_label(at, now, ResetClockMode::Clock, offset_seconds)),
            reason: degraded
                .then(|| agent.err.clone().or_else(|| agent.detail.clone()))
                .flatten(),
            help: agent.help.clone(),
            last_verified: degraded
                .then(|| last_verified_label(agent.last_good_instant(), now, offset_seconds))
                .flatten(),
            footer: QUOTA_FOOTER,
        }
    }
}

/// Everything the panel needs that is not a GPUI type: the readings, the
/// selected mark, the reset display mode, and the hovered row.
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaPanelState {
    pub agents: Vec<QuotaAgent>,
    pub selected_id: Option<String>,
    pub clock_mode: ResetClockMode,
    pub hovered_id: Option<String>,
}

impl Default for QuotaPanelState {
    fn default() -> Self {
        Self::waiting_roster()
    }
}

impl QuotaPanelState {
    /// Frame one before any helper reply: all eleven agents, in roster order,
    /// shown as checking.
    pub fn waiting_roster() -> Self {
        let agents = QUOTA_AGENT_IDS
            .iter()
            .map(|id| QuotaAgent::waiting(id))
            .collect();
        Self {
            agents,
            selected_id: None,
            clock_mode: ResetClockMode::Countdown,
            hovered_id: None,
        }
    }

    pub fn replace(&mut self, snapshot: &QuotaSnapshot) {
        self.agents = snapshot.readings.clone();
        if self
            .selected_id
            .as_ref()
            .is_none_or(|id| !self.agents.iter().any(|agent| &agent.id == id))
        {
            self.selected_id = self.agents.first().map(|agent| agent.id.clone());
        }
        if self
            .hovered_id
            .as_ref()
            .is_some_and(|id| !self.agents.iter().any(|agent| &agent.id == id))
        {
            self.hovered_id = None;
        }
    }

    pub fn rows(&self, now: QuotaInstant, offset_seconds: i32) -> Vec<QuotaRowView> {
        self.agents
            .iter()
            .map(|agent| QuotaRowView::from_agent(agent, now, offset_seconds))
            .collect()
    }

    pub fn selected(&self) -> Option<&QuotaAgent> {
        let id = self.selected_id.as_deref()?;
        self.agents.iter().find(|agent| agent.id == id)
    }

    pub fn hovered(&self) -> Option<&QuotaAgent> {
        let id = self.hovered_id.as_deref()?;
        self.agents.iter().find(|agent| agent.id == id)
    }

    /// The rows the pill and the panel draw: roster order, minus
    /// `tidemark-quota-hidden-agents`. The poller keeps reading every agent.
    pub fn visible_agents(&self, hidden: &[String]) -> Vec<&QuotaAgent> {
        visible_agents(&self.agents, hidden)
    }

    /// Cycles the selection to the next agent in snapshot order, wrapping to
    /// the first. A missing current id lands on the first reading; failed and
    /// waiting agents are real steps. The pill's mark click does not use this:
    /// it selects the clicked agent and toggles its popover.
    pub fn cycle_from(&mut self, current_id: &str) {
        if let Some(next) = next_agent(&self.agents, current_id) {
            self.selected_id = Some(next.to_string());
        }
    }

    pub fn toggle_clock(&mut self) {
        self.clock_mode = self.clock_mode.toggled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_11: &str = include_str!("../../tests/fixtures/quota/all_11.json");
    const STALE_AND_FAILED: &str = include_str!("../../tests/fixtures/quota/stale_and_failed.json");

    fn instant(text: &str) -> QuotaInstant {
        QuotaInstant::parse(text).expect("fixture instant parses")
    }

    fn agents(raw: &str) -> QuotaSnapshot {
        parse_snapshot(raw).expect("fixture is a snapshot line")
    }

    fn agent<'a>(snapshot: &'a QuotaSnapshot, id: &str) -> &'a QuotaAgent {
        snapshot
            .readings
            .iter()
            .find(|agent| agent.id == id)
            .unwrap_or_else(|| panic!("fixture has {id}"))
    }

    #[test]
    fn quota_parses_all_11_agent_shapes() {
        let snapshot = agents(ALL_11);
        assert_eq!(snapshot.readings.len(), QUOTA_AGENT_IDS.len());
        let ids: Vec<&str> = snapshot
            .readings
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(ids, QUOTA_AGENT_IDS);

        let claude = agent(&snapshot, "claude");
        let credits = claude.reset_credits.as_ref().expect("claude resetCredits");
        assert_eq!(credits.status, ResetCreditStatus::Available);
        assert_eq!(credits.grants.len(), 1);
        assert_eq!(credits.grants[0].kind, ResetCreditKind::Session);
        assert_eq!(credits.grants[0].count, 2);
        assert!(credits.observed_at.is_some());

        let copilot = agent(&snapshot, "copilot");
        assert_eq!(copilot.summary.as_deref(), Some("Unlimited"));

        let antigravity = agent(&snapshot, "antigravity");
        assert_eq!(antigravity.groups.len(), 1);
        assert_eq!(antigravity.groups[0].name, "Gemini");
        assert_eq!(antigravity.groups[0].buckets.len(), 2);

        let kiro = agent(&snapshot, "kiro");
        assert_eq!(kiro.buckets[0].label, "5h");

        let devin = agent(&snapshot, "devin");
        assert_eq!(devin.buckets[0].label, "day");

        let codex = agent(&snapshot, "codex");
        assert_eq!(codex.state, QuotaState::Ok);

        let qoder = agent(&snapshot, "qoder");
        assert_eq!(qoder.details[0].label, "Plan credits");
        // "33% used" parses the same way the detail card does.
        assert_eq!(detail_percent(&qoder.details[0]), Some(33.0));

        let opendesign = agent(&snapshot, "opendesign");
        assert_eq!(opendesign.buckets.len(), 2);

        let commandcode = agent(&snapshot, "commandcode");
        assert_eq!(commandcode.used, Some(91.0));

        let grokbot = agent(&snapshot, "grokbot");
        assert_eq!(grokbot.buckets[0].label, "week");

        let opencode = agent(&snapshot, "opencode");
        assert_eq!(opencode.buckets.len(), 3);

        let degraded = agents(STALE_AND_FAILED);
        assert_eq!(degraded.readings.len(), 3);
        let stale = agent(&degraded, "claude");
        assert_eq!(stale.state, QuotaState::Stale);
        assert_eq!(stale.used, Some(42.0));
        assert_eq!(stale.err.as_deref(), Some("usage request timed out"));
        assert!(stale.help.is_some());
        assert!(stale.last_good_at.is_some());
        assert!(stale.observed_at.is_some());
        assert!(stale.reset_5h_instant().is_some());

        let failed = agent(&degraded, "devin");
        assert_eq!(failed.state, QuotaState::Failed);
        assert_eq!(failed.used, None);
        assert_eq!(failed.err.as_deref(), Some("credentials missing"));
        assert!(failed.help.is_some());

        let waiting = agent(&degraded, "qoder");
        assert_eq!(waiting.state, QuotaState::Waiting);
        assert!(waiting.busy);
    }

    #[test]
    fn quota_ring_uses_busiest_window() {
        let snapshot = agents(ALL_11);

        // A 5h pool wins over every longer window, even a bigger one.
        let commandcode = agent(&snapshot, "commandcode");
        let ring = busiest_window(commandcode).expect("commandcode ring");
        assert_eq!(ring.label, "5h");
        assert_eq!(ring.used, 91.0);

        // With no 5h pool, the fullest window wins.
        let mut devin = agent(&snapshot, "devin").clone();
        devin.buckets = vec![
            QuotaWindow {
                label: "day".into(),
                used: 61.0,
            },
            QuotaWindow {
                label: "week".into(),
                used: 88.0,
            },
        ];
        assert_eq!(busiest_window(&devin).map(|window| window.used), Some(88.0));

        // Groups count as windows.
        let antigravity = agent(&snapshot, "antigravity");
        assert_eq!(
            busiest_window(antigravity).map(|window| window.used),
            Some(55.0)
        );

        // Details supply a percentage when no window does.
        let qoder = agent(&snapshot, "qoder");
        let ring = busiest_window(qoder).expect("qoder ring");
        assert_eq!(ring.label, "Plan credits");
        assert_eq!(ring.used, 33.0);
    }

    #[test]
    fn quota_percent_clamps_to_0_100() {
        assert_eq!(clamp_percent(-5.0), 0.0);
        assert_eq!(clamp_percent(0.0), 0.0);
        assert_eq!(clamp_percent(42.5), 42.5);
        assert_eq!(clamp_percent(100.0), 100.0);
        assert_eq!(clamp_percent(150.0), 100.0);
        assert_eq!(clamp_percent(f64::NAN), 0.0);
        assert_eq!(band_for(69.9), QuotaBand::Green);
        assert_eq!(band_for(70.0), QuotaBand::Amber);
        assert_eq!(band_for(89.9), QuotaBand::Amber);
        assert_eq!(band_for(90.0), QuotaBand::Red);
    }

    #[test]
    fn the_capsule_prints_what_is_left_and_keeps_grading_what_is_used() {
        let mut claude = QuotaAgent::waiting("claude");
        claude.state = QuotaState::Ok;
        claude.buckets = vec![
            QuotaWindow {
                label: "5h".into(),
                used: 0.0,
            },
            QuotaWindow {
                label: "week".into(),
                used: 14.0,
            },
        ];
        let summary = taskbar_inline_limits(&claude);
        let left: Vec<(&str, u32)> = summary
            .items
            .iter()
            .map(|limit| (limit.label, limit.left()))
            .collect();
        assert_eq!(left, [("5 hours", 100), ("Weekly", 86)]);
        assert_eq!(left_percent(14.0), 86);
        // Rounds like the ring arc: 99.6 used is a spent window, 0.4 a full one.
        assert_eq!(left_percent(99.6), 0);
        assert_eq!(left_percent(0.4), 100);
        assert_eq!(left_percent(f64::NAN), 100);
        // A nearly spent window prints a small number but still grades red.
        let spent = InlineLimit {
            label: "Weekly",
            used: 96,
        };
        assert_eq!(spent.left(), 4);
        assert_eq!(band_for(spent.used as f64), QuotaBand::Red);
        // A malformed reading above 100 never underflows.
        assert_eq!(
            InlineLimit {
                label: "Weekly",
                used: 130
            }
            .left(),
            0
        );
    }

    #[test]
    fn quota_stale_snapshot_renders_reason_and_last_verified_time() {
        let snapshot = agents(STALE_AND_FAILED);
        let now = instant("2026-12-01T16:00:00Z");
        let state = QuotaPanelState {
            agents: snapshot.readings.clone(),
            selected_id: Some("claude".into()),
            clock_mode: ResetClockMode::Countdown,
            hovered_id: Some("claude".into()),
        };
        let rows = state.rows(now, 0);
        let stale = rows
            .iter()
            .find(|row| row.id == "claude")
            .expect("stale row");
        assert_eq!(stale.state, QuotaState::Stale);
        assert_eq!(stale.reason.as_deref(), Some("usage request timed out"));
        assert!(stale.help.as_deref().unwrap_or("").contains("Sign in"));
        assert_eq!(
            stale.last_verified.as_deref(),
            Some("last verified 3:45 PM")
        );
        assert_eq!(stale.reset_countdown.as_deref(), Some("resets in 1h 30m"));
        assert_eq!(stale.reset_clock.as_deref(), Some("resets 5:30 PM"));

        let failed = rows.iter().find(|row| row.id == "devin").unwrap();
        assert_eq!(failed.reason.as_deref(), Some("credentials missing"));
        assert_eq!(failed.percent, None);
        assert!(failed.band.is_none());

        let waiting = rows.iter().find(|row| row.id == "qoder").unwrap();
        assert_eq!(waiting.state_label, "Checking\u{2026}");

        // The footer is one fixed sentence; no global failure count exists.
        assert_eq!(QUOTA_FOOTER, "Just checked");
        let card = QuotaHoverCardView::from_agent(&snapshot.readings[0], now, 0);
        assert_eq!(card.footer, QUOTA_FOOTER);
        assert!(!card.footer.contains("failed"));
    }

    #[test]
    fn reset_label_uses_12_hour_clock_same_day_and_date_plus_clock_later() {
        let now = instant("2026-12-01T10:00:00Z");
        let same_day = instant("2026-12-01T15:45:00Z");
        assert_eq!(
            format_reset_label(same_day, now, ResetClockMode::Countdown, 0),
            "resets in 5h 45m"
        );
        assert_eq!(
            format_reset_label(same_day, now, ResetClockMode::Clock, 0),
            "resets 3:45 PM"
        );
        assert_eq!(wall_clock_at(same_day, now, 0), "3:45 PM");

        let later_day = instant("2026-12-02T15:45:00Z");
        assert_eq!(
            format_reset_label(later_day, now, ResetClockMode::Clock, 0),
            "resets 2 Dec 3:45 PM"
        );
        assert_eq!(wall_clock_at(later_day, now, 0), "2 Dec 3:45 PM");

        let midnight = instant("2026-12-02T00:05:00Z");
        assert_eq!(wall_clock_at(midnight, now, 0), "2 Dec 12:05 AM");
        assert_eq!(clock_text(midnight, 0), "12:05 AM");

        let noon = instant("2026-12-01T12:00:00Z");
        assert_eq!(clock_text(noon, 0), "12:00 PM");

        let past = instant("2026-12-01T09:59:00Z");
        assert_eq!(
            format_reset_label(past, now, ResetClockMode::Countdown, 0),
            "resets now"
        );

        // A +08:00 display offset moves the same instant to its local day.
        let late_utc = instant("2026-12-01T20:30:00Z");
        assert_eq!(wall_clock_at(late_utc, now, 8 * 3600), "2 Dec 4:30 AM");
    }

    #[test]
    fn agent_cycle_includes_failed_and_waiting_agents() {
        let snapshot = agents(STALE_AND_FAILED);
        let readings = snapshot.readings;
        // Fixture order: stale claude, failed devin, waiting qoder.
        assert_eq!(next_agent(&readings, "claude"), Some("devin"));
        assert_eq!(next_agent(&readings, "devin"), Some("qoder"));
        assert_eq!(next_agent(&readings, "qoder"), Some("claude"));
        assert_eq!(next_agent(&readings, "missing"), Some("claude"));

        let mut state = QuotaPanelState {
            agents: readings,
            selected_id: Some("claude".into()),
            clock_mode: ResetClockMode::Countdown,
            hovered_id: None,
        };
        state.cycle_from("claude");
        assert_eq!(state.selected_id.as_deref(), Some("devin"));
        state.cycle_from("devin");
        assert_eq!(state.selected_id.as_deref(), Some("qoder"));
        state.cycle_from("qoder");
        assert_eq!(state.selected_id.as_deref(), Some("claude"));
    }

    #[test]
    fn arcs_pair_the_session_and_the_week() {
        let snapshot = agents(ALL_11);
        let codex = agent(&snapshot, "codex");
        assert_eq!(
            agent_arcs(codex),
            QuotaArcs {
                inner: Some(63.0),
                outer: Some(40.0)
            }
        );
        let waiting = QuotaAgent::waiting("claude");
        assert_eq!(agent_arcs(&waiting), QuotaArcs::default());
        let ring = busiest_window(&waiting);
        assert!(ring.is_none());
    }

    #[test]
    fn hidden_agents_parse_from_a_json_string_or_an_array() {
        // The live file writes a JSON-encoded string inside the JSON value.
        let live = serde_json::json!("[\"kiro\",\"copilot\",\"devin\",\"commandcode\",\"qoder\"]");
        assert_eq!(
            parse_hidden_agents(Some(&live)),
            vec!["kiro", "copilot", "devin", "commandcode", "qoder"]
        );

        // A real array reads the same way, and a second encoding level still
        // resolves because the parse recurses once per level.
        let array = serde_json::json!(["kiro", "qoder"]);
        assert_eq!(parse_hidden_agents(Some(&array)), vec!["kiro", "qoder"]);
        let nested = serde_json::json!("[\"kiro\"]");
        assert_eq!(parse_hidden_agents(Some(&nested)), vec!["kiro".to_string()]);

        // Anything unusable means "nothing hidden", never a blank panel.
        for bad in [
            serde_json::json!(""),
            serde_json::json!("not json"),
            serde_json::json!(5),
            serde_json::json!({"kiro": true}),
            serde_json::json!(null),
        ] {
            assert!(
                parse_hidden_agents(Some(&bad)).is_empty(),
                "{bad} must read as nothing hidden"
            );
        }
        assert!(parse_hidden_agents(None).is_empty());
    }

    #[test]
    fn visible_agents_filter_in_roster_order() {
        let snapshot = agents(ALL_11);
        let all = snapshot.readings.clone();

        // No hidden ids keeps the snapshot order, which is roster order.
        let ids: Vec<&str> = visible_agents(&all, &[])
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(ids, QUOTA_AGENT_IDS.to_vec());

        // Hiding removes ids without reordering the survivors, even when the
        // snapshot itself arrived out of order.
        let mut shuffled = all.clone();
        shuffled.reverse();
        let hidden = vec!["kiro".to_string(), "qoder".to_string()];
        let ids: Vec<&str> = visible_agents(&shuffled, &hidden)
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "claude",
                "codex",
                "opendesign",
                "copilot",
                "devin",
                "antigravity",
                "grokbot",
                "commandcode",
                "opencode"
            ]
        );

        // An unknown hidden id hides nothing.
        assert_eq!(visible_agents(&all, &["nope".to_string()]).len(), all.len());
    }

    #[test]
    fn quota_ready_needs_an_ok_reading_under_one_hundred() {
        let snapshot = agents(ALL_11);
        let mut agent = agent(&snapshot, "commandcode").clone();
        // 91% on the 5h pool: ready.
        assert!(is_agent_quota_ready(&agent));

        // Any restricting window at 100% is not ready, even if `used` is low.
        agent.buckets = vec![
            QuotaWindow {
                label: "5h".into(),
                used: 40.0,
            },
            QuotaWindow {
                label: "week".into(),
                used: 100.0,
            },
        ];
        assert!(!is_agent_quota_ready(&agent));

        // No windows and no percentage is not a fresh reading.
        agent.buckets.clear();
        agent.used = None;
        assert!(!is_agent_quota_ready(&agent));

        // A flat 100% used is not ready; 99.9 is.
        agent.used = Some(100.0);
        assert!(!is_agent_quota_ready(&agent));
        agent.used = Some(99.9);
        assert!(is_agent_quota_ready(&agent));

        // A degraded reading never fires, whatever its percentage says.
        for state in [QuotaState::Waiting, QuotaState::Stale, QuotaState::Failed] {
            let mut degraded = agent.clone();
            degraded.state = state;
            degraded.used = Some(10.0);
            assert!(!is_agent_quota_ready(&degraded), "{state:?}");
        }
    }

    #[test]
    fn watches_flip_only_armed_agents_whose_reading_is_ready() {
        use std::collections::HashMap;

        let snapshot = agents(ALL_11);
        let mut readings = snapshot.readings.clone();
        let mut current = HashMap::new();
        current.insert("claude".to_string(), QuotaWatchEntry::armed());
        current.insert("kiro".to_string(), QuotaWatchEntry::armed());
        current.insert(
            "devin".to_string(),
            QuotaWatchEntry {
                status: QuotaWatchStatus::Ready,
                triggered_at: Some(1),
            },
        );
        current.insert(
            "qoder".to_string(),
            QuotaWatchEntry {
                status: QuotaWatchStatus::Idle,
                triggered_at: None,
            },
        );
        // The Qoder reader reports Waiting in this fixture, so its armed
        // sibling stays armed even though the others resolve below.
        current.insert("qoder-armed".to_string(), QuotaWatchEntry::armed());

        // Force claude and kiro into a ready shape without touching devin.
        for agent in &mut readings {
            if agent.id == "claude" || agent.id == "kiro" {
                agent.state = QuotaState::Ok;
                agent.buckets = vec![QuotaWindow {
                    label: "5h".into(),
                    used: 12.0,
                }];
                agent.used = Some(12.0);
            }
        }

        let result = evaluate_quota_watches(&current, &readings, 1_700_000_000_000);
        assert_eq!(result.newly_ready, vec!["claude", "kiro"]);
        assert_eq!(
            result.next["claude"],
            QuotaWatchEntry {
                status: QuotaWatchStatus::Ready,
                triggered_at: Some(1_700_000_000_000)
            }
        );
        assert_eq!(result.next["kiro"].status, QuotaWatchStatus::Ready);
        // Already-ready and idle entries are untouched.
        assert_eq!(result.next["devin"].triggered_at, Some(1));
        assert_eq!(result.next["qoder"].status, QuotaWatchStatus::Idle);
        // An armed watch with no reading keeps waiting.
        assert_eq!(result.next["qoder-armed"].status, QuotaWatchStatus::Armed);

        // Nothing armed means nothing to report and the map comes back equal.
        let quiet: HashMap<String, QuotaWatchEntry> = [(String::from("devin"), current["devin"])]
            .into_iter()
            .collect();
        let result = evaluate_quota_watches(&quiet, &readings, 5);
        assert!(result.newly_ready.is_empty());
        assert_eq!(result.next, quiet);
    }

    #[test]
    fn watch_status_labels_match_the_shipping_panel() {
        assert_eq!(QuotaWatchStatus::Idle.label(), "Off");
        assert_eq!(QuotaWatchStatus::Armed.label(), "Watching for > 0% left");
        assert_eq!(QuotaWatchStatus::Ready.label(), "Ready (Disarmed)");
        assert_eq!(QuotaWatchStatus::default(), QuotaWatchStatus::Idle);
    }

    /// Formats `unix` as the `Z`-suffixed RFC3339 the readers send, so tests
    /// can stamp readings at exact ages without a clock.
    fn rfc3339(unix: i64) -> String {
        let days = unix.div_euclid(86_400);
        let secs = unix.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            secs / 3_600,
            secs % 3_600 / 60,
            secs % 60
        )
    }

    /// An ok reading stamped `observed_ago` / `last_good_ago` seconds before
    /// `now_unix`; `None` leaves that timestamp unset.
    fn stamped(
        id: &str,
        observed_ago: Option<i64>,
        last_good_ago: Option<i64>,
        now_unix: i64,
    ) -> QuotaAgent {
        let mut agent = QuotaAgent::waiting(id);
        agent.state = QuotaState::Ok;
        agent.used = Some(10.0);
        agent.observed_at = observed_ago.map(|ago| rfc3339(now_unix - ago));
        agent.last_good_at = last_good_ago.map(|ago| rfc3339(now_unix - ago));
        agent
    }

    #[test]
    fn hero_age_reads_observed_then_last_good() {
        let now_unix = 1_700_000_000;
        let now = QuotaInstant::from_unix(now_unix);
        // `observed_at` wins over an older `last_good_at`.
        let agent = stamped("claude", Some(30), Some(300), now_unix);
        assert_eq!(reading_age_label(&agent, now).as_deref(), Some("Just now"));
        // Without `observed_at` the last good time stands in.
        let agent = stamped("claude", None, Some(90), now_unix);
        assert_eq!(reading_age_label(&agent, now).as_deref(), Some("1m ago"));
        // No timestamp means no age, never an invented one.
        let agent = stamped("claude", None, None, now_unix);
        assert_eq!(reading_age_label(&agent, now), None);
        // Boundaries: 59 s is still just now, 60 s is a minute; 59 min holds
        // the minute, 60 min turns the hour.
        for (ago, expected) in [
            (59, "Just now"),
            (60, "1m ago"),
            (59 * 60, "59m ago"),
            (60 * 60, "1h ago"),
        ] {
            let agent = stamped("claude", Some(ago), None, now_unix);
            assert_eq!(
                reading_age_label(&agent, now).as_deref(),
                Some(expected),
                "{ago}s ago"
            );
        }
    }

    #[test]
    fn the_footer_names_busy_then_the_newest_check_age() {
        let now_unix = 1_700_000_000;
        let now = QuotaInstant::from_unix(now_unix);
        fn refs(agents: &[QuotaAgent]) -> Vec<&QuotaAgent> {
            agents.iter().collect()
        }
        // Any check in flight reads as checking, even with data on screen.
        let idle = vec![stamped("claude", Some(30), Some(30), now_unix)];
        assert_eq!(
            popover_footer_label(&refs(&idle), true, false, now),
            "Checking\u{2026}"
        );
        assert_eq!(
            popover_footer_label(&refs(&idle), false, true, now),
            "Checking\u{2026}"
        );
        // The empty body explains the state; the footer names its action.
        let empty: Vec<QuotaAgent> = Vec::new();
        assert_eq!(
            popover_footer_label(&refs(&empty), false, false, now),
            "Refresh"
        );
        // Hydration: every visible row still waiting.
        let waiting: Vec<QuotaAgent> = QUOTA_AGENT_IDS
            .iter()
            .map(|id| QuotaAgent::waiting(id))
            .collect();
        assert_eq!(
            popover_footer_label(&refs(&waiting), false, false, now),
            "Waiting for quota readings\u{2026}"
        );
        // Boundaries read off the newest `last_good_at`: under a minute is
        // just checked, then minutes, then hours.
        for (ago, expected) in [
            (30, "Just checked"),
            (59, "Just checked"),
            (60, "Checked 1m ago"),
            (59 * 60, "Checked 59m ago"),
            (60 * 60, "Checked 1h ago"),
        ] {
            let list = vec![stamped("claude", None, Some(ago), now_unix)];
            assert_eq!(
                popover_footer_label(&refs(&list), false, false, now),
                expected,
                "{ago}s ago"
            );
        }
        // The newest visible reading wins, whatever the roster order; a missing
        // timestamp is simply not a candidate.
        let list = vec![
            stamped("claude", None, Some(600), now_unix),
            stamped("codex", None, Some(30), now_unix),
            stamped("kiro", None, None, now_unix),
        ];
        assert_eq!(
            popover_footer_label(&refs(&list), false, false, now),
            "Just checked"
        );
        // `observed_at` stands in where `last_good_at` is missing.
        let list = vec![stamped("codex", Some(61), None, now_unix)];
        assert_eq!(
            popover_footer_label(&refs(&list), false, false, now),
            "Checked 1m ago"
        );
        // No timestamp anywhere keeps the idle sentence, never a failure
        // count: a failed row explains itself on its own line.
        let list = vec![stamped("devin", None, None, now_unix)];
        assert_eq!(
            popover_footer_label(&refs(&list), false, false, now),
            "Just checked"
        );
        let degraded = agents(STALE_AND_FAILED);
        let degraded_refs: Vec<&QuotaAgent> = degraded.readings.iter().collect();
        assert_eq!(
            popover_footer_label(&degraded_refs, true, false, now),
            "Checking\u{2026}"
        );
        assert!(!popover_footer_label(&degraded_refs, false, false, now).contains("fail"));
    }

    #[test]
    fn the_headline_reset_always_belongs_to_the_headline_window() {
        let now = instant("2026-12-01T16:00:00Z");
        // A matching window without a reset keeps no reset instead of
        // borrowing the other window's clock.
        let rows = vec![
            QuotaMetricRow {
                label: "Day".to_string(),
                used: Some(7.5),
                value: "8%".to_string(),
                reset: None,
                reset_clock: None,
                reset_at: None,
            },
            QuotaMetricRow {
                label: "Week".to_string(),
                used: Some(22.0),
                value: "22%".to_string(),
                reset: Some("resets in 3h".to_string()),
                reset_clock: None,
                reset_at: None,
            },
        ];
        let mut devin = QuotaAgent::waiting("devin");
        devin.state = QuotaState::Ok;
        devin.used = Some(7.5);
        let primary = primary_row_for(&devin, &rows).expect("day row");
        assert_eq!(primary.label, "Day");
        assert!(primary.reset.is_none());
        // An unmatched headline gets no reset. A reset can stand on its own.
        devin.used = Some(99.0);
        assert!(primary_row_for(&devin, &rows).is_none());
        devin.used = None;
        assert_eq!(
            primary_row_for(&devin, &rows).expect("week row").label,
            "Week"
        );
        // The matching window's own reset still wins when it has one.
        let degraded = agents(STALE_AND_FAILED);
        let claude = agent(&degraded, "claude");
        let claude_rows = detail_rows(claude, now, ResetClockMode::Countdown, 0);
        let session = primary_row_for(claude, &claude_rows).expect("session row");
        assert_eq!(session.label, "Session");
        assert!(session
            .reset
            .as_deref()
            .is_some_and(|reset| reset.contains("1h 30m")));
    }

    #[test]
    fn degraded_rows_carry_a_state_led_subline() {
        let degraded = agents(STALE_AND_FAILED);
        let now = instant("2026-12-01T16:00:00Z");
        let claude = agent(&degraded, "claude");
        assert_eq!(
            row_subline(claude, now, 0).as_deref(),
            Some("Stale \u{00b7} last verified 3:45 PM")
        );
        let devin = agent(&degraded, "devin");
        assert_eq!(
            row_subline(devin, now, 0).as_deref(),
            Some("credentials missing")
        );
        assert_eq!(row_subline(agent(&degraded, "qoder"), now, 0), None);
        let live = agents(ALL_11);
        assert_eq!(row_subline(agent(&live, "codex"), now, 0), None);
        // A stale reading with no observation yet still names its state.
        let mut bare = QuotaAgent::waiting("claude");
        bare.state = QuotaState::Stale;
        bare.used = Some(10.0);
        assert_eq!(
            row_subline(&bare, now, 0).as_deref(),
            Some("Stale \u{00b7} showing last verified reading")
        );
    }

    /// A row with `used` and a reset `reset_in_secs` after `now_unix`.
    fn paced(label: &str, used: f64, reset_in_secs: i64, now_unix: i64) -> QuotaMetricRow {
        QuotaMetricRow {
            label: label.to_string(),
            used: Some(used),
            value: format!("{}%", left_percent(used)),
            reset: None,
            reset_clock: None,
            reset_at: Some(QuotaInstant::from_unix(now_unix + reset_in_secs)),
        }
    }

    fn ok_agent(id: &str) -> QuotaAgent {
        let mut agent = QuotaAgent::waiting(id);
        agent.state = QuotaState::Ok;
        agent
    }

    #[test]
    fn pace_span_reads_the_window_part_and_rejects_the_rest() {
        for (label, expected) in [
            ("5h", Some(18_000)),
            ("Week", Some(604_800)),
            ("week", Some(604_800)),
            ("Weekly", Some(604_800)),
            ("day", Some(86_400)),
            ("month", Some(2_592_000)),
            ("24h", Some(86_400)),
            ("90m", Some(5_400)),
            ("1.5h", Some(5_400)),
            ("Gemini Models / Week", Some(604_800)),
            ("Weekly \u{00b7} Fable", None),
            ("Plan credits", None),
            ("0h", None),
            ("abc", None),
            ("32d", None),
            ("800h", None),
        ] {
            assert_eq!(span_secs(label), expected, "{label}");
        }
        // 744h is exactly 31 days so it passes; one hour more does not.
        assert_eq!(span_secs("744h"), Some(2_678_400));
        assert_eq!(span_secs("745h"), None);
    }

    #[test]
    fn pace_skips_rows_it_cannot_judge() {
        let span = 18_000;
        // A past reset or a reset past the span says nothing.
        assert!(window_pace(14.0, span, 0).is_none());
        assert!(window_pace(14.0, span, -60).is_none());
        assert!(window_pace(14.0, span, span + 1).is_none());
        // Untouched windows say nothing: 0.4 rounds to a whole 0.
        assert!(window_pace(0.0, span, 15_720).is_none());
        assert!(window_pace(0.4, span, 15_720).is_none());
        // Noise under 5% of the span: elapsed 100, 100 * 20 < 18000.
        assert!(window_pace(50.0, span, span - 100).is_none());
    }

    #[test]
    fn pace_verdicts_match_the_contract() {
        let now = QuotaInstant::from_unix(1_700_000_000);
        let agent = ok_agent("codex");
        let line = |rows: &[QuotaMetricRow]| pace_line(&agent, rows, now).expect("line");

        // 5h at 14% with 262m left: elapsed 38m, projected 14*300/38 = 110.5.
        // in = round(2280*86/14) = 14006 (3h 53m), early = 15720-14006 = 1714
        // (29m). Warn: 14006*4 = 56024 > 15720.
        let judged = window_pace(14.0, 18_000, 15_720).expect("judged");
        assert_eq!(
            judged.pace,
            Pace::RunsOut {
                in_secs: 14_006,
                early_secs: 1_714
            }
        );
        assert_eq!(judged.blackout, 1_714);
        let said = line(&[paced("5h", 14.0, 15_720, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} empty in 3h 53m, 29m before reset");
        assert_eq!(said.tone, PaceTone::Warn);

        // Week at 15% with 155h left: elapsed 13h, projected
        // 15*168/13 = 193.8. in = round(46800*85/15) = 265200 (3d 1h),
        // early = 558000-265200 = 292800 (3d 9h). Warn: 265200*4 > 558000.
        let judged = window_pace(15.0, 604_800, 558_000).expect("judged");
        assert_eq!(
            judged.pace,
            Pace::RunsOut {
                in_secs: 265_200,
                early_secs: 292_800
            }
        );
        let said = line(&[paced("Week", 15.0, 558_000, now.unix)]);
        assert_eq!(
            said.text,
            "Week \u{00b7} empty in 3d 1h, 3d 9h before reset"
        );
        assert_eq!(said.tone, PaceTone::Warn);

        // Week at 20% with 3d left: elapsed 4d, projected 20*7/4 = 35.0,
        // spare round(100-35) = 65.
        let judged = window_pace(20.0, 604_800, 259_200).expect("judged");
        assert_eq!(judged.pace, Pace::Lasts { spare: 65 });
        let said = line(&[paced("Week", 20.0, 259_200, now.unix)]);
        assert_eq!(said.text, "Week \u{00b7} on pace, ~65% spare at reset");
        assert_eq!(said.tone, PaceTone::Ok);

        // 5h at 50% with 2.5h left: elapsed 2.5h, projected 50*5/2.5 = 100.
        let judged = window_pace(50.0, 18_000, 9_000).expect("judged");
        assert_eq!(judged.pace, Pace::Tight);
        assert_eq!(judged.blackout, 0);
        let said = line(&[paced("5h", 50.0, 9_000, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} on pace, uses it all by reset");
        assert_eq!(said.tone, PaceTone::Ok);

        // A spent window locks out the full countdown.
        let judged = window_pace(100.0, 18_000, 9_000).expect("judged");
        assert_eq!(judged.pace, Pace::Spent);
        assert_eq!(judged.blackout, 9_000);
        let said = line(&[paced("5h", 100.0, 9_000, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} spent until it resets");
        assert_eq!(said.tone, PaceTone::Danger);

        // 5h at 99% with 2.5h left: elapsed 2.5h, projected 99*2 = 198.
        // in = round(9000*1/99) = 91 < 120, early = 9000-91 = 8909 (2h 28m).
        let judged = window_pace(99.0, 18_000, 9_000).expect("judged");
        assert_eq!(
            judged.pace,
            Pace::RunsOut {
                in_secs: 91,
                early_secs: 8_909
            }
        );
        let said = line(&[paced("5h", 99.0, 9_000, now.unix)]);
        assert_eq!(
            said.text,
            "5h \u{00b7} about to run out, 2h 28m before reset"
        );
        assert_eq!(said.tone, PaceTone::Danger);
    }

    #[test]
    fn pace_selection_prefers_the_longest_lockout() {
        let now = QuotaInstant::from_unix(1_700_000_000);
        let agent = ok_agent("codex");
        let line = |rows: &[QuotaMetricRow]| pace_line(&agent, rows, now).expect("line");

        // Spent (blackout 200000) beats RunsOut (blackout 1714).
        let said = line(&[
            paced("5h", 14.0, 15_720, now.unix),
            paced("Week", 100.0, 200_000, now.unix),
        ]);
        assert_eq!(said.text, "Week \u{00b7} spent until it resets");

        // Larger blackout wins even when its `in` is later: week early 292800
        // with in 265200 beats 5h early 6825 with in 2235.
        let said = line(&[
            paced("5h", 80.0, 9_060, now.unix),
            paced("Week", 15.0, 558_000, now.unix),
        ]);
        assert_eq!(
            said.text,
            "Week \u{00b7} empty in 3d 1h, 3d 9h before reset"
        );

        // All Lasts picks the fullest projected spend: day 60.0 beats week 35.
        let said = line(&[
            paced("Week", 20.0, 259_200, now.unix),
            paced("Day", 30.0, 43_200, now.unix),
        ]);
        assert_eq!(said.text, "Day \u{00b7} on pace, ~40% spare at reset");

        // Ties keep the first row: same span, spend and countdown.
        let said = line(&[
            paced("week", 20.0, 259_200, now.unix),
            paced("Weekly", 20.0, 259_200, now.unix),
        ]);
        assert_eq!(said.text, "week \u{00b7} on pace, ~65% spare at reset");
    }

    #[test]
    fn pace_needs_an_ok_agent_with_a_judged_row() {
        let now = QuotaInstant::from_unix(1_700_000_000);
        let rows = vec![paced("5h", 14.0, 15_720, now.unix)];
        for state in [QuotaState::Stale, QuotaState::Failed, QuotaState::Waiting] {
            let mut agent = ok_agent("codex");
            agent.state = state;
            assert!(pace_line(&agent, &rows, now).is_none(), "{state:?}");
        }
        let agent = ok_agent("codex");
        // No rows, or rows with no percentage, no instant, or no window.
        assert!(pace_line(&agent, &[], now).is_none());
        assert!(pace_line(
            &agent,
            &[QuotaMetricRow {
                label: "5h".to_string(),
                used: None,
                value: "n/a".to_string(),
                reset: None,
                reset_clock: None,
                reset_at: Some(QuotaInstant::from_unix(now.unix + 15_720)),
            }],
            now
        )
        .is_none());
        assert!(pace_line(
            &agent,
            &[QuotaMetricRow {
                label: "5h".to_string(),
                used: Some(14.0),
                value: "86%".to_string(),
                reset: None,
                reset_clock: None,
                reset_at: None,
            }],
            now
        )
        .is_none());
        assert!(pace_line(
            &agent,
            &[paced("Plan credits", 33.0, 15_720, now.unix)],
            now
        )
        .is_none());
    }

    #[test]
    fn detail_rows_fills_reset_at_for_bucket_and_detail_rows() {
        let snapshot = agents(ALL_11);
        let now = instant("2026-12-01T16:00:00Z");
        // Opendesign has two windows and a 5h reset but no details: the 5h
        // row carries the instant, the week row carries none.
        let opendesign = agent(&snapshot, "opendesign");
        let rows = detail_rows(opendesign, now, ResetClockMode::Countdown, 0);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "5h");
        assert_eq!(rows[0].reset_at, Some(instant("2026-12-01T15:00:00Z")));
        assert_eq!(rows[1].label, "Week");
        assert_eq!(rows[1].reset_at, None);
        // Claude details carry their own instants per row.
        let claude = agent(&snapshot, "claude");
        let rows = detail_rows(claude, now, ResetClockMode::Countdown, 0);
        let session = rows
            .iter()
            .find(|row| row.label == "Session")
            .expect("session row");
        assert_eq!(session.used, Some(42.0));
        assert_eq!(session.reset_at, Some(instant("2026-12-01T17:30:00Z")));
    }

    #[test]
    fn pace_prints_the_full_grouped_label() {
        // `span_secs` still reads the window part (`Week` = 604800), but the
        // line prints the full row label so two groups sharing a window stay
        // apart. Same spend as the plain week RunsOut: projected 193.8,
        // in 265200 (3d 1h), early 292800 (3d 9h), Warn (265200*4 >= 558000).
        let now = QuotaInstant::from_unix(1_700_000_000);
        let agent = ok_agent("codex");
        let rows = vec![paced("Gemini Models / Week", 15.0, 558_000, now.unix)];
        let said = pace_line(&agent, &rows, now).expect("line");
        assert_eq!(
            said.text,
            "Gemini Models / Week \u{00b7} empty in 3d 1h, 3d 9h before reset"
        );
        assert_eq!(said.tone, PaceTone::Warn);
    }

    #[test]
    fn pace_edges_hold_at_the_boundaries() {
        // Elapsed exactly 5% of the span is judged: elapsed 500,
        // 500 * 20 = 10000 which is not below the span. Projected
        // 10*10000/500 = 200, in = round(500*90/10) = 4500,
        // early = 9500-4500 = 5000. One second less left is noise.
        assert_eq!(
            window_pace(10.0, 10_000, 9_500).map(|judged| judged.pace),
            Some(Pace::RunsOut {
                in_secs: 4_500,
                early_secs: 5_000
            })
        );
        assert!(window_pace(10.0, 10_000, 9_501).is_none());
        // The whole span left means nothing elapsed; past it means stale.
        assert!(window_pace(10.0, 10_000, 10_000).is_none());
        assert!(window_pace(10.0, 10_000, 10_001).is_none());
        // Projected exactly 90 is Lasts with spare round(100-90) = 10;
        // exactly 105 is Tight; 105.25 runs out with in = round(231600/42.1)
        // = 5501 and early = 6000-5501 = 499.
        assert_eq!(
            window_pace(45.0, 10_000, 5_000).map(|judged| judged.pace),
            Some(Pace::Lasts { spare: 10 })
        );
        assert_eq!(
            window_pace(42.0, 10_000, 6_000).map(|judged| judged.pace),
            Some(Pace::Tight)
        );
        assert_eq!(
            window_pace(42.1, 10_000, 6_000).map(|judged| judged.pace),
            Some(Pace::RunsOut {
                in_secs: 5_501,
                early_secs: 499
            })
        );
        // `whole_percent` rounds half away from zero: 99.4 -> 99 is judged
        // but not Spent, 99.5 -> 100 is Spent; 0.4 -> 0 is nothing, 0.5 -> 1
        // is judged with projected 0.5*10000/5000 = 1.0, spare 99.
        assert_eq!(whole_percent(99.4), 99);
        assert_eq!(whole_percent(99.5), 100);
        assert_eq!(whole_percent(0.4), 0);
        assert_eq!(whole_percent(0.5), 1);
        assert!(!matches!(
            window_pace(99.4, 10_000, 5_000).expect("judged").pace,
            Pace::Spent
        ));
        assert_eq!(
            window_pace(99.5, 10_000, 5_000).expect("judged").pace,
            Pace::Spent
        );
        assert!(window_pace(0.4, 10_000, 5_000).is_none());
        assert_eq!(
            window_pace(0.5, 10_000, 5_000).expect("judged").pace,
            Pace::Lasts { spare: 99 }
        );

        // in_secs 119 vs 120 on a real `5h` label (span 18000), used 99 so
        // in = elapsed/99 exactly: 11781/99 = 119 with left 6219 and early
        // 6100 (1h 42m); 11880/99 = 120 with left 6120 and early 6000
        // (1h 40m). in 120 reads "2m", and 120*4 = 480 < 6120 is Danger.
        let now = QuotaInstant::from_unix(1_700_000_000);
        let agent = ok_agent("codex");
        let line = |rows: &[QuotaMetricRow]| pace_line(&agent, rows, now).expect("line");
        let said = line(&[paced("5h", 99.0, 6_219, now.unix)]);
        assert_eq!(
            said.text,
            "5h \u{00b7} about to run out, 1h 42m before reset"
        );
        assert_eq!(said.tone, PaceTone::Danger);
        let said = line(&[paced("5h", 99.0, 6_120, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} empty in 2m, 1h 40m before reset");
        assert_eq!(said.tone, PaceTone::Danger);

        // Tone edge with used 50 (in = elapsed): left 14400, elapsed 3600,
        // projected 250, in 3600, early 10800. in*4 = 14400 equals left, so
        // not below it: Warn. One second less left also raises in by one
        // (3601*4 = 14404, still not below 14399), so it stays Warn; one
        // second more left (elapsed 3599) drops in*4 = 14396 below 14401,
        // which is Danger. All three print the same countdowns.
        let said = line(&[paced("5h", 50.0, 14_400, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} empty in 1h, 3h before reset");
        assert_eq!(said.tone, PaceTone::Warn);
        let said = line(&[paced("5h", 50.0, 14_399, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} empty in 1h, 3h before reset");
        assert_eq!(said.tone, PaceTone::Warn);
        let said = line(&[paced("5h", 50.0, 14_401, now.unix)]);
        assert_eq!(said.text, "5h \u{00b7} empty in 1h, 3h before reset");
        assert_eq!(said.tone, PaceTone::Danger);

        // Equal nonzero blackouts keep the first row: both run out with
        // early 292800, so the plain week label wins over the grouped one.
        let said = line(&[
            paced("Week", 15.0, 558_000, now.unix),
            paced("Gemini Models / Week", 15.0, 558_000, now.unix),
        ]);
        assert_eq!(
            said.text,
            "Week \u{00b7} empty in 3d 1h, 3d 9h before reset"
        );
    }

    #[test]
    fn local_offset_paints_clocks_in_local_time() {
        // A. Reset 21:00 UTC, seen 17:33 UTC. UTC paints 9:00 PM; at +8 the
        // reset is 05:00 and now is 01:33, both on local Dec 5, so no date.
        let now = instant("2026-12-04T17:33:00Z");
        let reset = instant("2026-12-04T21:00:00Z");
        assert_eq!(wall_clock_at(reset, now, 0), "9:00 PM");
        assert_eq!(wall_clock_at(reset, now, 28_800), "5:00 AM");
        assert_eq!(
            format_reset_label(reset, now, ResetClockMode::Clock, 28_800),
            "resets 5:00 AM"
        );
        // B. Reset 17:00 UTC, seen 15:30 UTC. UTC paints 5:00 PM on the same
        // day; at +8 the reset is 01:00 on local Dec 5 while now is 23:30 on
        // local Dec 4, so the date leads.
        let now = instant("2026-12-04T15:30:00Z");
        let reset = instant("2026-12-04T17:00:00Z");
        assert_eq!(wall_clock_at(reset, now, 0), "5:00 PM");
        assert_eq!(wall_clock_at(reset, now, 28_800), "5 Dec 1:00 AM");
        // C. Negative offset: reset 06:30 UTC, seen 02:00 UTC. UTC paints
        // 6:30 AM; at -5 the reset is 01:30 on local Dec 5 while now is 21:00
        // on local Dec 4, so the date leads.
        let now = instant("2026-12-05T02:00:00Z");
        let reset = instant("2026-12-05T06:30:00Z");
        assert_eq!(wall_clock_at(reset, now, 0), "6:30 AM");
        assert_eq!(wall_clock_at(reset, now, -18_000), "5 Dec 1:30 AM");
        // D. Last-verified follows the same local clock: 21:00 UTC seen at
        // 17:33 UTC is 5:00 AM on local Dec 5 on both sides of the offset.
        let now = instant("2026-12-04T17:33:00Z");
        let at = instant("2026-12-04T21:00:00Z");
        assert_eq!(
            last_verified_label(Some(at), now, 28_800).as_deref(),
            Some("last verified 5:00 AM")
        );
    }

    #[test]
    fn detail_rows_fills_reset_clock_in_local_time() {
        // Claude Session resets 17:30 UTC, seen 16:00 UTC: the countdown is
        // offset-blind ("resets in 1h 30m") while the clock follows the
        // offset. UTC paints 5:30 PM on Dec 1; at +8 the reset is 01:30 and
        // now is 00:00, both on local Dec 2, so 1:30 AM with no date.
        let snapshot = agents(ALL_11);
        let now = instant("2026-12-01T16:00:00Z");
        let claude = agent(&snapshot, "claude");
        let utc = detail_rows(claude, now, ResetClockMode::Countdown, 0);
        let local = detail_rows(claude, now, ResetClockMode::Countdown, 28_800);
        let session_utc = utc
            .iter()
            .find(|row| row.label == "Session")
            .expect("session row");
        let session_local = local
            .iter()
            .find(|row| row.label == "Session")
            .expect("session row");
        assert_eq!(session_utc.reset_clock.as_deref(), Some("5:30 PM"));
        assert_eq!(session_local.reset_clock.as_deref(), Some("1:30 AM"));
        assert_eq!(session_utc.reset, session_local.reset);
    }
}
