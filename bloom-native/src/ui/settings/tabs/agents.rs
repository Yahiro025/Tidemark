//! Agents & Watch: which agents the pill draws, how it draws them, and the
//! Quota-Ready Watch switch.

use crate::model::quota::{agent_name, QUOTA_AGENT_IDS};
use crate::model::settings::Settings;

use super::{row, Control, Group};

pub fn groups(settings: &Settings) -> Vec<Group> {
    let hidden = settings.quota_hidden_agents.len();
    let mut agents = vec![row(
        "Hidden Agents",
        if hidden == 0 {
            format!("All {} agents are drawn", QUOTA_AGENT_IDS.len())
        } else {
            format!(
                "{hidden} hidden: {}",
                settings
                    .quota_hidden_agents
                    .iter()
                    .map(|id| agent_name(id))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        },
        Control::Readout {
            key: "bloom-quota-hidden-agents",
            value: settings.quota_hidden_agents.join(", "),
        },
    )];
    if settings.quota_hidden_agents.is_empty() {
        agents[0].desc = format!(
            "Every roster agent is drawn: {}",
            QUOTA_AGENT_IDS
                .iter()
                .map(|id| agent_name(id))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    vec![
        Group {
            title: "Agents",
            rows: agents,
        },
        Group {
            title: "Pill",
            rows: vec![row(
                "Keep Popover Open",
                "Pin the Agent quota popover until it is dismissed",
                Control::Toggle {
                    key: "bloom-quota-pinned",
                    value: settings.quota_pinned,
                },
            )],
        },
        Group {
            title: "Watch",
            rows: vec![row(
                "Quota-Ready Watch",
                "Alert once when an agent's restricting windows are all below 100%",
                Control::Toggle {
                    key: "bloom-quota-watch-enabled",
                    value: settings.quota_watch_enabled,
                },
            )],
        },
    ]
}
