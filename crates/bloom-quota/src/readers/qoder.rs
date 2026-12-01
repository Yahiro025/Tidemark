//! Qoder reader. Ported in P11.
//!
//! P10 registers the id and leaves the read failing with a precise reason. The
//! real reader replaces the body without touching the registry or Cargo.toml.

use chrono::{DateTime, Utc};

use crate::model::{QuotaReader, Reading};

pub struct QoderReader;

impl QuotaReader for QoderReader {
    fn id(&self) -> &'static str {
        "qoder"
    }

    fn present(&self) -> bool {
        false
    }

    fn read(&self, _now: DateTime<Utc>) -> Reading {
        Reading::fail("Qoder reader is not ported yet (P11).")
    }
}
