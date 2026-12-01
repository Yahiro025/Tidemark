//! The eleven notch agents, in poller order.
//!
//! The order is the wire order and the `--print` row order. It must stay
//! identical to Bloom's `QUOTA_AGENT_IDS`; `roster_is_the_explicit_eleven` here
//! and `roster_has_one_rust_source_of_truth_integration` in Bloom compare the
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

/// The 30-second tick.
pub const TICK: Duration = Duration::from_secs(30);
/// The five-minute cadence for the rate-limited and heavy readers.
pub const EVERY: Duration = Duration::from_secs(5 * 60);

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

/// `quota.Book.RefreshOne`'s cadence: the eight rate-limited or heavy readers
/// poll every five minutes; Copilot, Devin and Grok Bot every thirty seconds.
pub fn cadence(id: &str) -> Duration {
    match id {
        CODEX | OPENDESIGN | KIRO | ANTIGRAVITY | CLAUDE | COMMANDCODE | QODER | OPENCODE => EVERY,
        _ => TICK,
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
    fn five_minute_cadence_matches_the_go_switch() {
        for id in [
            "codex",
            "opendesign",
            "kiro",
            "antigravity",
            "claude",
            "commandcode",
            "qoder",
            "opencode",
        ] {
            assert_eq!(cadence(id), EVERY, "{id}");
        }
        for id in ["copilot", "devin", "grokbot"] {
            assert_eq!(cadence(id), TICK, "{id}");
        }
    }
}
