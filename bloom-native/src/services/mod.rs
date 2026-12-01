//! Service layer: long-lived workers and IPC that views reach through typed
//! facades in `app.rs`.
//!
//! - `connector.rs` owns the helper IPC channel.
//! - `lyrics.rs` owns lyrics fetch and cache.
//! - `media.rs` owns media session control.
//! - `quota.rs` owns the in-process quota poller and its snapshot cache.

pub mod connector;
pub mod lyrics;
pub mod media;
pub mod quota;
