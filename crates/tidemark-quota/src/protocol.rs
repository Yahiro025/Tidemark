//! The v1 quota-service protocol (`quota/service_protocol.go`,
//! `quota/service.go`).
//!
//! One compact JSON object per line. The parent sends `hello`, `refresh`,
//! `agents` or `shutdown`; the child answers `ready`, `snapshot`, `bye` or
//! `error`. The encoder is hand-written to match Go's `encoding/json`: struct
//! field order, `omitzero` times as RFC3339Nano UTC, `omitempty` slices, and
//! Go's number and string escaping. That makes a replayed Go transcript
//! byte-for-byte reproducible.

use std::io::{self, BufRead, BufReader, Write};
use std::sync::{Arc, Mutex, Weak};

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::model::{
    Detail, Group, ResetCreditGrant, ResetCreditKind, ResetCreditStatus, ResetCredits, State,
    Window,
};
use crate::roster::{self, display_name, CLAUDE, ITEM_ALL};
use crate::schedule::{Poller, Visibility};
use crate::time_parse::format_rfc3339_nano;

pub const SERVICE_VERSION: i32 = 1;

/// One parent line.
#[derive(Clone, Debug, Default)]
pub struct ServiceRequest {
    pub v: i64,
    pub op: String,
    pub id: String,
    pub hidden: Vec<String>,
}

#[derive(Deserialize)]
struct WireRequest {
    #[serde(default)]
    v: i64,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    hidden: Option<Vec<String>>,
}

/// Read one parent line. A wrong version, an unknown op, or a refresh id that
/// is neither `"all"` nor an agent is an error; the session turns it into an
/// `error` event and keeps running.
pub fn decode_request(line: &[u8]) -> Result<ServiceRequest, String> {
    let wire: WireRequest = serde_json::from_slice(line).map_err(|e| e.to_string())?;
    let request = ServiceRequest {
        v: wire.v,
        op: wire.op.unwrap_or_default(),
        id: wire.id.unwrap_or_default(),
        hidden: wire.hidden.unwrap_or_default(),
    };
    if request.v != i64::from(SERVICE_VERSION) {
        return Err(format!(
            "service protocol: unsupported version {}",
            request.v
        ));
    }
    match request.op.as_str() {
        "hello" | "shutdown" | "agents" => {}
        "refresh" => {
            if request.id.is_empty() {
                return Err("service protocol: refresh needs an agent id or \"all\"".to_string());
            }
            if request.id != "all" && !roster::is_known(&request.id) {
                return Err(format!(
                    "service protocol: refresh of unknown agent {}",
                    go_quote(&request.id)
                ));
            }
        }
        other => {
            return Err(format!("service protocol: unknown op {}", go_quote(other)));
        }
    }
    Ok(request)
}

/// One child line as a parent sees it. The parity tests decode a captured Go
/// snapshot with it, so the fixture is checked against the same types the
/// service emits, not a second hand-written schema.
pub fn decode_event(line: &str) -> Option<ServiceEvent> {
    let wire: WireEvent = serde_json::from_str(line.trim()).ok()?;
    if wire.op.is_empty() {
        return None;
    }
    Some(ServiceEvent {
        v: wire.v,
        op: wire.op,
        message: wire.message.unwrap_or_default(),
        agents: wire.agents.unwrap_or_default(),
        readings: wire
            .readings
            .unwrap_or_default()
            .into_iter()
            .map(ServiceAgent::from)
            .collect(),
    })
}

/// The wire's RFC3339Nano text for one instant, for a parent converting a
/// snapshot into its own model without depending on `chrono` itself.
pub fn time_text(at: DateTime<Utc>) -> String {
    format_rfc3339_nano(at)
}

#[derive(Deserialize)]
struct WireEvent {
    #[serde(default)]
    v: i32,
    #[serde(default)]
    op: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    agents: Option<Vec<String>>,
    #[serde(default)]
    readings: Option<Vec<WireAgent>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireAgent {
    id: String,
    state: String,
    busy: bool,
    used: Option<f64>,
    detail: String,
    err: String,
    help: String,
    plan: String,
    summary: String,
    reset_label: String,
    #[serde(rename = "reset5h")]
    reset_5h: Option<DateTime<Utc>>,
    observed_at: Option<DateTime<Utc>>,
    last_good_at: Option<DateTime<Utc>>,
    windows: Vec<WireWindow>,
    groups: Vec<WireGroup>,
    details: Vec<WireDetail>,
    reset_credits: Option<WireResetCredits>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct WireWindow {
    label: String,
    used: f64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct WireGroup {
    name: String,
    windows: Vec<WireWindow>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireDetail {
    label: String,
    value: String,
    reset_at: Option<DateTime<Utc>>,
    reset_text: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireResetCredits {
    status: String,
    reason: String,
    observed_at: Option<DateTime<Utc>>,
    grants: Vec<WireGrant>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireGrant {
    kind: String,
    count: i64,
    expires_at: Option<DateTime<Utc>>,
}

fn state_of(name: &str) -> State {
    match name {
        "ok" => State::Ok,
        "stale" => State::Stale,
        "failed" => State::Failed,
        _ => State::Waiting,
    }
}

fn reset_status_of(name: &str) -> ResetCreditStatus {
    match name {
        "available" => ResetCreditStatus::Available,
        "stale" => ResetCreditStatus::Stale,
        "unsupported" => ResetCreditStatus::Unsupported,
        _ => ResetCreditStatus::Unavailable,
    }
}

fn reset_kind_of(name: &str) -> ResetCreditKind {
    match name {
        "session" => ResetCreditKind::Session,
        "weekly" => ResetCreditKind::Weekly,
        "fable" => ResetCreditKind::Fable,
        "full" => ResetCreditKind::Full,
        _ => ResetCreditKind::Unknown,
    }
}

impl From<WireWindow> for Window {
    fn from(wire: WireWindow) -> Self {
        Window {
            label: wire.label,
            used: wire.used,
        }
    }
}

impl From<WireGroup> for Group {
    fn from(wire: WireGroup) -> Self {
        Group {
            name: wire.name,
            windows: wire.windows.into_iter().map(Window::from).collect(),
        }
    }
}

impl From<WireDetail> for Detail {
    fn from(wire: WireDetail) -> Self {
        Detail {
            label: wire.label,
            value: wire.value,
            reset_at: wire.reset_at,
            reset_text: wire.reset_text,
        }
    }
}

impl From<WireGrant> for ResetCreditGrant {
    fn from(wire: WireGrant) -> Self {
        ResetCreditGrant {
            kind: reset_kind_of(&wire.kind),
            count: wire.count,
            expires_at: wire.expires_at,
        }
    }
}

impl From<WireResetCredits> for ResetCredits {
    fn from(wire: WireResetCredits) -> Self {
        ResetCredits {
            status: reset_status_of(&wire.status),
            reason: wire.reason,
            observed_at: wire.observed_at,
            grants: wire
                .grants
                .into_iter()
                .map(ResetCreditGrant::from)
                .collect(),
        }
    }
}

impl From<WireAgent> for ServiceAgent {
    fn from(wire: WireAgent) -> Self {
        ServiceAgent {
            id: wire.id,
            state: state_of(&wire.state),
            busy: wire.busy,
            used: wire.used,
            detail: wire.detail,
            err: wire.err,
            help: wire.help,
            plan: wire.plan,
            summary: wire.summary,
            reset_label: wire.reset_label,
            reset5h: wire.reset_5h,
            observed_at: wire.observed_at,
            last_good_at: wire.last_good_at,
            windows: wire.windows.into_iter().map(Window::from).collect(),
            groups: wire.groups.into_iter().map(Group::from).collect(),
            details: wire.details.into_iter().map(Detail::from).collect(),
            reset_credits: wire.reset_credits.map(ResetCredits::from),
        }
    }
}

/// One agent inside a snapshot event.
#[derive(Clone, Debug, Default)]
pub struct ServiceAgent {
    pub id: String,
    pub state: State,
    pub busy: bool,
    pub used: Option<f64>,
    pub detail: String,
    pub err: String,
    pub help: String,
    pub plan: String,
    pub summary: String,
    pub reset_label: String,
    pub reset5h: Option<DateTime<Utc>>,
    pub observed_at: Option<DateTime<Utc>>,
    pub last_good_at: Option<DateTime<Utc>>,
    pub windows: Vec<Window>,
    pub groups: Vec<Group>,
    pub details: Vec<Detail>,
    pub reset_credits: Option<ResetCredits>,
}

/// One child line.
#[derive(Clone, Debug, Default)]
pub struct ServiceEvent {
    pub v: i32,
    pub op: String,
    pub message: String,
    pub agents: Vec<String>,
    pub readings: Vec<ServiceAgent>,
}

impl ServiceEvent {
    pub fn ready() -> Self {
        ServiceEvent {
            v: SERVICE_VERSION,
            op: "ready".to_string(),
            message: String::new(),
            agents: ITEM_ALL.iter().map(|id| (*id).to_string()).collect(),
            readings: Vec::new(),
        }
    }

    pub fn snapshot(readings: Vec<ServiceAgent>) -> Self {
        ServiceEvent {
            v: SERVICE_VERSION,
            op: "snapshot".to_string(),
            message: String::new(),
            agents: Vec::new(),
            readings,
        }
    }

    pub fn bye() -> Self {
        ServiceEvent {
            v: SERVICE_VERSION,
            op: "bye".to_string(),
            message: String::new(),
            agents: Vec::new(),
            readings: Vec::new(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        ServiceEvent {
            v: SERVICE_VERSION,
            op: "error".to_string(),
            message: message.into(),
            agents: Vec::new(),
            readings: Vec::new(),
        }
    }

    /// Compact JSON, without the newline the writer owns.
    pub fn encode(&self) -> String {
        let mut out = String::with_capacity(256);
        out.push('{');
        out.push_str("\"v\":");
        out.push_str(&self.v.to_string());
        out.push_str(",\"op\":");
        write_json_string(&self.op, &mut out);
        if !self.message.is_empty() {
            out.push_str(",\"message\":");
            write_json_string(&self.message, &mut out);
        }
        if !self.agents.is_empty() {
            out.push_str(",\"agents\":[");
            for (i, agent) in self.agents.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_string(agent, &mut out);
            }
            out.push(']');
        }
        // No omitempty: a snapshot with every agent hidden still sends `[]`, or
        // the parent keeps the last snapshot on screen.
        out.push_str(",\"readings\":[");
        for (i, agent) in self.readings.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            agent.write(&mut out);
        }
        out.push(']');
        out.push('}');
        out
    }
}

impl ServiceAgent {
    fn write(&self, out: &mut String) {
        out.push_str("{\"id\":");
        write_json_string(&self.id, out);
        out.push_str(",\"state\":");
        write_json_string(self.state.as_str(), out);
        out.push_str(",\"busy\":");
        out.push_str(if self.busy { "true" } else { "false" });
        if let Some(used) = self.used {
            out.push_str(",\"used\":");
            write_json_float(used, out);
        }
        if !self.detail.is_empty() {
            out.push_str(",\"detail\":");
            write_json_string(&self.detail, out);
        }
        if !self.err.is_empty() {
            out.push_str(",\"err\":");
            write_json_string(&self.err, out);
        }
        if !self.help.is_empty() {
            out.push_str(",\"help\":");
            write_json_string(&self.help, out);
        }
        if !self.plan.is_empty() {
            out.push_str(",\"plan\":");
            write_json_string(&self.plan, out);
        }
        if !self.summary.is_empty() {
            out.push_str(",\"summary\":");
            write_json_string(&self.summary, out);
        }
        if !self.reset_label.is_empty() {
            out.push_str(",\"resetLabel\":");
            write_json_string(&self.reset_label, out);
        }
        if let Some(t) = self.reset5h {
            out.push_str(",\"reset5h\":");
            write_json_time(t, out);
        }
        if let Some(t) = self.observed_at {
            out.push_str(",\"observedAt\":");
            write_json_time(t, out);
        }
        if let Some(t) = self.last_good_at {
            out.push_str(",\"lastGoodAt\":");
            write_json_time(t, out);
        }
        if !self.windows.is_empty() {
            out.push_str(",\"windows\":[");
            for (i, window) in self.windows.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"label\":");
                write_json_string(&window.label, out);
                out.push_str(",\"used\":");
                write_json_float(window.used, out);
                out.push('}');
            }
            out.push(']');
        }
        if !self.groups.is_empty() {
            out.push_str(",\"groups\":[");
            for (i, group) in self.groups.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"name\":");
                write_json_string(&group.name, out);
                // No omitempty: a group without windows sends `[]`, not null.
                out.push_str(",\"windows\":[");
                for (j, window) in group.windows.iter().enumerate() {
                    if j > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"label\":");
                    write_json_string(&window.label, out);
                    out.push_str(",\"used\":");
                    write_json_float(window.used, out);
                    out.push('}');
                }
                out.push_str("]}");
            }
            out.push(']');
        }
        if !self.details.is_empty() {
            out.push_str(",\"details\":[");
            for (i, detail) in self.details.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"label\":");
                write_json_string(&detail.label, out);
                out.push_str(",\"value\":");
                write_json_string(&detail.value, out);
                if let Some(t) = detail.reset_at {
                    out.push_str(",\"resetAt\":");
                    write_json_time(t, out);
                }
                if !detail.reset_text.is_empty() {
                    out.push_str(",\"resetText\":");
                    write_json_string(&detail.reset_text, out);
                }
                out.push('}');
            }
            out.push(']');
        }
        if let Some(credits) = &self.reset_credits {
            out.push_str(",\"resetCredits\":{\"status\":");
            write_json_string(credits.status.as_str(), out);
            if !credits.reason.is_empty() {
                out.push_str(",\"reason\":");
                write_json_string(&credits.reason, out);
            }
            if let Some(t) = credits.observed_at {
                out.push_str(",\"observedAt\":");
                write_json_time(t, out);
            }
            if !credits.grants.is_empty() {
                out.push_str(",\"grants\":[");
                for (i, grant) in credits.grants.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    grant.write(out);
                }
                out.push(']');
            }
            out.push('}');
        }
        out.push('}');
    }
}

impl ResetCreditGrant {
    fn write(&self, out: &mut String) {
        out.push_str("{\"kind\":");
        write_json_string(self.kind.as_str(), out);
        out.push_str(",\"count\":");
        out.push_str(&self.count.to_string());
        if let Some(t) = self.expires_at {
            out.push_str(",\"expiresAt\":");
            write_json_time(t, out);
        }
        out.push('}');
    }
}

/// One session: a poller plus the writer `serve` installs.
pub struct Service {
    poller: Arc<Poller>,
    visible: Visibility,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
}

impl Service {
    pub fn new(poller: Arc<Poller>) -> Arc<Self> {
        Self::with_visibility(poller, Visibility::new())
    }

    /// Share the parent's visibility set with the poller's `is_on`, so an
    /// `agents` line filters snapshots and stops the reads themselves.
    pub fn with_visibility(poller: Arc<Poller>, visible: Visibility) -> Arc<Self> {
        let service = Arc::new(Service {
            poller,
            visible,
            writer: Mutex::new(None),
        });
        let weak: Weak<Service> = Arc::downgrade(&service);
        service.poller.set_changed(move || {
            if let Some(service) = weak.upgrade() {
                service.on_changed();
            }
        });
        service
    }

    /// Answer one parent line with its reply events; `done` means shutdown.
    /// Decode failures answer an error and keep the session running.
    pub fn handle(&self, line: &str) -> (Vec<ServiceEvent>, bool) {
        if line.trim().is_empty() {
            return (Vec::new(), false);
        }
        let request = match decode_request(line.as_bytes()) {
            Ok(request) => request,
            Err(error) => return (vec![ServiceEvent::error(error)], false),
        };
        let mut events = Vec::new();
        match request.op.as_str() {
            "hello" => {
                // Install startup visibility before any reader can start.
                self.visible.set_hidden(&request.hidden);
                events.push(ServiceEvent::ready());
                events.push(ServiceEvent::snapshot(self.snapshot_readings()));
                // Captured first so an instant read cannot turn the hello
                // snapshot ok before the parent ever saw it waiting.
                self.poller.refresh(true);
            }
            "refresh" => {
                if request.id == "all" {
                    self.poller.refresh(true);
                } else {
                    self.poller.refresh_one(&request.id);
                }
            }
            "agents" => {
                self.visible.set_hidden(&request.hidden);
                events.push(ServiceEvent::snapshot(self.snapshot_readings()));
                // Not forced: pruning drops a hidden agent's reading and
                // schedule, so it is due as soon as it returns.
                self.poller.refresh(false);
            }
            "shutdown" => return (vec![ServiceEvent::bye()], true),
            _ => unreachable!("decode_request validates the op"),
        }
        (events, false)
    }

    /// One snapshot event holding every visible agent, in `ITEM_ALL` order.
    pub fn snapshot(&self) -> ServiceEvent {
        ServiceEvent::snapshot(self.snapshot_readings())
    }

    fn snapshot_readings(&self) -> Vec<ServiceAgent> {
        ITEM_ALL
            .iter()
            .filter(|id| self.visible.on(id))
            .map(|id| self.agent(id))
            .collect()
    }

    fn agent(&self, id: &str) -> ServiceAgent {
        let (state, reading, err, _) = self.poller.display(id);
        let mut agent = ServiceAgent {
            id: id.to_string(),
            state,
            busy: self.poller.busy(id),
            used: reading.used,
            detail: reading.detail,
            err,
            help: String::new(),
            plan: reading.plan,
            summary: reading.summary,
            reset_label: reading.reset_label,
            reset5h: reading.reset5h,
            observed_at: reading.observed_at,
            last_good_at: self.poller.last_good_at(id).map(|(_, at)| at),
            windows: reading.windows,
            groups: reading.groups,
            details: reading.details,
            reset_credits: reading.reset_credits,
        };
        if state == State::Stale && id == CLAUDE {
            agent.reset_credits = Some(ResetCredits::unavailable());
        }
        // A failure (or a stale reading's latest error) carries the same
        // recovery hint the standalone shows.
        if matches!(state, State::Failed | State::Stale) {
            agent.help = recovery_hint(id, &agent.err);
        }
        if state == State::Stale && id == CLAUDE {
            agent
                .details
                .retain(|detail| detail.label != "Banked resets");
        }
        agent
    }

    /// The poller's changed callback: one fresh snapshot on the pipe.
    pub fn on_changed(&self) {
        let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_mut() {
            let line = self.snapshot().encode();
            let _ = writer.write_all(line.as_bytes());
            let _ = writer.write_all(b"\n");
            let _ = writer.flush();
        }
    }

    /// Install `writer`, then answer each line. Returns after shutdown or when
    /// the parent's input ends.
    pub fn serve(
        self: &Arc<Self>,
        reader: impl io::Read,
        writer: impl Write + Send + 'static,
    ) -> io::Result<()> {
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(writer));
        let result = self.serve_lines(BufReader::new(reader));
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
        result
    }

    fn serve_lines(&self, mut reader: BufReader<impl io::Read>) -> io::Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = reader.read_line(&mut line)?;
            if read == 0 {
                return Ok(());
            }
            let text = line.trim_end_matches(['\n', '\r']);
            let (events, done) = self.handle(text);
            {
                let mut guard = self.writer.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(writer) = guard.as_mut() {
                    for event in &events {
                        let encoded = event.encode();
                        writer.write_all(encoded.as_bytes())?;
                        writer.write_all(b"\n")?;
                    }
                    writer.flush()?;
                }
            }
            if done {
                return Ok(());
            }
        }
    }
}

/// `quota.RecoveryHint`: the one-line fix under a failed reading.
pub fn recovery_hint(id: &str, reason: &str) -> String {
    let lower = reason.to_lowercase();
    if lower.contains("sign") || lower.contains("login") || lower.contains("auth") {
        let mut tool = display_name(id).to_string();
        match id {
            roster::COPILOT => return "Run gh auth login, then choose Refresh.".to_string(),
            roster::KIRO => return "Run kiro-cli login, then choose Refresh.".to_string(),
            CLAUDE => tool = "Claude Code".to_string(),
            roster::ANTIGRAVITY => tool = "agy".to_string(),
            _ => {}
        }
        return format!("Open {tool} to renew its sign-in, then choose Refresh.");
    }
    format!(
        "Check {} and its connection, then choose Refresh. Usage checks retry automatically.",
        display_name(id)
    )
}

/// Go's `%q` for the ASCII ids and ops this protocol carries.
fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    write_json_string(s, &mut out);
    out
}

/// Go's `encoding/json` string escaping, including the HTML-safe set.
pub fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Go's `encoding/json` float encoding: shortest round-trip digits, plain
/// notation from 1e-6 up to (not including) 1e21, else `d.dddde±XX`.
pub fn write_json_float(value: f64, out: &mut String) {
    if !value.is_finite() {
        // Go's json.Marshal returns an error here; a protocol field never holds
        // a non-finite percentage.
        out.push_str("null");
        return;
    }
    if value == 0.0 {
        out.push_str(if value.is_sign_negative() { "-0" } else { "0" });
        return;
    }
    let abs = value.abs();
    let sci = format!("{abs:e}");
    let (mant, exp_text) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exp: i32 = exp_text.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut text = String::new();
    if value < 0.0 {
        text.push('-');
    }
    if !(1e-6..1e21).contains(&abs) {
        text.push_str(&digits[..1]);
        if digits.len() > 1 {
            text.push('.');
            text.push_str(&digits[1..]);
        }
        let sign = if exp < 0 { '-' } else { '+' };
        let magnitude = exp.unsigned_abs();
        // Go cleans `e-09` to `e-9`; positive exponents keep two digits.
        if exp < 0 && magnitude < 10 {
            text.push_str(&format!("e{sign}{magnitude}"));
        } else {
            text.push_str(&format!("e{sign}{magnitude:02}"));
        }
    } else if exp >= 0 {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            text.push_str(&digits);
            for _ in 0..(int_len - digits.len()) {
                text.push('0');
            }
        } else {
            text.push_str(&digits[..int_len]);
            text.push('.');
            text.push_str(&digits[int_len..]);
        }
    } else {
        text.push_str("0.");
        for _ in 0..(-exp - 1) {
            text.push('0');
        }
        text.push_str(&digits);
    }
    out.push_str(&text);
}

/// Go's `time.Time` JSON: RFC3339Nano in UTC.
pub fn write_json_time(t: DateTime<Utc>, out: &mut String) {
    out.push('"');
    out.push_str(&format_rfc3339_nano(t));
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Reading;
    use crate::schedule::visibility_on;
    use chrono::TimeZone;

    fn service() -> Arc<Service> {
        let visible = Visibility::new();
        let poller = Poller::new(
            |id| Reading::new(12.0, format!("{id} detail")),
            visibility_on(&visible),
            || {},
        );
        Service::with_visibility(poller, visible)
    }

    #[test]
    fn protocol_round_trip_v1() {
        let service = service();
        // hello installs the hidden set before any read starts.
        let (events, done) =
            service.handle(r#"{"v":1,"op":"hello","hidden":["claude","opendesign"]}"#);
        assert!(!done);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].op, "ready");
        assert_eq!(events[0].agents.len(), 11);
        assert_eq!(events[1].op, "snapshot");
        assert_eq!(events[1].readings.len(), 9);
        assert!(events[1]
            .readings
            .iter()
            .all(|a| a.id != "claude" && a.id != "opendesign"));
        assert!(events[1].readings.iter().all(|a| a.state == State::Waiting));

        // The hidden set filters the snapshot; all hidden is an empty array.
        let (events, _) = service.handle(r#"{"v":1,"op":"agents","hidden":["claude","kiro","codex","opendesign","copilot","devin","antigravity","grokbot","commandcode","qoder","opencode"]}"#);
        assert_eq!(events.len(), 1);
        assert!(events[0].readings.is_empty());
        let encoded = events[0].encode();
        assert!(encoded.contains(r#""readings":[]"#), "{encoded}");
        assert!(!encoded.contains("\"agents\""), "{encoded}");

        // refresh all and one, shutdown.
        assert!(service
            .handle(r#"{"v":1,"op":"refresh","id":"all"}"#)
            .0
            .is_empty());
        assert!(service
            .handle(r#"{"v":1,"op":"refresh","id":"devin"}"#)
            .0
            .is_empty());
        let (events, done) = service.handle(r#"{"v":1,"op":"shutdown"}"#);
        assert!(done);
        assert_eq!(events[0].op, "bye");

        // Every semantic error becomes an error event with the Go wording.
        for (line, want) in [
            (
                r#"{"v":2,"op":"hello"}"#,
                "service protocol: unsupported version 2",
            ),
            (
                r#"{"v":1,"op":"poke"}"#,
                "service protocol: unknown op \"poke\"",
            ),
            (
                r#"{"v":1,"op":"refresh"}"#,
                "service protocol: refresh needs an agent id or \"all\"",
            ),
            (
                r#"{"v":1,"op":"refresh","id":"nope"}"#,
                "service protocol: refresh of unknown agent \"nope\"",
            ),
        ] {
            let (events, done) = service.handle(line);
            assert!(!done);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].op, "error");
            assert_eq!(events[0].message, want);
        }
        assert!(service.handle("   ").0.is_empty());
    }

    #[test]
    fn snapshot_omits_zero_times_and_keeps_zero_used() {
        let event = ServiceEvent::snapshot(vec![ServiceAgent {
            id: "claude".into(),
            state: State::Ok,
            busy: false,
            used: Some(0.0),
            reset5h: Some(Utc.with_ymd_and_hms(2026, 10, 22, 12, 0, 0).unwrap()),
            ..ServiceAgent::default()
        }]);
        let encoded = event.encode();
        assert!(encoded.contains(r#""used":0"#), "{encoded}");
        assert!(!encoded.contains("observedAt"), "{encoded}");
        assert!(!encoded.contains('\n'), "{encoded}");
        assert!(
            encoded.contains(r#""reset5h":"2026-10-22T12:00:00Z""#),
            "{encoded}"
        );
    }

    #[test]
    fn reset_credits_wire_contract() {
        let expires = Utc.with_ymd_and_hms(2026, 10, 23, 0, 0, 0).unwrap();
        let event = ServiceEvent::snapshot(vec![ServiceAgent {
            id: "claude".into(),
            reset_credits: Some(ResetCredits {
                status: crate::model::ResetCreditStatus::Available,
                reason: String::new(),
                observed_at: None,
                grants: vec![ResetCreditGrant {
                    kind: crate::model::ResetCreditKind::Weekly,
                    count: 2,
                    expires_at: Some(expires),
                }],
            }),
            ..ServiceAgent::default()
        }]);
        let encoded = event.encode();
        assert!(
            encoded.contains(
                r#""resetCredits":{"status":"available","grants":[{"kind":"weekly","count":2,"expiresAt":"2026-10-23T00:00:00Z"}]}"#
            ),
            "{encoded}"
        );
    }

    #[test]
    fn failed_reading_carries_reason_and_help() {
        let visible = Visibility::new();
        let poller = Poller::new(
            |_| Reading::fail("Sign-in expired."),
            visibility_on(&visible),
            || {},
        );
        let service = Service::with_visibility(poller, visible);
        service
            .poller
            .seed("devin", Reading::fail("Sign-in expired."), Utc::now());
        let agent = service.agent("devin");
        assert_eq!(agent.state, State::Failed);
        assert_eq!(agent.err, "Sign-in expired.");
        assert_eq!(
            agent.help,
            "Open Devin to renew its sign-in, then choose Refresh."
        );
    }

    #[test]
    fn stale_claude_does_not_expose_account_scoped_credits() {
        let visible = Visibility::new();
        let poller = Poller::new(|_| Reading::fail("offline"), visibility_on(&visible), || {});
        let service = Service::with_visibility(poller, visible);
        let now = Utc.with_ymd_and_hms(2026, 11, 16, 12, 0, 0).unwrap();
        let mut good = Reading::new(10.0, "10% used");
        good.details = vec![
            Detail {
                label: "5h".into(),
                value: "10% used".into(),
                ..Detail::default()
            },
            Detail {
                label: "Banked resets".into(),
                value: "1 available".into(),
                ..Detail::default()
            },
        ];
        good.reset_credits = Some(ResetCredits {
            status: crate::model::ResetCreditStatus::Available,
            reason: String::new(),
            observed_at: None,
            grants: vec![ResetCreditGrant {
                kind: crate::model::ResetCreditKind::Weekly,
                count: 1,
                expires_at: None,
            }],
        });
        service.poller.seed("claude", good, now);
        service.poller.seed(
            "claude",
            Reading::fail("offline"),
            now + chrono::Duration::minutes(1),
        );
        let agent = service.agent("claude");
        assert_eq!(agent.state, State::Stale);
        assert_eq!(
            agent.reset_credits.as_ref().map(|c| c.status),
            Some(crate::model::ResetCreditStatus::Unavailable)
        );
        assert!(agent.details.iter().all(|d| d.label != "Banked resets"));
    }

    #[test]
    fn go_float_encoding() {
        let mut out = String::new();
        for (value, want) in [
            (0.0, "0"),
            (-0.0, "-0"),
            (12.0, "12"),
            (33.333333333333336, "33.333333333333336"),
            (99.00594805775575, "99.00594805775575"),
            (1e-7, "1e-7"),
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
        ] {
            out.clear();
            write_json_float(value, &mut out);
            assert_eq!(out, want, "{value}");
        }
        let parsed: f64 = serde_json::from_str("99.00594805775575").unwrap();
        assert_eq!(parsed.to_bits(), 99.00594805775575_f64.to_bits());
        out.clear();
        write_json_float(parsed, &mut out);
        assert_eq!(out, "99.00594805775575");
    }

    #[test]
    fn go_string_encoding_escapes_the_html_set() {
        let mut out = String::new();
        write_json_string("a\"b\\c/d&e'f+g<h>i`j\n\t\u{1}é", &mut out);
        assert_eq!(out, r#""a\"b\\c/d\u0026e'f+g\u003ch\u003ei`j\n\t\u0001é""#);
    }

    #[test]
    fn decodes_the_captured_go_snapshot() {
        let line = include_str!("../tests/fixtures/parity/go-snapshot.jsonl");
        let event = decode_event(line).expect("the Go snapshot decodes");
        assert_eq!(event.op, "snapshot");
        assert_eq!(event.readings.len(), ITEM_ALL.len());
        let ids: Vec<&str> = event
            .readings
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(ids, ITEM_ALL);

        let claude = event
            .readings
            .iter()
            .find(|agent| agent.id == CLAUDE)
            .expect("claude");
        assert_eq!(claude.state, State::Ok);
        assert_eq!(claude.used, Some(22.0));
        assert_eq!(claude.plan, "Pro");
        assert_eq!(claude.windows.len(), 2);
        let credits = claude.reset_credits.as_ref().expect("reset credits");
        assert_eq!(credits.status, ResetCreditStatus::Unavailable);
        assert!(credits.reason.contains("Sign in"));

        let codex = event
            .readings
            .iter()
            .find(|agent| agent.id == roster::CODEX)
            .expect("codex");
        assert_eq!(
            codex.reset5h,
            Some(Utc.with_ymd_and_hms(2026, 12, 1, 9, 44, 33).unwrap())
        );
        assert_eq!(codex.details.len(), 3);
        let credits = codex.reset_credits.as_ref().expect("banked resets");
        assert_eq!(credits.status, ResetCreditStatus::Available);
        assert_eq!(credits.grants.len(), 1);
        assert_eq!(credits.grants[0].kind, ResetCreditKind::Unknown);
        assert_eq!(credits.grants[0].count, 2);

        let kiro = event
            .readings
            .iter()
            .find(|agent| agent.id == roster::KIRO)
            .expect("kiro");
        assert_eq!(kiro.state, State::Failed);
        assert!(kiro.help.contains("Kiro"));

        // A blank or non-JSON line is noise, not an event.
        assert!(decode_event("  ").is_none());
        assert!(decode_event("not json").is_none());
    }
}
