//! Claude reset history cache. Ported in P13.
//!
//! P13 stores only verified quota facts and observation time under
//! sha256(scope + NUL + token), so a changed token cannot reuse another
//! account's record.

// The real implementation lands in P13; the module exists so the crate layout
// and Cargo.toml never change between waves.
