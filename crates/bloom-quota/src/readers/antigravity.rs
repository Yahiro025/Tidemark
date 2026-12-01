//! Antigravity reader. Ported in P12.
//!
//! P10 registers the id and leaves the read failing with a precise reason. The
//! real reader replaces the body without touching the registry or Cargo.toml.

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};

pub struct AntigravityReader;

impl QuotaReader for AntigravityReader {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    fn present(&self) -> bool {
        false
    }

    fn read(&self, _now: DateTime<Utc>) -> Reading {
        Reading::fail("Antigravity reader is not ported yet (P12).")
    }
}
