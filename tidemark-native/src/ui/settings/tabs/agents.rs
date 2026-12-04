//! Agents & Watch: which agents the pill draws and the Quota-Ready Watch.

use crate::model::quota::{agent_name, QUOTA_AGENT_IDS};
use crate::model::settings::Settings;

use super::{row, Control, Group};

pub fn groups(settings: &Settings) -> Vec<Group> {
    let hidden = settings.hidden_agents();
    let agents = QUOTA_AGENT_IDS
        .iter()
        .map(|id| {
            let id: &'static str = id;
            // No per-row subtitle: the group title says it once.
            row(
                agent_name(id),
                String::new(),
                Control::AgentToggle {
                    agent: id,
                    visible: !hidden.iter().any(|hidden_id| hidden_id.as_str() == id),
                },
            )
        })
        .collect::<Vec<_>>();

    vec![
        Group {
            // One header line, not two: the tab already says Agents, so the
            // group title carries the line the eleven subtitles repeated.
            title: "Show in the pill",
            caption: "",
            rows: agents,
        },
        Group {
            title: "Pill",
            caption: "",
            rows: vec![row(
                "Keep popover open",
                "Pin the Agent quota popover until it is dismissed",
                Control::Toggle {
                    key: "tidemark-quota-pinned",
                    value: settings.quota_pinned,
                },
            )],
        },
        Group {
            title: "Watch",
            caption: "",
            rows: vec![row(
                "Quota-ready watch",
                "Alert once when every restricting window of an agent has quota left",
                Control::Toggle {
                    key: "tidemark-quota-watch-enabled",
                    value: settings.quota_watch_enabled,
                },
            )],
        },
    ]
}
