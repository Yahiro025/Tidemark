//! General: clock format, the update dot, and app actions.

use crate::model::settings::Settings;

use super::{row, Control, Group, Row, TabAction};

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![
        Group {
            title: "System",
            rows: vec![
                row(
                    "24-Hour Time",
                    "Use a 24-hour clock in the popover",
                    Control::Toggle {
                        key: "bloom-time-format-24h",
                        value: settings.time_format_24h,
                    },
                ),
                row(
                    "Update Indicator",
                    "Show a green dot when an update is available",
                    Control::Toggle {
                        key: "bloom-show-update-indicator",
                        value: settings.show_update_indicator,
                    },
                ),
                row(
                    "Automatic Updates",
                    "Check for a new build without asking first",
                    Control::Toggle {
                        key: "bloom-auto-update",
                        value: settings.auto_update,
                    },
                ),
            ],
        },
        Group {
            title: "App",
            rows: actions(),
        },
    ]
}

fn actions() -> Vec<Row> {
    [
        TabAction::ResetDefaults,
        TabAction::Restart,
        TabAction::Quit,
    ]
    .into_iter()
    .map(|action| {
        row(
            action.label(),
            match action {
                TabAction::ResetDefaults => "Restore every setting, then restart Bloom",
                TabAction::Restart => "Reinitialize the pill, hooks, and quota poller",
                _ => "Exit Bloom",
            },
            Control::Action { action },
        )
    })
    .collect()
}
