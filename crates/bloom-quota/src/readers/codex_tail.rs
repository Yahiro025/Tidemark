//! Codex rollout tail: the newest `rollout-*.jsonl` `rate_limits` snapshot,
//! share-mode read from the end with a 256 KiB window. Ported in P11.

// The real implementation lands in P11; the module exists so the registry and
// `Cargo.toml` never change between waves.
