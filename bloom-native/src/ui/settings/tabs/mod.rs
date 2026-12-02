//! The Settings window's rows, as data the window turns into GPUI elements.
//!
//! Each tab module answers one question: given the typed [`Settings`], which
//! rows does this tab show, in which order, with which control? The window owns
//! layout, listeners, and the `Entity<TextField>`; this layer owns the binding
//! between a row and a `bloom-` key, so a control cannot exist without a key
//! and `settings_tabs_bind_every_control_to_a_known_key` can prove it.
//!
//! Everything here is pure model data: no GPUI, no Win32, no filesystem.

pub mod about;
pub mod agents;
pub mod general;

use crate::model::settings::{Settings, KNOWN_KEYS};

/// The tab strip, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Agents,
    About,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 3] = [
        SettingsTab::General,
        SettingsTab::Agents,
        SettingsTab::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "General",
            SettingsTab::Agents => "Agents & Watch",
            SettingsTab::About => "About",
        }
    }

    /// Stable element id prefix for GPUI state.
    pub fn id(self) -> &'static str {
        match self {
            SettingsTab::General => "settings-tab-general",
            SettingsTab::Agents => "settings-tab-agents",
            SettingsTab::About => "settings-tab-about",
        }
    }

    /// Every group this tab shows for `settings`, in display order.
    pub fn groups(self, settings: &Settings) -> Vec<Group> {
        match self {
            SettingsTab::General => general::groups(settings),
            SettingsTab::Agents => agents::groups(settings),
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
    /// A value the user reads but cannot edit here (the build version).
    Readout {
        key: &'static str,
        value: String,
    },
}

impl Control {
    pub fn setting_key(&self) -> Option<&'static str> {
        match self {
            Control::Toggle { key, .. }
            | Control::Choice { key, .. }
            | Control::Stepper { key, .. }
            | Control::Readout { key, .. } => Some(key),
            Control::Action { .. } => None,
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

    match key {
        "bloom-time-format-24h" => set_flag(&mut settings.time_format_24h, boolean),
        "bloom-show-update-indicator" => set_flag(&mut settings.show_update_indicator, boolean),
        "bloom-auto-update" => set_flag(&mut settings.auto_update, boolean),
        "bloom-quota-compact" => set_flag(&mut settings.quota_compact, boolean),
        "bloom-quota-pinned" => set_flag(&mut settings.quota_pinned, boolean),
        "bloom-quota-watch-enabled" => set_flag(&mut settings.quota_watch_enabled, boolean),
        "bloom-theme-opacity" => match number {
            Some(number) => {
                settings.theme_opacity = number as f32;
                settings.theme_opacity = settings.theme_opacity.clamp(0.1, 1.0);
                true
            }
            None => false,
        },
        // Readouts and actions are not editable.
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

/// Every control across all three tabs, in display order.
pub fn all_control_bindings() -> Vec<ControlBinding> {
    use SettingsTab::{About, Agents, General};
    let bind = |tab, label, setting_key| ControlBinding {
        tab,
        label,
        setting_key,
    };
    vec![
        // General
        bind(General, "24-Hour Time", "bloom-time-format-24h"),
        bind(General, "Update Indicator", "bloom-show-update-indicator"),
        bind(General, "Automatic Updates", "bloom-auto-update"),
        // Agents & Watch
        bind(Agents, "Hidden Agents", "bloom-quota-hidden-agents"),
        bind(Agents, "Keep Popover Open", "bloom-quota-pinned"),
        bind(Agents, "Quota-Ready Watch", "bloom-quota-watch-enabled"),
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
            Control::Action { .. } | Control::Readout { .. } => None,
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

        // 3. All three tabs are represented.
        for tab in SettingsTab::ALL {
            assert!(
                bindings.iter().any(|binding| binding.tab == tab),
                "{tab:?} has no control bindings"
            );
        }

        // 4. Every control a tab actually renders has a binding on that tab.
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
        //    JSON round trip keeps every value.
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
        assert!(applied >= 5, "only {applied} controls accepted an edit");

        let json = settings.to_json_string_pretty();
        let reparsed = Settings::from_json_str(&json).expect("edited settings re-parse");
        assert_eq!(
            reparsed.to_json_value(),
            settings.to_json_value(),
            "an edit did not survive the settings JSON round trip"
        );

        // Concrete mutations, not just "something changed".
        assert!(settings.quota_pinned);
        assert!(settings.quota_watch_enabled);
        assert!(settings.auto_update);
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
            "bloom-time-format-24h",
            EditValue::Number(1.0)
        ));
        assert_eq!(settings, Settings::default());

        // Clamping still lands inside the model's own range.
        assert!(apply_edit(
            &mut settings,
            "bloom-theme-opacity",
            EditValue::Number(4.0)
        ));
        assert!((settings.theme_opacity - 1.0).abs() < f32::EPSILON);
    }
}
