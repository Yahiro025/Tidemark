//! The eleven notch agents, in poller order.
//!
//! The order is the wire order and the `--print` row order. It must stay
//! identical to Tidemark's `QUOTA_AGENT_IDS`; `roster_is_the_explicit_eleven` here
//! and `roster_has_one_rust_source_of_truth_integration` in Tidemark compare the
//! two arrays, so no fixture is read at test time.

use std::time::Duration;

pub const CLAUDE: &str = "claude";
pub const KIRO: &str = "kiro";
pub const CODEX: &str = "codex";
pub const OPENDESIGN: &str = "opendesign";
pub const COPILOT: &str = "copilot";
pub const DEVIN: &str = "devin";
pub const ANTIGRAVITY: &str = "antigravity";
pub const GROKBOT: &str = "grokbot";
pub const COMMANDCODE: &str = "commandcode";
pub const QODER: &str = "qoder";
pub const OPENCODE: &str = "opencode";

/// `quota.ItemAll`, in the same order.
pub const ITEM_ALL: [&str; 11] = [
    CLAUDE,
    KIRO,
    CODEX,
    OPENDESIGN,
    COPILOT,
    DEVIN,
    ANTIGRAVITY,
    GROKBOT,
    COMMANDCODE,
    QODER,
    OPENCODE,
];

/// The baseline tick: a host without the local watch asks the poller what is
/// due at least this often.
pub const TICK: Duration = Duration::from_secs(30);

/// Local activity this recent keeps a provider on its active heartbeat.
pub const ACTIVE_WINDOW: Duration = Duration::from_secs(5 * 60);
/// A trigger waits for two quiet seconds, so one burst of writes is one read.
pub const DEBOUNCE: Duration = Duration::from_secs(2);
/// A reset wake lands this long after the reset, once the provider has rolled
/// the window over.
pub const RESET_GRACE: Duration = Duration::from_secs(5);

/// When the poller re-reads one provider (ADR 0001,
/// `docs/adr/0001-quota-freshness-signals.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// Heartbeat while the provider shows local activity.
    pub active: Duration,
    /// Heartbeat otherwise.
    pub idle: Duration,
    /// The shortest gap between reads a trigger, a reset wake or the popover
    /// may cause. Only a forced refresh ignores it; 429 backoff still applies.
    pub floor: Duration,
    /// How a local quota push changes the heartbeat.
    pub push: PushRule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushRule {
    /// No local push, or one that leaves the heartbeat alone.
    None,
    /// While the newest push is younger than this, the heartbeat slows to it.
    /// Claude's status line carries usage but not Fable or banked resets, so a
    /// slower read still fills those in.
    Slows(Duration),
    /// A push stands in for a read: the heartbeat runs from the newer of the
    /// two. Antigravity's relay carries every bucket `/usage` would.
    Replaces,
}

/// `quota.ItemShort`: the name beside a quota on the notch.
pub fn display_name(id: &str) -> &str {
    match id {
        CLAUDE => "Claude",
        KIRO => "Kiro",
        CODEX => "Codex",
        OPENDESIGN => "Open Design",
        COPILOT => "Copilot",
        DEVIN => "Devin",
        ANTIGRAVITY => "Antigravity",
        GROKBOT => "Grok Bot",
        COMMANDCODE => "Command Code",
        QODER => "Qoder",
        OPENCODE => "OpenCode",
        other => other,
    }
}

/// `quota.ItemTitle`: the accessibility title of a quota.
pub fn title(id: &str) -> &str {
    match id {
        CLAUDE => "Claude Code quota",
        KIRO => "Kiro CLI quota",
        CODEX => "Codex quota",
        OPENDESIGN => "Open Design quota",
        COPILOT => "GitHub Copilot quota",
        DEVIN => "Devin quota",
        ANTIGRAVITY => "Antigravity quota",
        GROKBOT => "Grok Bot quota",
        COMMANDCODE => "Command Code quota",
        QODER => "Qoder quota",
        OPENCODE => "OpenCode quota",
        other => other,
    }
}

pub fn is_known(id: &str) -> bool {
    ITEM_ALL.contains(&id)
}

/// Each provider's heartbeats, floor and push rule, from ADR 0001's table.
/// Floors sit at or under the active heartbeat, and Claude's stays at five
/// minutes because Anthropic rate-limits the usage endpoint.
pub fn policy(id: &str) -> Policy {
    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }
    const fn mins(n: u64) -> Duration {
        Duration::from_secs(n * 60)
    }
    let (active, idle, floor, push) = match id {
        CLAUDE => (mins(5), mins(5), mins(5), PushRule::Slows(mins(10))),
        CODEX => (mins(2), mins(5), secs(60), PushRule::None),
        OPENDESIGN => (secs(60), mins(5), secs(30), PushRule::None),
        COPILOT => (secs(60), secs(60), secs(60), PushRule::None),
        DEVIN => (secs(30), mins(2), secs(15), PushRule::None),
        ANTIGRAVITY => (mins(5), mins(5), secs(60), PushRule::Replaces),
        GROKBOT => (secs(60), mins(3), secs(15), PushRule::None),
        COMMANDCODE => (mins(2), mins(5), secs(20), PushRule::None),
        QODER => (mins(2), mins(5), secs(15), PushRule::None),
        OPENCODE => (mins(2), mins(5), secs(30), PushRule::None),
        // Kiro, and any id outside the roster.
        _ => (mins(5), mins(5), secs(60), PushRule::None),
    };
    Policy {
        active,
        idle,
        floor,
        push,
    }
}

/// Position in `ITEM_ALL`, for stable ordering.
pub fn index_of(id: &str) -> Option<usize> {
    ITEM_ALL.iter().position(|known| *known == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_all_is_the_explicit_order() {
        assert_eq!(
            ITEM_ALL,
            [
                "claude",
                "kiro",
                "codex",
                "opendesign",
                "copilot",
                "devin",
                "antigravity",
                "grokbot",
                "commandcode",
                "qoder",
                "opencode"
            ]
        );
    }

    #[test]
    fn every_floor_sits_under_its_heartbeats() {
        for id in ITEM_ALL {
            let policy = policy(id);
            assert!(
                policy.floor <= policy.active && policy.active <= policy.idle,
                "{id}: {policy:?}"
            );
        }
        // Anthropic rate-limits the usage endpoint: no wake may read Claude sooner.
        assert_eq!(policy(CLAUDE).floor, Duration::from_secs(5 * 60));
    }
}
