//! The Settings window's rows, as data the window turns into GPUI elements.
//!
//! Each tab module answers one question: given the typed [`Settings`], which
//! rows does this tab show, in which order, with which control? The window owns
//! layout, listeners, and the `Entity<TextField>`; this layer owns the binding
//! between a row and a `tidemark-` key, so a control cannot exist without a key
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
            SettingsTab::Agents => "Agents",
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

    /// The sidebar icon, from the shared `assets/icons` set: a wrench for
    /// General, layers for Agents, and the only new drawing, a Lucide-style
    /// info circle for About.
    pub fn icon(self) -> &'static str {
        match self {
            SettingsTab::General => "wrench",
            SettingsTab::Agents => "layers",
            SettingsTab::About => "info",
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
/// something. Only wired actions exist here: every variant needs a hook, so
/// the window never renders an `Unavailable` row. The window cannot spawn a
/// process or write the settings file, because `ui/` has no `platform/`
/// access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabAction {
    Restart,
    Quit,
}

impl TabAction {
    pub fn label(self) -> &'static str {
        match self {
            TabAction::Restart => "Restart Tidemark",
            TabAction::Quit => "Quit Tidemark",
        }
    }

    pub fn is_destructive(self) -> bool {
        matches!(self, TabAction::Quit)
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
    /// One agent's visibility checkbox. Checked means visible; the setting
    /// still stores hidden ids, so flipping one agent leaves the rest alone.
    AgentToggle {
        agent: &'static str,
        visible: bool,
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
}

impl Control {
    pub fn setting_key(&self) -> Option<&'static str> {
        match self {
            Control::Toggle { key, .. }
            | Control::Choice { key, .. }
            | Control::Stepper { key, .. } => Some(key),
            Control::AgentToggle { .. } => Some("tidemark-quota-hidden-agents"),
            Control::Action { .. } => None,
        }
    }

    pub fn display_value(&self) -> String {
        match self {
            Control::Toggle { value, .. } | Control::AgentToggle { visible: value, .. } => {
                if *value { "On" } else { "Off" }.to_string()
            }
            Control::Choice { value, .. } => (*value).to_string(),
            Control::Stepper {
                value, decimals, ..
            } => {
                let precision = *decimals as usize;
                format!("{value:.precision$}")
            }
            Control::Action { .. } => String::new(),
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
    /// One line above the card, for the caption a repeated row subtitle used
    /// to carry. Empty on groups whose rows explain themselves.
    pub caption: &'static str,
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

/// A new value for one `tidemark-` key, in the shape the control produces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditValue {
    Toggle(bool),
    /// Flip one agent's visibility. Checked means visible; only `agent` moves.
    Agent {
        agent: &'static str,
        visible: bool,
    },
    Number(f64),
    Text(&'static str),
}

/// Writes one edit into `settings`. Returns false for an unknown key or a
/// value the model would reject, so the caller can keep the status line
/// honest instead of claiming a change that did not happen. Keys with no row
/// (the stored update preferences, the build version) round-trip through the
/// model, never through an edit.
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
        "tidemark-time-format-24h" => set_flag(&mut settings.time_format_24h, boolean),
        "tidemark-quota-compact" => set_flag(&mut settings.quota_compact, boolean),
        "tidemark-quota-pinned" => set_flag(&mut settings.quota_pinned, boolean),
        "tidemark-quota-hidden-agents" => match value {
            EditValue::Agent { agent, visible } => {
                if visible {
                    settings
                        .quota_hidden_agents
                        .retain(|id| id.as_str() != agent);
                } else if !settings
                    .quota_hidden_agents
                    .iter()
                    .any(|id| id.as_str() == agent)
                {
                    settings.quota_hidden_agents.push(agent.to_string());
                }
                true
            }
            _ => false,
        },
        "tidemark-theme-opacity" => match number {
            Some(number) => {
                settings.theme_opacity = number as f32;
                settings.theme_opacity = settings.theme_opacity.clamp(0.1, 1.0);
                true
            }
            None => false,
        },
        // Anything else (stored preferences with no row, actions) is not editable.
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

/// Every control across the General and Agents tabs, in display order. About
/// shows the version in its header block, not a bound row.
pub fn all_control_bindings() -> Vec<ControlBinding> {
    use SettingsTab::{Agents, General};
    let bind = |tab, label, setting_key| ControlBinding {
        tab,
        label,
        setting_key,
    };
    vec![
        // General
        bind(General, "24-hour time", "tidemark-time-format-24h"),
        // Agents: one binding for the eleven visibility checkboxes.
        bind(Agents, "Hidden agents", "tidemark-quota-hidden-agents"),
        bind(Agents, "Keep popover open", "tidemark-quota-pinned"),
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
            Control::AgentToggle { agent, visible } => Some(EditValue::Agent {
                agent,
                visible: !*visible,
            }),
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
            Control::Action { .. } => None,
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

        // 3. General and Agents bind every key they render. About shows the
        //    version in its header block, not a bound row.
        for tab in [SettingsTab::General, SettingsTab::Agents] {
            assert!(
                bindings.iter().any(|binding| binding.tab == tab),
                "{tab:?} has no control bindings"
            );
        }
        assert!(
            !bindings
                .iter()
                .any(|binding| binding.tab == SettingsTab::About),
            "About must bind no keys: the version lives in the header block"
        );

        // 4. Every control a tab actually renders has a binding on that tab.
        //    About renders no groups at all.
        let defaults = Settings::default();
        assert!(SettingsTab::About.groups(&defaults).is_empty());
        for tab in [SettingsTab::General, SettingsTab::Agents] {
            for group in tab.groups(&defaults) {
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
        assert!(applied >= 3, "only {applied} controls accepted an edit");

        let json = settings.to_json_string_pretty();
        let reparsed = Settings::from_json_str(&json).expect("edited settings re-parse");
        assert_eq!(
            reparsed.to_json_value(),
            settings.to_json_value(),
            "an edit did not survive the settings JSON round trip"
        );

        // Concrete mutations, not just "something changed".
        assert!(settings.quota_pinned);
        assert!(settings.time_format_24h);
    }

    #[test]
    fn settings_tabs_reject_values_the_model_would_not_store() {
        let mut settings = Settings::default();
        assert!(!apply_edit(
            &mut settings,
            "tidemark-app-version",
            EditValue::Text("9")
        ));
        assert!(!apply_edit(
            &mut settings,
            "not-a-tidemark-key",
            EditValue::Toggle(true)
        ));
        assert!(!apply_edit(
            &mut settings,
            "tidemark-time-format-24h",
            EditValue::Number(1.0)
        ));
        assert_eq!(settings, Settings::default());

        // Clamping still lands inside the model's own range.
        assert!(apply_edit(
            &mut settings,
            "tidemark-theme-opacity",
            EditValue::Number(4.0)
        ));
        assert!((settings.theme_opacity - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn settings_labels_use_sentence_case() {
        // Sentence case: one leading capital, later words start lowercase or
        // with a digit. "Tidemark" and the agent display names are proper nouns.
        use crate::model::quota::{agent_name, QUOTA_AGENT_IDS};
        let agents: Vec<&str> = QUOTA_AGENT_IDS.iter().map(|id| agent_name(id)).collect();
        let mut labels = Vec::new();
        let defaults = Settings::default();
        for tab in SettingsTab::ALL {
            labels.push(tab.label());
            for group in tab.groups(&defaults) {
                for row in &group.rows {
                    labels.push(row.label);
                }
            }
        }
        for action in [TabAction::Restart, TabAction::Quit] {
            labels.push(action.label());
        }
        for binding in all_control_bindings() {
            labels.push(binding.label);
        }

        for label in &labels {
            if agents.contains(label) {
                continue;
            }
            let mut chars = label.chars();
            let Some(first) = chars.next() else {
                panic!("empty settings label");
            };
            assert!(
                first.is_uppercase() || first.is_numeric(),
                "label {label:?} must start with a capital or digit"
            );
            // Skip the first token; every later token must start lowercase,
            // with a digit, or be non-alphabetic ("&"). "Tidemark" stays capital.
            let mut tokens = label.split([' ', '-']).skip(1);
            for token in &mut tokens {
                let token = token.trim_matches(|c: char| !c.is_alphabetic());
                if token.is_empty() || token == "Tidemark" {
                    continue;
                }
                let Some(head) = token.chars().next() else {
                    continue;
                };
                assert!(
                    head.is_lowercase() || head.is_numeric(),
                    "label {label:?} is not sentence case (see {token:?})"
                );
            }
        }

        // Spot the exact strings the AccessKit tree must mirror.
        for expected in [
            "24-hour time",
            "Claude",
            "Kiro",
            "Qoder",
            "Keep popover open",
            "Restart Tidemark",
            "Quit Tidemark",
            "Agents",
        ] {
            assert!(
                labels.contains(&expected),
                "expected sentence-case label {expected:?} in {labels:?}"
            );
        }
        // Old title-case strings and every removed row must be gone.
        for retired in [
            "24-Hour Time",
            "Update Indicator",
            "Automatic Updates",
            "Hidden Agents",
            "Keep Popover Open",
            "Quota-Ready Watch",
            "Quota-ready watch",
            "Tidemark Version",
            "Export Settings",
            "Import Settings",
            "Reset to Defaults",
            "Update indicator",
            "Automatic updates",
            "Tidemark version",
            "Export settings",
            "Import settings",
            "Reset to defaults",
            "Agents & Watch",
            "Agents & watch",
            "Popover opacity",
        ] {
            assert!(
                !labels.contains(&retired),
                "retired title-case label {retired:?} still present"
            );
        }
    }

    #[test]
    fn stored_update_preferences_have_no_rows_but_survive_round_trip() {
        // The update keys live in the model and the settings file, but no tab
        // renders them: they must survive a load/save cycle untouched.
        let settings = Settings::from_json_str(
            r#"{"tidemark-auto-update":"true","tidemark-show-update-indicator":"false"}"#,
        )
        .expect("stored settings");
        let rendered: Vec<_> = SettingsTab::General
            .groups(&settings)
            .into_iter()
            .flat_map(|group| group.rows)
            .filter_map(|row| row.control.setting_key())
            .collect();
        assert!(
            !rendered.contains(&"tidemark-auto-update"),
            "tidemark-auto-update must not render a row"
        );
        assert!(
            !rendered.contains(&"tidemark-show-update-indicator"),
            "tidemark-show-update-indicator must not render a row"
        );
        // Key-less edits for the stored keys stay rejected.
        let mut edited = settings.clone();
        assert!(!apply_edit(
            &mut edited,
            "tidemark-auto-update",
            EditValue::Toggle(true)
        ));
        assert_eq!(edited, settings);
        assert_eq!(
            settings.to_json_value()["tidemark-auto-update"],
            serde_json::json!("true")
        );
        assert_eq!(
            settings.to_json_value()["tidemark-show-update-indicator"],
            serde_json::json!("false")
        );
    }

    #[test]
    fn retired_watch_key_has_no_row_but_survives_round_trip() {
        let settings = Settings::from_json_str(r#"{"tidemark-quota-watch-enabled":"true"}"#)
            .expect("stored settings");
        assert_eq!(
            settings.extras["tidemark-quota-watch-enabled"],
            serde_json::json!("true")
        );
        let rendered: Vec<_> = SettingsTab::ALL
            .into_iter()
            .flat_map(|tab| tab.groups(&settings))
            .flat_map(|group| group.rows)
            .filter_map(|row| row.control.setting_key())
            .collect();
        assert!(
            !rendered.contains(&"tidemark-quota-watch-enabled"),
            "tidemark-quota-watch-enabled must not render a row"
        );
        assert!(!apply_edit(
            &mut settings.clone(),
            "tidemark-quota-watch-enabled",
            EditValue::Toggle(true)
        ));
        assert_eq!(
            settings.to_json_value()["tidemark-quota-watch-enabled"],
            serde_json::json!("true")
        );
    }

    #[test]
    fn settings_agent_visibility_flips_only_the_chosen_agent() {
        use crate::model::quota::QUOTA_AGENT_IDS;

        // The first group renders one checkbox per roster agent, each without
        // a repeated subtitle: the single group title says it once.
        let settings = Settings::default();
        let agents = SettingsTab::Agents
            .groups(&settings)
            .into_iter()
            .find(|group| group.rows.len() == QUOTA_AGENT_IDS.len())
            .expect("Agents group");
        assert_eq!(agents.title, "Show in the pill");
        assert!(agents.caption.is_empty());
        assert_eq!(agents.rows.len(), QUOTA_AGENT_IDS.len());
        for row in &agents.rows {
            let Control::AgentToggle { agent, visible } = row.control else {
                panic!("Agents row {:?} is not a visibility checkbox", row.label);
            };
            assert!(visible, "{agent} should start visible");
            assert!(QUOTA_AGENT_IDS.contains(&agent));
            assert!(row.desc.is_empty(), "{agent} repeats the group caption");
        }

        // Checked means visible: hiding one agent leaves the rest alone, and
        // showing it again restores the exact prior list through the same
        // hidden-list key the pill already reads.
        let mut settings = Settings {
            quota_hidden_agents: vec!["kiro".into(), "qoder".into()],
            ..Settings::default()
        };
        assert!(apply_edit(
            &mut settings,
            "tidemark-quota-hidden-agents",
            EditValue::Agent {
                agent: "kiro",
                visible: true,
            }
        ));
        assert_eq!(settings.quota_hidden_agents, vec!["qoder".to_string()]);
        assert!(apply_edit(
            &mut settings,
            "tidemark-quota-hidden-agents",
            EditValue::Agent {
                agent: "claude",
                visible: false,
            }
        ));
        assert_eq!(
            settings.quota_hidden_agents,
            vec!["qoder".to_string(), "claude".to_string()]
        );
        // A wrong shape for the same key stays rejected.
        assert!(!apply_edit(
            &mut settings,
            "tidemark-quota-hidden-agents",
            EditValue::Toggle(true)
        ));
    }
}
