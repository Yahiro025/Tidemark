//! Overlays: the volume and brightness HUDs and their edge-hover triggers.

use crate::model::settings::Settings;

use super::{row, Control, Group, Row};

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![Group {
        title: "Overlays",
        rows: rows(settings),
    }]
}

fn rows(settings: &Settings) -> Vec<Row> {
    let mut rows = vec![row(
        "Volume HUD",
        "Bloom volume overlay on volume keys",
        Control::Toggle {
            key: "bloom-volume-overlay-enabled",
            value: settings.volume_overlay_enabled,
        },
    )];

    // The edge trigger has nothing to slide in when the HUD is off.
    if settings.volume_overlay_enabled {
        rows.push(row(
            "Volume Edge Hover",
            "Slide the volume HUD in from the right edge",
            Control::Toggle {
                key: "bloom-volume-edge-enabled",
                value: settings.volume_edge_enabled,
            },
        ));
    }

    rows.push(row(
        "Brightness HUD",
        "Bloom brightness overlay on brightness keys",
        Control::Toggle {
            key: "bloom-brightness-overlay-enabled",
            value: settings.brightness_overlay_enabled,
        },
    ));

    if settings.brightness_overlay_enabled {
        rows.push(row(
            "Brightness Edge Hover",
            "Slide the brightness HUD in from the right edge",
            Control::Toggle {
                key: "bloom-brightness-edge-enabled",
                value: settings.brightness_edge_enabled,
            },
        ));
    }

    rows
}
