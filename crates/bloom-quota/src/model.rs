//! The reading model shared by every reader, the poller and the wire protocol.
//!
//! Mirrors `quota/quota.go`'s `Reading`, `Window`, `Group`, `Detail`,
//! `ResetCredits` and `ResetCreditGrant`, plus `quota/schedule.go`'s `State`.
//! `Reading::used == None` is the Go `*float64 == nil`: there is no percentage,
//! and `detail` says why. A reported 0% stays `Some(0.0)`.

use chrono::{DateTime, Utc};

/// What the widget shows: no reading yet, a good reading, the last good one
/// beside a newer failure, or only failures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Waiting,
    Ok,
    Stale,
    Failed,
}

impl State {
    /// The protocol's lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Waiting => "waiting",
            State::Ok => "ok",
            State::Stale => "stale",
            State::Failed => "failed",
        }
    }
}

/// One source quota boundary, kept as numbers so a panel does not reconstruct
/// percentages from display strings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub label: String,
    pub used: f64,
}

/// A model group with its windows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub name: String,
    pub windows: Vec<Window>,
}

/// One reported quota fact and its own reset. `reset_text` preserves dates the
/// source reports without a time or time zone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    pub label: String,
    pub value: String,
    pub reset_at: Option<DateTime<Utc>>,
    pub reset_text: String,
}

/// `quota.ResetCreditStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetCreditStatus {
    Available,
    Stale,
    Unsupported,
    Unavailable,
}

impl ResetCreditStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ResetCreditStatus::Available => "available",
            ResetCreditStatus::Stale => "stale",
            ResetCreditStatus::Unsupported => "unsupported",
            ResetCreditStatus::Unavailable => "unavailable",
        }
    }
}

/// `quota.ResetCreditKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetCreditKind {
    Session,
    Weekly,
    Fable,
    Full,
    Unknown,
}

impl ResetCreditKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ResetCreditKind::Session => "session",
            ResetCreditKind::Weekly => "weekly",
            ResetCreditKind::Fable => "fable",
            ResetCreditKind::Full => "full",
            ResetCreditKind::Unknown => "unknown",
        }
    }
}

/// One eligible banked reset, kept separate so expiry stays truthful.
#[derive(Clone, Debug, PartialEq)]
pub struct ResetCreditGrant {
    pub kind: ResetCreditKind,
    pub count: i64,
    pub expires_at: Option<DateTime<Utc>>,
}

/// The banked-reset inventory Claude reports.
#[derive(Clone, Debug, PartialEq)]
pub struct ResetCredits {
    pub status: ResetCreditStatus,
    pub reason: String,
    pub observed_at: Option<DateTime<Utc>>,
    pub grants: Vec<ResetCreditGrant>,
}

impl ResetCredits {
    pub fn unavailable() -> Self {
        ResetCredits {
            status: ResetCreditStatus::Unavailable,
            reason: String::new(),
            observed_at: None,
            grants: Vec::new(),
        }
    }

    pub fn unsupported() -> Self {
        ResetCredits {
            status: ResetCreditStatus::Unsupported,
            reason: String::new(),
            observed_at: None,
            grants: Vec::new(),
        }
    }

    pub fn available() -> Self {
        ResetCredits {
            status: ResetCreditStatus::Available,
            reason: String::new(),
            observed_at: None,
            grants: Vec::new(),
        }
    }
}

/// One reading of how much of a plan is used.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub used: Option<f64>,
    pub detail: String,
    pub reset5h: Option<DateTime<Utc>>,
    pub plan: String,
    pub summary: String,
    pub reset_label: String,
    pub windows: Vec<Window>,
    pub groups: Vec<Group>,
    pub details: Vec<Detail>,
    pub reset_credits: Option<ResetCredits>,
    pub observed_at: Option<DateTime<Utc>>,
    /// The stored sign-in is expired or refused, so a fresh read can only come
    /// after the agent's own CLI renews it. Survives onto fallback readings.
    /// Never travels on the wire protocol.
    pub sign_in_expired: bool,
}

impl Reading {
    /// `Reading::OK`: a percentage is present.
    pub fn ok(&self) -> bool {
        self.used.is_some()
    }

    /// `quota.Fail`: no percentage, with the reason in `detail`.
    pub fn fail(why: impl Into<String>) -> Self {
        Reading {
            detail: why.into(),
            ..Reading::default()
        }
    }

    /// A failed read whose sign-in expired or was refused: the same as
    /// [`Reading::fail`] plus the typed signal that lets the renewal wrapper
    /// ask the agent's own CLI for a fresh sign-in.
    pub fn expired_sign_in(why: impl Into<String>) -> Self {
        Reading {
            sign_in_expired: true,
            ..Reading::fail(why)
        }
    }

    /// `quota.newReading`.
    pub fn new(used: f64, detail: impl Into<String>) -> Self {
        Reading {
            used: Some(used),
            detail: detail.into(),
            ..Reading::default()
        }
    }

    /// `percentDetail`: a window row with its own reset.
    pub fn percent_detail(label: &str, used: f64, reset: Option<DateTime<Utc>>) -> Detail {
        Detail {
            label: num::capital(label),
            value: format!("{}% used", num::custom(used, 0)),
            reset_at: reset,
            reset_text: String::new(),
        }
    }
}

/// One reader: cheap presence probe plus a bounded read.
pub trait QuotaReader: Send + Sync {
    /// The notch id, one of [`crate::roster::ITEM_ALL`].
    fn id(&self) -> &'static str;
    /// Whether the agent's files or tools are on this PC. Cheap, no network.
    fn present(&self) -> bool;
    /// One reading, stamped with the caller's clock.
    fn read(&self, now: DateTime<Utc>) -> Reading;
}

// `num` is used by `percent_detail`; keep the import local to avoid a public
// re-export cycle.
use crate::num;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_names_match_the_protocol() {
        assert_eq!(State::Waiting.as_str(), "waiting");
        assert_eq!(State::Ok.as_str(), "ok");
        assert_eq!(State::Stale.as_str(), "stale");
        assert_eq!(State::Failed.as_str(), "failed");
    }

    #[test]
    fn a_reported_zero_is_ok_but_absent_is_not() {
        assert!(Reading::new(0.0, "0% used").ok());
        assert!(!Reading::fail("no plan").ok());
        assert!(Reading::default().used.is_none());
    }
}
