//! Claude Code status-line `rate_limits` store. Ported in P13.
//!
//! P13 saves only usage percentages, resets, observation time, and hashes,
//! scoped by Claude config and session, under the app's support folder.

// The real implementation lands in P13; the module exists so the crate layout
// and `Cargo.toml` never change between waves.
