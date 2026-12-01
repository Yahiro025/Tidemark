//! Devin reader. Ported in P11.
//!
//! P10 registers the id and leaves the read failing with a precise reason. The
//! real reader replaces the body without touching the registry or Cargo.toml.

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};

pub struct DevinReader;

impl QuotaReader for DevinReader {
    fn id(&self) -> &'static str {
        "devin"
    }

    fn present(&self) -> bool {
        false
    }

    fn read(&self, _now: DateTime<Utc>) -> Reading {
        Reading::fail("Devin reader is not ported yet (P11).")
    }
}
