//! Notch: behavior, panel memory, music appearance, shelf, additions, widgets.

use crate::model::settings::Settings;

use super::{row, status_widgets_label, Control, Group, Row, STATUS_WIDGET_CHOICES};

const NOTCH_MODES: [&str; 3] = ["fixed", "smart", "peek"];
const PANELS: [&str; 2] = ["timer", "quotas"];
const MEDIA_LAYOUTS: [&str; 2] = ["classic", "compact"];

pub fn groups(settings: &Settings) -> Vec<Group> {
    vec![
        Group {
            title: "Notch",
            rows: notch_rows(settings),
        },
        Group {
            title: "Music",
            rows: music_rows(settings),
        },
        Group {
            title: "Shelf",
            rows: vec![
                row(
                    "Keep Shelf Items",
                    "Keep shelf items after Bloom closes",
                    Control::Toggle {
                        key: "bloom-shelf-persist",
                        value: settings.shelf_persist,
                    },
                ),
                row(
                    "Watch Quota Usage",
                    "Read every agent's quota on the 30-second poll",
                    Control::Toggle {
                        key: "bloom-quota-watch-enabled",
                        value: settings.quota_watch_enabled,
                    },
                ),
            ],
        },
        Group {
            title: "Additions",
            rows: additions_rows(settings),
        },
        Group {
            title: "Widgets",
            rows: vec![row(
                "Status Widgets",
                "Which readings the collapsed notch shows",
                Control::Choice {
                    key: "bloom-status-widgets",
                    options: &STATUS_WIDGET_CHOICES,
                    value: status_widgets_label(settings),
                },
            )],
        },
    ]
}

fn notch_rows(settings: &Settings) -> Vec<Row> {
    let mut rows = vec![
        row(
            "Notch Behavior",
            "Fixed stays out, smart hides until hover, peek reveals on the top edge",
            Control::Choice {
                key: "bloom-notch-mode",
                options: &NOTCH_MODES,
                value: match settings.notch_mode {
                    crate::model::notch::NotchMode::Fixed => "fixed",
                    crate::model::notch::NotchMode::Smart => "smart",
                    crate::model::notch::NotchMode::Peek => "peek",
                },
            },
        ),
        row(
            "Compact Quota Rows",
            "One line per agent instead of the full bar",
            Control::Toggle {
                key: "bloom-quota-compact",
                value: settings.quota_compact,
            },
        ),
        row(
            "Remember Last Panel",
            "Reopen the panel you used last; turn off to fix a default",
            Control::Toggle {
                key: "bloom-notch-remember-panel",
                value: settings.notch_remember_panel,
            },
        ),
    ];

    // Peek delay is meaningless when the notch never peeks.
    if settings.notch_mode != crate::model::notch::NotchMode::Fixed {
        rows.push(row(
            "Peek Delay",
            if settings.notch_edge_delay == 0 {
                "Reveal instantly on top-edge contact".to_string()
            } else {
                format!(
                    "Rest on the top edge for {} ms to reveal",
                    settings.notch_edge_delay
                )
            },
            Control::Stepper {
                key: "bloom-notch-edge-delay",
                value: f64::from(settings.notch_edge_delay),
                step: 50.0,
                min: 0.0,
                max: 800.0,
                decimals: 0,
            },
        ));
    }

    // A remembered panel overrides the default, so the choice only shows when
    // remembering is off.
    if !settings.notch_remember_panel {
        rows.push(row(
            "Default Panel",
            "Open this panel when you click the notch",
            Control::Choice {
                key: "bloom-notch-default-panel",
                options: &PANELS,
                value: settings.notch_default_panel.as_str(),
            },
        ));
    }

    rows
}

fn music_rows(settings: &Settings) -> Vec<Row> {
    let mut rows = vec![
        row(
            "Music Mode",
            "Interactive live music widget in the notch",
            Control::Toggle {
                key: "bloom-music-mode-enabled",
                value: settings.music_mode_enabled,
            },
        ),
        row(
            "Compact Mode",
            "Show the visualizer and artwork when collapsed",
            Control::Toggle {
                key: "bloom-music-compact-notch",
                value: settings.music_compact_notch,
            },
        ),
        row(
            "Media Layout",
            "Expanded player style",
            Control::Choice {
                key: "bloom-media-layout",
                options: &MEDIA_LAYOUTS,
                value: settings.media_layout.as_str(),
            },
        ),
    ];

    // The appearance rows below only paint inside a running widget.
    if settings.music_mode_enabled {
        rows.push(row(
            "Ambient Glow",
            "Colored glow behind expanded album art",
            Control::Toggle {
                key: "bloom-media-ambience-enabled",
                value: settings.media_ambience_enabled,
            },
        ));
        rows.push(row(
            "Compact Glow",
            "Glow around the collapsed thumbnail",
            Control::Toggle {
                key: "bloom-media-compact-glow-enabled",
                value: settings.media_compact_glow_enabled,
            },
        ));
        rows.push(row(
            "Visualizer",
            "FFT bars over the loopback capture",
            Control::Toggle {
                key: "bloom-media-visualizer-enabled",
                value: settings.media_visualizer_enabled,
            },
        ));
        rows.push(row(
            "Album Art",
            "Show the current track's artwork",
            Control::Toggle {
                key: "bloom-media-album-art-enabled",
                value: settings.media_album_art_enabled,
            },
        ));
        rows.push(row(
            "Online Lyrics",
            "Fetch lyrics for the current track",
            Control::Toggle {
                key: "bloom-media-lyrics-online-enabled",
                value: settings.media_lyrics_online_enabled,
            },
        ));
    }

    rows
}

fn additions_rows(settings: &Settings) -> Vec<Row> {
    vec![
        row(
            "Presentation Mode",
            "Keep the notch visible while presenting",
            Control::Toggle {
                key: "bloom-presentation-enabled",
                value: settings.presentation_enabled,
            },
        ),
        row(
            "Hide from Screen Capture",
            "Excluded from Windows display capture",
            Control::Toggle {
                key: "bloom-wda-capture-exclusion",
                value: settings.wda_capture_exclusion,
            },
        ),
        // v1 ships without these three; the keys stay readable and writable in
        // settings.json, and the rows say so instead of vanishing.
        row(
            "Shelf Batch",
            "Deferred to a later build; bloom-shelf-batch-enabled still loads",
            Control::Deferred {
                note: "Bloom-handled",
            },
        ),
        row(
            "Camera Preview",
            "Deferred to a later build; bloom-camera-enabled still loads",
            Control::Deferred {
                note: "Bloom-handled",
            },
        ),
        row(
            "Teleprompter",
            "Deferred to a later build; bloom-prompter-enabled still loads",
            Control::Deferred {
                note: "Bloom-handled",
            },
        ),
    ]
}
