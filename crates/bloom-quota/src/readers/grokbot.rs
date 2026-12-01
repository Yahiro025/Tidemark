//! Grok Bot reader. Ported in P11.
//!
//! P10 registers the id and leaves the read failing with a precise reason. The
//! real reader replaces the body without touching the registry or Cargo.toml.

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};

pub struct GrokBotReader;

impl QuotaReader for GrokBotReader {
    fn id(&self) -> &'static str {
        "grokbot"
    }

    fn present(&self) -> bool {
        false
    }

    fn read(&self, _now: DateTime<Utc>) -> Reading {
        Reading::fail("Grok Bot reader is not ported yet (P11).")
    }
}
