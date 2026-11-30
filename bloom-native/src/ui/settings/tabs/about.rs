//! About: the build identity, the stored app version, and the data actions.
//!
//! The interactive `Entity<TextField>` label probe lives in `window.rs` and is
//! painted inside this tab's body, because an entity needs the window context.

use crate::model::settings::Settings;

use super::{row, Control, Group, TabAction};

/// The native build's own version. It is deliberately ahead of the 3.11
/// frontend: this is the Rust + GPUI rewrite, not the Tauri app.
pub const VERSION: &str = "4.0.0-dev";
pub const VERSION_BLURB: &str = "Native Rust + GPUI";

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![
        Group {
            title: "Build",
            rows: vec![row(
                "Bloom Version",
                VERSION_BLURB,
                Control::Readout {
                    key: "bloom-app-version",
                    value: if settings.app_version.is_empty() {
                        "Not recorded yet".to_string()
                    } else {
                        settings.app_version.clone()
                    },
                },
            )],
        },
        Group {
            title: "Data",
            rows: vec![
                row(
                    "Export Settings",
                    "Save every bloom- setting to a file",
                    Control::Action {
                        action: TabAction::ExportSettings,
                    },
                ),
                row(
                    "Import Settings",
                    "Load bloom- settings from a file",
                    Control::Action {
                        action: TabAction::ImportSettings,
                    },
                ),
            ],
        },
    ]
}
