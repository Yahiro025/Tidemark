//! Claude Code status-line relay and feed installer. Ported in P13.
//!
//! P10 wires the flag dispatch and leaves the bodies refusing, so a parent that
//! probes the flags gets a clean exit code instead of a panic.

/// --claude-statusline: forward stdin/stdout through the user's renderer.
pub fn run_statusline() -> i32 {
    eprintln!("agent-quota: Claude status-line relay is not ported yet (P13).");
    1
}

/// --install-claude-feed: connect Claude Code's statusLine to Agent Quota.
pub fn install_claude_feed() -> i32 {
    eprintln!("agent-quota: Claude status-line install is not ported yet (P13).");
    1
}
