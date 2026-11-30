//! General: clock format, update dot, low-battery alert, and app actions.

use crate::model::settings::Settings;

use super::{row, Control, Group, Row, TabAction};

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![
        Group {
            title: "System",
            rows: vec![
                row(
                    "24-Hour Time",
                    "Use a 24-hour clock in the notch",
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
                    "Low Battery Alert",
                    format!("Trigger at {}%", settings.low_battery_threshold),
                    Control::Stepper {
                        key: "bloom-low-battery-threshold",
                        value: f64::from(settings.low_battery_threshold),
                        step: 5.0,
                        min: 5.0,
                        max: 50.0,
                        decimals: 0,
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
                TabAction::Restart => "Reinitialize the notch, hooks, and helpers",
                _ => "Exit Bloom and restore the taskbar",
            },
            Control::Action { action },
        )
    })
    .collect()
}
