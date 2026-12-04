//! The one HTTP client every quota reader shares (ADR 0001, guardrail 4).
//!
//! A `reqwest::blocking::Client` owns a runtime thread, a connection pool and
//! the TLS setup. Building one per read paid for all three on every poll;
//! sharing one keeps a warm connection between close reads, and idle sockets
//! close after [`IDLE`], so a quiet Tidemark holds none. Each request sets its own
//! deadline with `RequestBuilder::timeout`.

use std::sync::OnceLock;
use std::time::Duration;

use reqwest::blocking::Client;

/// Idle connections close after this: past the one-minute active heartbeats,
/// well short of the five-minute idle ones.
pub const IDLE: Duration = Duration::from_secs(90);

/// The shared client. `None` only when the TLS stack cannot start, which the
/// caller reports as its own failure; the next read tries again.
pub fn client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Some(client);
    }
    let built = Client::builder()
        .pool_idle_timeout(IDLE)
        .pool_max_idle_per_host(1)
        .build()
        .ok()?;
    Some(CLIENT.get_or_init(|| built))
}
