//! The five Settings tabs, as data the window turns into GPUI elements.
//!
//! Each tab module answers one question: given the typed [`Settings`], which
//! rows does this tab show, in which order, with which control? The window owns
//! layout, listeners, and the `Entity<TextField>`; this layer owns the binding
//! between a row and a `bloom-` key, so a control cannot exist without a key
//! and `settings_tabs_bind_every_control_to_a_known_key` can prove it.
//!
//! Everything here is pure model data: no GPUI, no Win32, no filesystem.

pub mod about;
pub mod appearance;
pub mod general;
pub mod notch;
pub mod overlays;

use serde_json::json;

use crate::model::notch::NotchMode;
use crate::model::settings::{MediaLayout, PanelKind, Settings, ThemeMode, KNOWN_KEYS};

/// The tab strip, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Appearance,
    Notch,
    Overlays,
    About,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 5] = [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::Notch,
        SettingsTab::Overlays,
        SettingsTab::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "General",
            SettingsTab::Appearance => "Appearance",
            SettingsTab::Notch => "Notch",
            SettingsTab::Overlays => "Overlays",
            SettingsTab::About => "About",
        }
    }

    /// Stable element id prefix for GPUI state.
    pub fn id(self) -> &'static str {
        match self {
            SettingsTab::General => "settings-tab-general",
            SettingsTab::Appearance => "settings-tab-appearance",
            SettingsTab::Notch => "settings-tab-notch",
            SettingsTab::Overlays => "settings-tab-overlays",
            SettingsTab::About => "settings-tab-about",
        }
    }

    /// Every group this tab shows for `settings`, in display order.
    pub fn groups(self, settings: &Settings) -> Vec<Group> {
        match self {
            SettingsTab::General => general::groups(settings),
            SettingsTab::Appearance => appearance::groups(settings),
            SettingsTab::Notch => notch::groups(settings),
            SettingsTab::Overlays => overlays::groups(settings),
            SettingsTab::About => about::groups(settings),
        }
    }
}

/// One clickable control that is not a settings key: it asks the app to do
/// something. The window never spawns a process or writes the settings file,
/// because `ui/` has no `platform/` access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabAction {
    Restart,
    ResetDefaults,
    Quit,
    ExportSettings,
    ImportSettings,
}

impl TabAction {
    pub fn label(self) -> &'static str {
        match self {
            TabAction::Restart => "Restart Bloom",
            TabAction::ResetDefaults => "Reset to Defaults",
            TabAction::Quit => "Quit Bloom",
            TabAction::ExportSettings => "Export Settings",
            TabAction::ImportSettings => "Import Settings",
        }
    }

    pub fn is_destructive(self) -> bool {
        matches!(self, TabAction::Quit | TabAction::ResetDefaults)
    }
}

/// The control a row paints, already carrying its current value so the window
/// has nothing to look up.
#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Toggle {
        key: &'static str,
        value: bool,
    },
    Choice {
        key: &'static str,
        options: &'static [&'static str],
        value: &'static str,
    },
    Stepper {
        key: &'static str,
        value: f64,
        step: f64,
        min: f64,
        max: f64,
        /// `0` for whole numbers such as a percentage, `2` for 0.80-style.
        decimals: u8,
    },
    Action {
        action: TabAction,
    },
    /// A value the user reads but cannot edit here (version, widget layout).
    Readout {
        key: &'static str,
        value: String,
    },
    /// A documented key whose control ships after v1. The reason is shown so
    /// the row is honest rather than missing.
    Deferred {
        note: &'static str,
    },
}

impl Control {
    pub fn setting_key(&self) -> Option<&'static str> {
        match self {
            Control::Toggle { key, .. }
            | Control::Choice { key, .. }
            | Control::Stepper { key, .. }
            | Control::Readout { key, .. } => Some(key),
            Control::Action { .. } | Control::Deferred { .. } => None,
        }
    }

    pub fn display_value(&self) -> String {
        match self {
            Control::Toggle { value, .. } => if *value { "On" } else { "Off" }.to_string(),
            Control::Choice { value, .. } => (*value).to_string(),
            Control::Stepper {
                value, decimals, ..
            } => {
                let precision = *decimals as usize;
                format!("{value:.precision$}")
            }
            Control::Action { .. } => String::new(),
            Control::Readout { value, .. } => value.clone(),
            Control::Deferred { .. } => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub desc: String,
    pub control: Control,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

pub fn row(label: &'static str, desc: impl Into<String>, control: Control) -> Row {
    Row {
        label,
        desc: desc.into(),
        control,
    }
}

/// One control and the key it writes. `all_control_bindings` is the single list
/// the window and the tests agree on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlBinding {
    pub tab: SettingsTab,
    pub label: &'static str,
    pub setting_key: &'static str,
}

/// A new value for one `bloom-` key, in the shape the control produces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditValue {
    Toggle(bool),
    Number(f64),
    Text(&'static str),
}

/// Writes one edit into `settings`. Returns false for an unknown key, a readout,
/// or a value the model would reject, so the caller can keep the status line
/// honest instead of claiming a change that did not happen.
pub fn apply_edit(settings: &mut Settings, key: &str, value: EditValue) -> bool {
    let boolean = match value {
        EditValue::Toggle(flag) => Some(flag),
        _ => None,
    };
    let number = match value {
        EditValue::Number(number) if number.is_finite() => Some(number),
        _ => None,
    };
    let text = match value {
        EditValue::Text(text) => Some(text),
        _ => None,
    };

    match key {
        // General
        "bloom-time-format-24h" => set_flag(&mut settings.time_format_24h, boolean),
        "bloom-show-update-indicator" => set_flag(&mut settings.show_update_indicator, boolean),
        "bloom-low-battery-threshold" => match number {
            Some(number) => {
                settings.low_battery_threshold = (number.round() as i64).clamp(5, 50) as u32;
                true
            }
            None => false,
        },
        // Appearance
        "bloom-theme-mode" => match text.and_then(ThemeMode::parse) {
            Some(mode) => {
                settings.theme_mode = mode;
                true
            }
            None => false,
        },
        "bloom-theme-color" => match text.filter(|color| {
            color.len() == 7
                && color.starts_with('#')
                && color[1..].chars().all(|c| c.is_ascii_hexdigit())
        }) {
            Some(color) => {
                settings.theme_color = color.to_string();
                true
            }
            None => false,
        },
        "bloom-theme-opacity" => match number {
            Some(number) => {
                settings.theme_opacity = number.clamp(0.1, 1.0);
                true
            }
            None => false,
        },
        "bloom-theme-saturation" => match number {
            Some(number) => {
                settings.theme_saturation = number.clamp(0.0, 1.0);
                true
            }
            None => false,
        },
        "bloom-theme-brightness" => match number {
            Some(number) => {
                settings.theme_brightness = number.clamp(0.0, 1.0);
                true
            }
            None => false,
        },
        "bloom-corners-enabled" => set_flag(&mut settings.corners_enabled, boolean),
        "bloom-scale" => match number {
            Some(number) => {
                settings.scale = number.clamp(0.8, 1.3);
                true
            }
            None => false,
        },
        // Notch
        "bloom-notch-mode" => match text {
            Some("fixed") => {
                settings.notch_mode = NotchMode::Fixed;
                true
            }
            Some("smart") => {
                settings.notch_mode = NotchMode::Smart;
                true
            }
            Some("peek") => {
                settings.notch_mode = NotchMode::Peek;
                true
            }
            _ => false,
        },
        "bloom-notch-edge-delay" => match number {
            Some(number) => {
                settings.notch_edge_delay = (number.round() as i64).clamp(0, 2000) as u32;
                true
            }
            None => false,
        },
        "bloom-quota-compact" => set_flag(&mut settings.quota_compact, boolean),
        "bloom-notch-remember-panel" => set_flag(&mut settings.notch_remember_panel, boolean),
        "bloom-notch-default-panel" => match text.and_then(PanelKind::parse) {
            Some(panel) => {
                settings.notch_default_panel = panel;
                true
            }
            None => false,
        },
        "bloom-music-mode-enabled" => set_flag(&mut settings.music_mode_enabled, boolean),
        "bloom-music-compact-notch" => set_flag(&mut settings.music_compact_notch, boolean),
        "bloom-media-layout" => match text.and_then(MediaLayout::parse) {
            Some(layout) => {
                settings.media_layout = layout;
                true
            }
            None => false,
        },
        "bloom-media-ambience-enabled" => set_flag(&mut settings.media_ambience_enabled, boolean),
        "bloom-media-compact-glow-enabled" => {
            set_flag(&mut settings.media_compact_glow_enabled, boolean)
        }
        "bloom-media-visualizer-enabled" => {
            set_flag(&mut settings.media_visualizer_enabled, boolean)
        }
        "bloom-media-album-art-enabled" => set_flag(&mut settings.media_album_art_enabled, boolean),
        "bloom-media-lyrics-online-enabled" => {
            set_flag(&mut settings.media_lyrics_online_enabled, boolean)
        }
        "bloom-shelf-persist" => set_flag(&mut settings.shelf_persist, boolean),
        "bloom-quota-watch-enabled" => set_flag(&mut settings.quota_watch_enabled, boolean),
        "bloom-presentation-enabled" => set_flag(&mut settings.presentation_enabled, boolean),
        "bloom-wda-capture-exclusion" => set_flag(&mut settings.wda_capture_exclusion, boolean),
        "bloom-status-widgets" => match text {
            Some(choice) => match status_widgets_for(choice) {
                Some(widgets) => {
                    settings.status_widgets = widgets;
                    true
                }
                None => false,
            },
            None => false,
        },
        // Overlays
        "bloom-volume-overlay-enabled" => set_flag(&mut settings.volume_overlay_enabled, boolean),
        "bloom-volume-edge-enabled" => set_flag(&mut settings.volume_edge_enabled, boolean),
        "bloom-brightness-overlay-enabled" => {
            set_flag(&mut settings.brightness_overlay_enabled, boolean)
        }
        "bloom-brightness-edge-enabled" => set_flag(&mut settings.brightness_edge_enabled, boolean),
        // Readouts and deferred rows are not editable.
        _ => false,
    }
}

fn set_flag(field: &mut bool, value: Option<bool>) -> bool {
    match value {
        Some(value) => {
            *field = value;
            true
        }
        None => false,
    }
}

/// The four widget layouts the notch can show. Kept as four names instead of a
/// free-form editor so the row stays a chooser.
pub const STATUS_WIDGET_CHOICES: [&str; 4] = ["Both", "Left only", "Right only", "None"];

fn status_widgets_for(choice: &str) -> Option<serde_json::Value> {
    match choice {
        "Both" => Some(json!({ "left": ["cpu"], "right": ["net"] })),
        "Left only" => Some(json!({ "left": ["cpu"], "right": [] })),
        "Right only" => Some(json!({ "left": [], "right": ["net"] })),
        "None" => Some(json!({ "left": [], "right": [] })),
        _ => None,
    }
}

/// The label the notch tab shows for the stored widget layout.
pub fn status_widgets_label(settings: &Settings) -> &'static str {
    let left = settings
        .status_widgets
        .get("left")
        .and_then(|value| value.as_array())
        .is_some_and(|list| !list.is_empty());
    let right = settings
        .status_widgets
        .get("right")
        .and_then(|value| value.as_array())
        .is_some_and(|list| !list.is_empty());
    match (left, right) {
        (true, true) => "Both",
        (true, false) => "Left only",
        (false, true) => "Right only",
        (false, false) => "None",
    }
}

/// Every control across all five tabs, in display order.
pub fn all_control_bindings() -> Vec<ControlBinding> {
    use SettingsTab::{About, Appearance, General, Notch, Overlays};
    let bind = |tab, label, setting_key| ControlBinding {
        tab,
        label,
        setting_key,
    };
    vec![
        // General
        bind(General, "24-Hour Time", "bloom-time-format-24h"),
        bind(General, "Update Indicator", "bloom-show-update-indicator"),
        bind(General, "Low Battery Alert", "bloom-low-battery-threshold"),
        // Appearance
        bind(Appearance, "Theme Mode", "bloom-theme-mode"),
        bind(Appearance, "Theme Color", "bloom-theme-color"),
        bind(Appearance, "Background Opacity", "bloom-theme-opacity"),
        bind(Appearance, "Color Saturation", "bloom-theme-saturation"),
        bind(
            Appearance,
            "Background Brightness",
            "bloom-theme-brightness",
        ),
        bind(Appearance, "Screen Corners", "bloom-corners-enabled"),
        bind(Appearance, "UI and Font Scale", "bloom-scale"),
        // Notch
        bind(Notch, "Notch Behavior", "bloom-notch-mode"),
        bind(Notch, "Peek Delay", "bloom-notch-edge-delay"),
        bind(Notch, "Compact Quota Rows", "bloom-quota-compact"),
        bind(Notch, "Remember Last Panel", "bloom-notch-remember-panel"),
        bind(Notch, "Default Panel", "bloom-notch-default-panel"),
        bind(Notch, "Music Mode", "bloom-music-mode-enabled"),
        bind(Notch, "Music Compact Mode", "bloom-music-compact-notch"),
        bind(Notch, "Media Layout", "bloom-media-layout"),
        bind(Notch, "Ambient Glow", "bloom-media-ambience-enabled"),
        bind(Notch, "Compact Glow", "bloom-media-compact-glow-enabled"),
        bind(Notch, "Visualizer", "bloom-media-visualizer-enabled"),
        bind(Notch, "Album Art", "bloom-media-album-art-enabled"),
        bind(Notch, "Online Lyrics", "bloom-media-lyrics-online-enabled"),
        bind(Notch, "Keep Shelf Items", "bloom-shelf-persist"),
        bind(Notch, "Watch Quota Usage", "bloom-quota-watch-enabled"),
        bind(Notch, "Presentation Mode", "bloom-presentation-enabled"),
        bind(
            Notch,
            "Hide from Screen Capture",
            "bloom-wda-capture-exclusion",
        ),
        bind(Notch, "Status Widgets", "bloom-status-widgets"),
        // Overlays
        bind(Overlays, "Volume HUD", "bloom-volume-overlay-enabled"),
        bind(Overlays, "Volume Edge Hover", "bloom-volume-edge-enabled"),
        bind(
            Overlays,
            "Brightness HUD",
            "bloom-brightness-overlay-enabled",
        ),
        bind(
            Overlays,
            "Brightness Edge Hover",
            "bloom-brightness-edge-enabled",
        ),
        // About
        bind(About, "Bloom Version", "bloom-app-version"),
    ]
}

/// True when `key` is one this build documents and persists.
pub fn is_bound_key(key: &str) -> bool {
    KNOWN_KEYS.contains(&key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn edit_for(control: &Control) -> Option<EditValue> {
        match control {
            Control::Toggle { value, .. } => Some(EditValue::Toggle(!value)),
            Control::Choice { options, value, .. } => options
                .iter()
                .copied()
                .find(|option| option != value)
                .map(EditValue::Text),
            Control::Stepper {
                value,
                step,
                min,
                max,
                ..
            } => Some(EditValue::Number((value + step).clamp(*min, *max))),
            Control::Action { .. } | Control::Readout { .. } | Control::Deferred { .. } => None,
        }
    }

    #[test]
    fn settings_tabs_bind_every_control_to_a_known_key() {
        let bindings = all_control_bindings();

        // 1. Every binding writes a key the model owns and persists.
        for binding in &bindings {
            assert!(
                KNOWN_KEYS.contains(&binding.setting_key),
                "{:?} / {} binds {} which is not a known settings key",
                binding.tab,
                binding.label,
                binding.setting_key
            );
        }

        // 2. No key is bound twice, so two rows cannot fight over one value.
        let keys: BTreeSet<&str> = bindings.iter().map(|binding| binding.setting_key).collect();
        assert_eq!(keys.len(), bindings.len(), "a setting key is bound twice");

        // 3. All five tabs are represented.
        for tab in SettingsTab::ALL {
            assert!(
                bindings.iter().any(|binding| binding.tab == tab),
                "{tab:?} has no control bindings"
            );
        }

        // 4. Every control a tab actually renders has a binding on that tab.
        //    This is what keeps the rows and the binding list from drifting.
        let defaults = Settings::default();
        for tab in SettingsTab::ALL {
            let groups = tab.groups(&defaults);
            assert!(!groups.is_empty(), "{tab:?} renders no groups");
            for group in groups {
                for row in group.rows {
                    let Some(key) = row.control.setting_key() else {
                        continue;
                    };
                    assert!(
                        bindings
                            .iter()
                            .any(|binding| binding.tab == tab && binding.setting_key == key),
                        "{tab:?} renders {:?} bound to {key} with no ControlBinding",
                        row.label
                    );
                }
            }
        }

        // 5. Applying one edit per editable control mutates `Settings` and the
        //    3.11 JSON round trip keeps every value.
        let mut settings = Settings::default();
        let mut applied = 0;
        for tab in SettingsTab::ALL {
            for group in tab.groups(&settings.clone()) {
                for row in group.rows {
                    let (Some(key), Some(edit)) =
                        (row.control.setting_key(), edit_for(&row.control))
                    else {
                        continue;
                    };
                    if apply_edit(&mut settings, key, edit) {
                        applied += 1;
                    }
                }
            }
        }
        assert!(applied >= 25, "only {applied} controls accepted an edit");

        let json = settings.to_json_string_pretty();
        let reparsed = Settings::from_json_str(&json).expect("edited settings re-parse");
        assert_eq!(
            reparsed.to_json_value(),
            settings.to_json_value(),
            "an edit did not survive the settings JSON round trip"
        );

        // Concrete mutations, not just "something changed".
        assert_eq!(settings.theme_mode, ThemeMode::Light);
        assert_eq!(settings.media_layout, MediaLayout::Compact);
        assert_eq!(settings.notch_mode, NotchMode::Smart);
        assert_eq!(
            settings.status_widgets,
            status_widgets_for("Left only").unwrap()
        );

        let changed = settings
            .to_json_value()
            .as_object()
            .expect("settings object")
            .iter()
            .filter(|(key, value)| Settings::default().to_json_value()[*key] != **value)
            .count();
        assert!(
            changed >= 20,
            "only {changed} keys changed, edits did not bind"
        );
    }

    #[test]
    fn settings_tabs_reject_values_the_model_would_not_store() {
        let mut settings = Settings::default();
        assert!(!apply_edit(
            &mut settings,
            "bloom-app-version",
            EditValue::Text("9")
        ));
        assert!(!apply_edit(
            &mut settings,
            "not-a-bloom-key",
            EditValue::Toggle(true)
        ));
        assert!(!apply_edit(
            &mut settings,
            "bloom-theme-mode",
            EditValue::Text("sepia")
        ));
        assert!(!apply_edit(
            &mut settings,
            "bloom-theme-color",
            EditValue::Text("blue")
        ));
        assert!(!apply_edit(
            &mut settings,
            "bloom-time-format-24h",
            EditValue::Number(1.0)
        ));
        assert_eq!(settings, Settings::default());

        // Clamping still lands inside the model's own ranges.
        assert!(apply_edit(
            &mut settings,
            "bloom-scale",
            EditValue::Number(4.0)
        ));
        assert_eq!(settings.scale, 1.3);
        assert!(apply_edit(
            &mut settings,
            "bloom-notch-edge-delay",
            EditValue::Number(-40.0)
        ));
        assert_eq!(settings.notch_edge_delay, 0);
    }

    #[test]
    fn settings_tabs_cover_the_documented_control_keys() {
        // The keys the plan names for P6, each present exactly once.
        let required = [
            "bloom-time-format-24h",
            "bloom-show-update-indicator",
            "bloom-low-battery-threshold",
            "bloom-theme-mode",
            "bloom-theme-color",
            "bloom-theme-opacity",
            "bloom-theme-saturation",
            "bloom-theme-brightness",
            "bloom-corners-enabled",
            "bloom-scale",
            "bloom-notch-mode",
            "bloom-notch-edge-delay",
            "bloom-quota-compact",
            "bloom-notch-remember-panel",
            "bloom-notch-default-panel",
            "bloom-music-mode-enabled",
            "bloom-music-compact-notch",
            "bloom-media-layout",
            "bloom-media-ambience-enabled",
            "bloom-media-compact-glow-enabled",
            "bloom-media-visualizer-enabled",
            "bloom-media-album-art-enabled",
            "bloom-media-lyrics-online-enabled",
            "bloom-shelf-persist",
            "bloom-quota-watch-enabled",
            "bloom-presentation-enabled",
            "bloom-wda-capture-exclusion",
            "bloom-status-widgets",
            "bloom-volume-overlay-enabled",
            "bloom-volume-edge-enabled",
            "bloom-brightness-overlay-enabled",
            "bloom-brightness-edge-enabled",
            "bloom-app-version",
        ];
        let bindings = all_control_bindings();
        for key in required {
            assert_eq!(
                bindings
                    .iter()
                    .filter(|binding| binding.setting_key == key)
                    .count(),
                1,
                "{key} must be bound exactly once"
            );
        }
    }
}
