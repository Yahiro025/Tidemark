//! General: the clock format and app actions.

use crate::model::settings::Settings;

use super::{row, Control, Group, Row, TabAction};

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![
        Group {
            title: "System",
            caption: "",
            rows: vec![row(
                "24-hour time",
                "Use a 24-hour clock in the popover",
                Control::Toggle {
                    key: "tidemark-time-format-24h",
                    value: settings.time_format_24h,
                },
            )],
        },
        Group {
            title: "App",
            caption: "",
            rows: actions(),
        },
    ]
}

fn actions() -> Vec<Row> {
    [TabAction::Restart, TabAction::Quit]
        .into_iter()
        .map(|action| {
            row(
                action.label(),
                match action {
                    TabAction::Restart => "Close Tidemark and open it again",
                    TabAction::Quit => "Remove the pill from the taskbar until next launch",
                },
                Control::Action { action },
            )
        })
        .collect()
}
