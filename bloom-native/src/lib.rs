//! Native Bloom, single crate, four layer modules.
//!
//! Layers, in dependency order: `model` (pure), `services`, `platform`, `ui`,
//! with `app`/`main` as the only place that constructs windows and entities.
//! `layer_purity.rs` enforces the edges on every `cargo test`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

pub mod app;
pub mod model;
pub mod notify;
pub mod platform;
pub mod services;
pub mod ui;

#[cfg(test)]
mod layer_purity;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static MARKS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Starts the benchmark clock. Called once from `main` before anything else.
pub fn start_clock() {
    let _ = PROCESS_START.set(Instant::now());
}

/// Turns timing marks on. Only `--bench` does this, so a normal run is quiet.
pub fn enable_bench_marks() {
    MARKS_ENABLED.store(true, Ordering::SeqCst);
}

/// Milliseconds since [`start_clock`]. Bench flags print these marks.
pub fn elapsed_ms() -> f64 {
    PROCESS_START
        .get()
        .map(|start| start.elapsed().as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// Prints one `name=12.34` timing line to stdout while bench marks are enabled.
pub fn mark(name: &str) {
    if MARKS_ENABLED.load(Ordering::SeqCst) {
        println!("{name}={:.2}", elapsed_ms());
    }
}
