//! Appearance: theme mode and color, translucency, corners, and UI scale.

use crate::model::settings::{Settings, ThemeMode};

use super::{row, Control, Group};

/// Preset theme colors. A stored color outside this list leaves no chip
/// selected rather than inventing an option the user cannot see.
pub const THEME_COLORS: [&str; 5] = ["#007aff", "#8e8e93", "#ff375f", "#30d158", "#ff9f0a"];

const THEME_MODES: [&str; 4] = ["dark", "light", "custom", "adaptive"];

fn theme_color_choice(settings: &Settings) -> &'static str {
    THEME_COLORS
        .iter()
        .copied()
        .find(|color| color.eq_ignore_ascii_case(&settings.theme_color))
        .unwrap_or("")
}

pub fn groups(settings: &Settings) -> Vec<Group> {
    let advanced = matches!(settings.theme_mode, ThemeMode::Custom | ThemeMode::Adaptive);

    let mut theme = vec![
        row(
            "Theme Mode",
            "Dark and light are translucent; custom paints a color; adaptive follows the accent",
            Control::Choice {
                key: "bloom-theme-mode",
                options: &THEME_MODES,
                value: settings.theme_mode.as_str(),
            },
        ),
        row(
            "Theme Color",
            "Only used by the custom theme",
            Control::Choice {
                key: "bloom-theme-color",
                options: &THEME_COLORS,
                value: theme_color_choice(settings),
            },
        ),
        row(
            "Background Opacity",
            format!(
                "Theme transparency ({}%)",
                (settings.theme_opacity * 100.0).round()
            ),
            Control::Stepper {
                key: "bloom-theme-opacity",
                value: settings.theme_opacity,
                step: 0.05,
                min: 0.1,
                max: 1.0,
                decimals: 2,
            },
        ),
    ];

    // Saturation only means something once a color is in play.
    if advanced {
        theme.push(row(
            "Color Saturation",
            format!(
                "Theme color vibrancy ({}%)",
                (settings.theme_saturation * 100.0).round()
            ),
            Control::Stepper {
                key: "bloom-theme-saturation",
                value: settings.theme_saturation,
                step: 0.02,
                min: 0.0,
                max: 1.0,
                decimals: 2,
            },
        ));
        theme.push(row(
            "Background Brightness",
            format!(
                "Background lightness ({}%)",
                (settings.theme_brightness * 100.0).round()
            ),
            Control::Stepper {
                key: "bloom-theme-brightness",
                value: settings.theme_brightness,
                step: 0.02,
                min: 0.0,
                max: 1.0,
                decimals: 2,
            },
        ));
    }

    vec![
        Group {
            title: "Theme",
            rows: theme,
        },
        Group {
            title: "Display",
            rows: vec![
                row(
                    "Screen Corners",
                    "Round the top screen edges",
                    Control::Toggle {
                        key: "bloom-corners-enabled",
                        value: settings.corners_enabled,
                    },
                ),
                row(
                    "UI and Font Scale",
                    format!("Desktop size ({}%)", (settings.scale * 100.0).round()),
                    Control::Stepper {
                        key: "bloom-scale",
                        value: settings.scale,
                        step: 0.1,
                        min: 0.8,
                        max: 1.3,
                        decimals: 1,
                    },
                ),
            ],
        },
    ]
}
