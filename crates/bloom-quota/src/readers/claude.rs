//! Claude Code reader. Ported in P13.
//!
//! P10 registers the id and leaves the read failing with a precise reason. The
//! real reader replaces the body without touching the registry or Cargo.toml.

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};

pub struct ClaudeReader;

impl QuotaReader for ClaudeReader {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn present(&self) -> bool {
        false
    }

    fn read(&self, _now: DateTime<Utc>) -> Reading {
        Reading::fail("Claude Code reader is not ported yet (P13).")
    }
}
