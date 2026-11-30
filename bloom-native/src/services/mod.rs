//! Service layer: long-lived workers and IPC that views reach through typed
//! facades in `app.rs`.
//!
//! - `connector.rs` owns the helper IPC channel.
//! - `lyrics.rs` owns lyrics fetch and cache.
//! - `media.rs` owns media session control.
//! - `quota.rs` owns the quota helper lifecycle.

pub mod connector;
pub mod lyrics;
pub mod media;
pub mod quota;
