//! Typed, user-editable settings.
//!
//! `%APPDATA%\com.sehaz.tidemark\settings.json` is a flat object of `tidemark-`
//! prefixed keys. Nearly every value is a string (`"true"`, `"0.80"`), which is
//! how the shipping frontend mirrors them into `localStorage`; newer and
//! external writers may also store raw JSON bools and numbers. This module
//! parses both forms, writes back the string form, and keeps every key it does
//! not know — dock keys, weather cache, extension state — verbatim in
//! [`Settings::extras`], because a partial save must never delete another
//! surface's setting.
//!
//! Pure model layer: no I/O, no threads, no Win32.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{json, Map, Value};

use super::quota::parse_hidden_agents;

pub const TIDEMARK_BUILD_VERSION: &str = "5.0.0-dev";

/// The keys this build reads and writes. Everything else is preserved in
/// [`Settings::extras`], including every setting the old notch shell owned:
/// moving it there keeps the value on disk instead of deleting it.
pub const KNOWN_KEYS: [&str; 11] = [
    "tidemark-quota-hidden-agents",
    "tidemark-quota-compact",
    "tidemark-quota-pinned",
    "tidemark-quota-watch-enabled",
    "tidemark-theme-opacity",
    "tidemark-auto-update",
    "tidemark-show-update-indicator",
    "tidemark-announcement-dismissed",
    "tidemark-time-format-24h",
    "tidemark-first-run",
    "tidemark-app-version",
];

/// True for the keys this model owns. Everything else belongs to `extras`.
pub fn is_known_key(key: &str) -> bool {
    KNOWN_KEYS.contains(&key)
}

/// A settings file that could not be read as a JSON object. The caller must
/// keep the old file and show the reason; guessing defaults silently would let
/// the next save overwrite every preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsParseError {
    Empty,
    NotAnObject,
    Json(String),
}

impl fmt::Display for SettingsParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingsParseError::Empty => f.write_str("settings file is empty"),
            SettingsParseError::NotAnObject => f.write_str("settings file is not a JSON object"),
            SettingsParseError::Json(message) => write!(f, "invalid settings JSON: {message}"),
        }
    }
}

impl std::error::Error for SettingsParseError {}

/// Every key this build owns, typed. Booleans and numbers are held as their
/// natural Rust types and serialized back to the strings the frontend expects.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// `tidemark-quota-hidden-agents`. Stored as hidden ids, so a new agent still
    /// appears for existing users.
    pub quota_hidden_agents: Vec<String>,
    /// `tidemark-quota-compact`: the strip shows rings only, without the label.
    pub quota_compact: bool,
    /// `tidemark-quota-pinned`: the popover stays open until it is dismissed.
    pub quota_pinned: bool,
    /// `tidemark-quota-watch-enabled`: the Quota-Ready Watch UI is offered.
    pub quota_watch_enabled: bool,
    /// `tidemark-theme-opacity`: the popover surface's alpha, 0.1..=1.0.
    pub theme_opacity: f32,
    // System, kept because the tray, About tab, and update dot read them.
    pub auto_update: bool,
    pub show_update_indicator: bool,
    pub announcement_dismissed: String,
    pub time_format_24h: bool,
    // Internal
    pub first_run: String,
    pub app_version: String,
    /// Unknown, legacy, dock, and extension keys, kept verbatim.
    pub extras: BTreeMap<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            quota_hidden_agents: Vec::new(),
            quota_compact: false,
            quota_pinned: false,
            quota_watch_enabled: false,
            theme_opacity: 0.96,

            auto_update: false,
            show_update_indicator: true,
            announcement_dismissed: String::new(),
            time_format_24h: false,

            first_run: String::new(),
            app_version: String::new(),

            extras: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Parses the file text. A UTF-8 BOM written by Notepad is stripped first;
    /// anything else that is not a JSON object is an error, never a silent
    /// empty map.
    pub fn from_json_str(raw: &str) -> Result<Self, SettingsParseError> {
        let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        if text.trim().is_empty() {
            return Err(SettingsParseError::Empty);
        }
        let value: Value = serde_json::from_str(text)
            .map_err(|error| SettingsParseError::Json(error.to_string()))?;
        let object = match value {
            Value::Object(object) => object,
            _ => return Err(SettingsParseError::NotAnObject),
        };
        Ok(Self::from_object(&object))
    }

    fn from_object(object: &Map<String, Value>) -> Self {
        let get = |key: &str| object.get(key);
        let flag = |key: &str, default: bool| get(key).and_then(as_bool).unwrap_or(default);
        let text = |key: &str, default: &str| {
            get(key)
                .and_then(Value::as_str)
                .unwrap_or(default)
                .to_string()
        };

        let extras = object
            .iter()
            .filter(|(key, _)| !is_known_key(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();

        Settings {
            quota_hidden_agents: parse_hidden_agents(get("tidemark-quota-hidden-agents")),
            quota_compact: flag("tidemark-quota-compact", false),
            quota_pinned: flag("tidemark-quota-pinned", false),
            quota_watch_enabled: flag("tidemark-quota-watch-enabled", false),
            theme_opacity: clamp_f32(get("tidemark-theme-opacity"), 0.1, 1.0, 0.96),

            auto_update: flag("tidemark-auto-update", false),
            show_update_indicator: flag("tidemark-show-update-indicator", true),
            announcement_dismissed: text("tidemark-announcement-dismissed", ""),
            time_format_24h: flag("tidemark-time-format-24h", false),

            first_run: text("tidemark-first-run", ""),
            app_version: text("tidemark-app-version", ""),

            extras,
        }
    }

    /// Every known key in the frontend's string form, plus `extras` verbatim.
    pub fn to_json_value(&self) -> Value {
        let value = json!({
            // The shipping app keeps this list as a JSON string inside the
            // JSON value, so the same write shape stays readable there.
            "tidemark-quota-hidden-agents": hidden_agents_json(&self.quota_hidden_agents),
            "tidemark-quota-compact": bool_str(self.quota_compact),
            "tidemark-quota-pinned": bool_str(self.quota_pinned),
            "tidemark-quota-watch-enabled": bool_str(self.quota_watch_enabled),
            "tidemark-theme-opacity": float_str(self.theme_opacity),

            "tidemark-auto-update": bool_str(self.auto_update),
            "tidemark-show-update-indicator": bool_str(self.show_update_indicator),
            "tidemark-announcement-dismissed": self.announcement_dismissed,
            "tidemark-time-format-24h": bool_str(self.time_format_24h),

            "tidemark-first-run": self.first_run,
            "tidemark-app-version": self.app_version,
        });
        let mut map = match value {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        for (key, extra) in &self.extras {
            map.insert(key.clone(), extra.clone());
        }
        Value::Object(map)
    }

    pub fn to_json_string_pretty(&self) -> String {
        serde_json::to_string_pretty(&self.to_json_value()).unwrap_or_else(|_| "{}".to_string())
    }

    /// One entry per [`KNOWN_KEYS`] entry, in the documented string form.
    pub fn default_map() -> BTreeMap<&'static str, Value> {
        let value = Settings::default().to_json_value();
        let object = value.as_object().cloned().unwrap_or_default();
        KNOWN_KEYS
            .iter()
            .map(|key| (*key, object.get(*key).cloned().unwrap_or(Value::Null)))
            .collect()
    }

    /// `tidemark-quota-hidden-agents` as the display filter the pill applies.
    pub fn hidden_agents(&self) -> Vec<String> {
        self.quota_hidden_agents.clone()
    }

    /// Replaces the hidden set, keeping the first occurrence of each id.
    pub fn set_hidden_agents(&mut self, ids: Vec<String>) {
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !id.is_empty() && !unique.contains(&id) {
                unique.push(id);
            }
        }
        self.quota_hidden_agents = unique;
    }
}

/// The JSON-encoded list the frontend wrote into the string-valued key.
fn hidden_agents_json(ids: &[String]) -> String {
    serde_json::to_string(ids).unwrap_or_else(|_| "[]".to_string())
}

fn as_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn clamp_f32(value: Option<&Value>, low: f32, high: f32, default: f32) -> f32 {
    match value.and_then(as_f64) {
        Some(number) if number.is_finite() => (number as f32).clamp(low, high),
        _ => default,
    }
}

fn bool_str(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

/// `1.0` stays `"1.0"` so the frontend's numeric readers keep a decimal point.
fn float_str(value: f32) -> String {
    let value = f64::from(value);
    if value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn settings_known_keys_have_defaults() {
        assert_eq!(KNOWN_KEYS.len(), 11);
        let unique: BTreeSet<&str> = KNOWN_KEYS.iter().copied().collect();
        assert_eq!(unique.len(), 11, "known keys must be unique");

        let defaults = Settings::default_map();
        assert_eq!(defaults.len(), 11);
        for key in KNOWN_KEYS {
            assert!(defaults.contains_key(key), "no default for {key}");
        }

        // The empty object reads as defaults, and the defaults survive a full
        // write/read cycle without changing a single value.
        let from_empty = Settings::from_json_str("{}").expect("empty object");
        assert_eq!(from_empty, Settings::default());

        let text = serde_json::to_string(&defaults).expect("defaults serialize");
        let parsed = Settings::from_json_str(&text).expect("defaults parse");
        assert_eq!(parsed, Settings::default());
        assert_eq!(parsed.to_json_value(), Settings::default().to_json_value());
        assert_eq!(
            parsed.to_json_value().as_object().map(Map::len),
            Some(11),
            "a default settings write carries all known keys"
        );
    }

    #[test]
    fn settings_reads_the_live_hidden_agents_string() {
        // The exact shape the shipping app leaves on disk: a JSON array,
        // encoded as the string value of a JSON key.
        let live = r#"{
            "tidemark-quota-hidden-agents": "[\"kiro\",\"copilot\",\"devin\",\"commandcode\",\"qoder\"]",
            "tidemark-quota-compact": "true",
            "tidemark-quota-pinned": "false",
            "tidemark-quota-watch-enabled": "true",
            "tidemark-theme-opacity": "0.75",
            "tidemark-notch-mode": "smart"
        }"#;
        let settings = Settings::from_json_str(live).expect("live settings parse");
        assert_eq!(
            settings.quota_hidden_agents,
            vec!["kiro", "copilot", "devin", "commandcode", "qoder"]
        );
        assert!(settings.quota_compact);
        assert!(!settings.quota_pinned);
        assert!(settings.quota_watch_enabled);
        assert!((settings.theme_opacity - 0.75).abs() < f32::EPSILON);
        // A key this build no longer owns stays on disk untouched.
        assert_eq!(settings.extras["tidemark-notch-mode"], json!("smart"));

        // And the write keeps the string form the frontend reads.
        let written = settings.to_json_value();
        assert_eq!(
            written["tidemark-quota-hidden-agents"],
            json!("[\"kiro\",\"copilot\",\"devin\",\"commandcode\",\"qoder\"]")
        );
        assert_eq!(written["tidemark-quota-compact"], json!("true"));
        assert_eq!(written["tidemark-theme-opacity"], json!("0.75"));
        assert_eq!(written["tidemark-notch-mode"], json!("smart"));
    }

    #[test]
    fn settings_accepts_an_hidden_agents_array_too() {
        let raw = r#"{"tidemark-quota-hidden-agents":["kiro","qoder"]}"#;
        let settings = Settings::from_json_str(raw).expect("array form parses");
        assert_eq!(settings.quota_hidden_agents, vec!["kiro", "qoder"]);
        // A write normalises back to the string form, so a round trip lands on
        // one shape regardless of which form the file arrived in.
        let reparsed = Settings::from_json_str(&settings.to_json_value().to_string())
            .expect("normalised form parses");
        assert_eq!(reparsed.quota_hidden_agents, settings.quota_hidden_agents);
    }

    #[test]
    fn settings_accepts_string_and_json_values() {
        let raw = r#"{"tidemark-quota-compact":true,"tidemark-quota-watch-enabled":"false","tidemark-theme-opacity":0.9}"#;
        let settings = Settings::from_json_str(raw).expect("mixed forms parse");
        assert!(settings.quota_compact);
        assert!(!settings.quota_watch_enabled);
        assert!((settings.theme_opacity - 0.9).abs() < 1e-6);
        assert_eq!(
            settings.to_json_value()["tidemark-quota-compact"],
            json!("true")
        );
    }

    #[test]
    fn settings_clamps_numeric_ranges() {
        let raw = json!({ "tidemark-theme-opacity": "1.4" }).to_string();
        let settings = Settings::from_json_str(&raw).expect("clamps parse");
        assert!((settings.theme_opacity - 1.0).abs() < f32::EPSILON);

        let raw = json!({ "tidemark-theme-opacity": 0.05 }).to_string();
        let settings = Settings::from_json_str(&raw).expect("bad values fall back");
        assert!((settings.theme_opacity - 0.1).abs() < f32::EPSILON);

        let raw = json!({ "tidemark-theme-opacity": "not a number" }).to_string();
        let settings = Settings::from_json_str(&raw).expect("non-numbers fall back");
        assert!((settings.theme_opacity - 0.96).abs() < f32::EPSILON);
    }

    #[test]
    fn settings_hidden_set_dedupes_and_drops_empty_ids() {
        let mut settings = Settings::default();
        settings.set_hidden_agents(vec![
            "kiro".into(),
            String::new(),
            "kiro".into(),
            "qoder".into(),
        ]);
        assert_eq!(settings.quota_hidden_agents, vec!["kiro", "qoder"]);
        assert_eq!(settings.hidden_agents(), vec!["kiro", "qoder"]);
    }

    #[test]
    fn settings_strips_bom_and_rejects_corrupt_json() {
        let with_bom = "\u{feff}{\"tidemark-quota-compact\":\"true\"}";
        assert!(
            Settings::from_json_str(with_bom)
                .expect("bom")
                .quota_compact
        );

        assert_eq!(Settings::from_json_str(""), Err(SettingsParseError::Empty));
        assert_eq!(
            Settings::from_json_str("  \n\t"),
            Err(SettingsParseError::Empty)
        );
        assert_eq!(
            Settings::from_json_str("[]"),
            Err(SettingsParseError::NotAnObject)
        );
        assert!(matches!(
            Settings::from_json_str(
                r#"{"tidemark-quota-compact": "true", "tidemark-theme-opacity":"#
            ),
            Err(SettingsParseError::Json(_))
        ));
    }

    #[test]
    fn settings_preserves_every_unknown_key_verbatim() {
        let raw = r#"{
            "tidemark-shelf-ocr-enabled": "true",
            "tidemark-weather-cached-temp": 27,
            "tidemark-extension-config": {"enabled": true, "slots": [1, 2]},
            "tidemark-quota-compact": "true"
        }"#;
        let settings = Settings::from_json_str(raw).expect("extras parse");
        assert_eq!(
            settings.extras["tidemark-weather-cached-temp"],
            json!(27),
            "a numeric unknown key must not become a string"
        );
        assert_eq!(
            settings.extras["tidemark-extension-config"],
            json!({"enabled": true, "slots": [1, 2]})
        );

        let written = settings.to_json_value();
        assert_eq!(written["tidemark-shelf-ocr-enabled"], json!("true"));
        assert_eq!(written["tidemark-weather-cached-temp"], json!(27));
        assert_eq!(
            written["tidemark-extension-config"],
            json!({"enabled": true, "slots": [1, 2]})
        );
    }
}
