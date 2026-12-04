//! Shared quota plumbing for Tidemark.
//!
//! This crate is the P10 foundation of the Rust-only migration: the reading
//! model, the roster, core file IO, number and time formatting, the process
//! runner, DPAPI/Chromium safe storage, 429 backoff, the poller, and the v1
//! JSONL quota-service protocol. Readers arrive in P11, P12 and P13 behind the
//! [`model::QuotaReader`] trait; until then [`readers::default_readers`] returns
//! stubs and [`replay`] replays captured Go readings for parity proof.
//!
//! Nothing here depends on `gpui`, D3D11, Tauri, or `tidemark-native`.

pub mod antigravity_feed;
pub mod backoff;
pub mod claude_reset_cache;
pub mod claude_snapshot;
pub mod claude_watch;
pub mod core_io;
pub mod hooks_activity;
pub mod hooks_statusline;
pub mod http;
pub mod legacy;
pub mod local_watch;
pub mod model;
pub mod num;
pub mod proc_win;
pub mod protocol;
pub mod readers;
pub mod renew;
pub mod replay;
pub mod roster;
pub mod safe_storage;
pub mod schedule;
pub mod time_parse;

pub use model::{
    Detail, Group, Reading, ResetCreditGrant, ResetCreditKind, ResetCreditStatus, ResetCredits,
    State, Window,
};
pub use roster::{display_name, is_known, policy, ITEM_ALL};
