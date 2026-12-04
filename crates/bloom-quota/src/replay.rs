//! Captured Go readings, replayed for P10 parity proof.
//!
//! The fixture is one JSON document:
//!
//! ```json
//! {
//!   "printExitCode": 0,
//!   "print": [{"id":"claude","used":12,"detail":"..."}],
//!   "agents": [{"id":"claude","state":"ok","used":12,"detail":"...", ...}]
//! }
//! ```
//!
//! `print` rows are what the Go `--print` run wrote. `agents` are the readings
//! from a captured Go `--quota-service` snapshot, in protocol shape, so a replay
//! seeds the poller and the encoder must reproduce the same fields.

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::model::{
    Detail, Group, Reading, ResetCreditGrant, ResetCreditKind, ResetCreditStatus, ResetCredits,
    State, Window,
};
use crate::schedule::Poller;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayFixture {
    #[serde(default)]
    pub print: Vec<ReplayPrintRow>,
    #[serde(default)]
    pub print_exit_code: Option<i32>,
    #[serde(default)]
    pub agents: Vec<ReplayAgent>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayPrintRow {
    pub id: String,
    #[serde(default)]
    pub used: Option<f64>,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayAgent {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub used: Option<f64>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub err: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub reset_label: String,
    #[serde(default)]
    pub reset5h: Option<DateTime<Utc>>,
    #[serde(default)]
    pub observed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_good_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub windows: Vec<ReplayWindow>,
    #[serde(default)]
    pub groups: Vec<ReplayGroup>,
    #[serde(default)]
    pub details: Vec<ReplayDetail>,
    #[serde(default)]
    pub reset_credits: Option<ReplayResetCredits>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayWindow {
    pub label: String,
    #[serde(default)]
    pub used: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGroup {
    pub name: String,
    #[serde(default)]
    pub windows: Vec<ReplayWindow>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayDetail {
    pub label: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub reset_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub reset_text: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayResetCredits {
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub observed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub grants: Vec<ReplayGrant>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayGrant {
    pub kind: String,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

impl ReplayFixture {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = crate::core_io::read_text_file(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The reading for one agent, as the captured snapshot showed it.
    pub fn reading(&self, id: &str) -> Option<Reading> {
        self.agents
            .iter()
            .find(|agent| agent.id == id)
            .map(ReplayAgent::reading)
    }

    /// Seed every captured agent. Reads are frozen by the caller, so the next
    /// slot only keeps `refresh(false)` quiet.
    pub fn seed(&self, poller: &Arc<Poller>) {
        for agent in &self.agents {
            let reading = agent.reading();
            let at = agent
                .last_good_at
                .or(agent.observed_at)
                .unwrap_or_else(Utc::now);
            match agent.state.as_str() {
                "ok" => poller.seed(&agent.id, reading, at),
                "failed" => poller.seed(&agent.id, Reading::fail(&agent.err), at),
                "stale" => {
                    poller.seed(&agent.id, reading, at);
                    poller.seed(
                        &agent.id,
                        Reading::fail(&agent.err),
                        at + chrono::Duration::minutes(1),
                    );
                }
                _ => {}
            }
        }
    }
}

impl ReplayAgent {
    fn reading(&self) -> Reading {
        Reading {
            used: self.used,
            detail: self.detail.clone(),
            reset5h: self.reset5h,
            plan: self.plan.clone(),
            summary: self.summary.clone(),
            reset_label: self.reset_label.clone(),
            windows: self
                .windows
                .iter()
                .map(|w| Window {
                    label: w.label.clone(),
                    used: w.used,
                })
                .collect(),
            groups: self
                .groups
                .iter()
                .map(|g| Group {
                    name: g.name.clone(),
                    windows: g
                        .windows
                        .iter()
                        .map(|w| Window {
                            label: w.label.clone(),
                            used: w.used,
                        })
                        .collect(),
                })
                .collect(),
            details: self
                .details
                .iter()
                .map(|d| Detail {
                    label: d.label.clone(),
                    value: d.value.clone(),
                    reset_at: d.reset_at,
                    reset_text: d.reset_text.clone(),
                })
                .collect(),
            reset_credits: self
                .reset_credits
                .as_ref()
                .map(ReplayResetCredits::to_model),
            observed_at: self.observed_at,
            sign_in_expired: false,
        }
    }
}

impl ReplayResetCredits {
    fn to_model(&self) -> ResetCredits {
        ResetCredits {
            status: match self.status.as_str() {
                "available" => ResetCreditStatus::Available,
                "stale" => ResetCreditStatus::Stale,
                "unsupported" => ResetCreditStatus::Unsupported,
                _ => ResetCreditStatus::Unavailable,
            },
            reason: self.reason.clone(),
            observed_at: self.observed_at,
            grants: self
                .grants
                .iter()
                .map(|grant| ResetCreditGrant {
                    kind: match grant.kind.as_str() {
                        "session" => ResetCreditKind::Session,
                        "weekly" => ResetCreditKind::Weekly,
                        "fable" => ResetCreditKind::Fable,
                        "full" => ResetCreditKind::Full,
                        _ => ResetCreditKind::Unknown,
                    },
                    count: grant.count,
                    expires_at: grant.expires_at,
                })
                .collect(),
        }
    }
}

/// `State` from the fixture's protocol name, for tests.
pub fn state_of(name: &str) -> State {
    match name {
        "ok" => State::Ok,
        "stale" => State::Stale,
        "failed" => State::Failed,
        _ => State::Waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_captured_agent_becomes_a_reading() {
        let text = r#"{
            "printExitCode": 1,
            "print": [{"id":"claude","used":12,"detail":"5h 12% used"}],
            "agents": [{
                "id":"claude","state":"ok","busy":false,"used":12,
                "detail":"5h 12% used","plan":"Pro",
                "reset5h":"2026-10-22T12:00:00Z",
                "observedAt":"2026-10-22T08:00:00Z",
                "lastGoodAt":"2026-10-22T08:00:00Z",
                "windows":[{"label":"5h","used":12}],
                "details":[{"label":"5h","value":"12% used"}],
                "resetCredits":{"status":"available","grants":[{"kind":"weekly","count":2}]}
            }]
        }"#;
        let fixture: ReplayFixture = serde_json::from_str(text).unwrap();
        assert_eq!(fixture.print_exit_code, Some(1));
        assert_eq!(fixture.print[0].used, Some(12.0));
        let reading = fixture.reading("claude").unwrap();
        assert_eq!(reading.plan, "Pro");
        assert_eq!(reading.windows.len(), 1);
        assert_eq!(
            reading.reset_credits.as_ref().unwrap().grants[0].kind,
            ResetCreditKind::Weekly
        );
        assert_eq!(state_of("stale"), State::Stale);
    }
}
