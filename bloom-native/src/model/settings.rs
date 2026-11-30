//! Typed, user-editable settings.
//!
//! `%APPDATA%\com.sehaz.bloom\settings.json` is a flat object of `bloom-`
//! prefixed keys. Nearly every value is a string (`"true"`, `"0.80"`), which is
//! how the 3.11 frontend mirrors them into `localStorage`; newer and external
//! writers may also store raw JSON bools and numbers. This module parses both
//! forms, writes back the 3.11 string form, and keeps every key it does not
//! know — dock keys, weather cache, extension state — verbatim in [`Settings::extras`],
//! because a partial save must never delete another surface's setting.
//!
//! Pure model layer: no I/O, no threads, no Win32.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{json, Map, Value};

use super::notch::NotchMode;

/// The 41 active, non-dock keys documented in `bloom/SETTINGS.md`.
pub const KNOWN_KEYS: [&str; 41] = [
    // Notch
    "bloom-notch-mode",
    "bloom-notch-edge-delay",
    "bloom-quota-compact",
    // Modules
    "bloom-music-mode-enabled",
    "bloom-music-compact-notch",
    "bloom-notch-remember-panel",
    "bloom-notch-default-panel",
    "bloom-notch-last-panel",
    "bloom-notch-click-to-open",
    // Shelf
    "bloom-shelf-persist",
    // Notch Additions
    "bloom-quota-watch-enabled",
    "bloom-shelf-batch-enabled",
    "bloom-presentation-enabled",
    "bloom-wda-capture-exclusion",
    "bloom-camera-enabled",
    "bloom-prompter-enabled",
    // Music Appearance
    "bloom-media-layout",
    "bloom-media-ambience-enabled",
    "bloom-media-compact-glow-enabled",
    "bloom-media-visualizer-enabled",
    "bloom-media-album-art-enabled",
    "bloom-media-lyrics-online-enabled",
    // Overlays
    "bloom-volume-overlay-enabled",
    "bloom-volume-edge-enabled",
    "bloom-brightness-overlay-enabled",
    "bloom-brightness-edge-enabled",
    // Appearance
    "bloom-theme-mode",
    "bloom-theme-color",
    "bloom-theme-opacity",
    "bloom-theme-saturation",
    "bloom-theme-brightness",
    "bloom-corners-enabled",
    // Status Widgets
    "bloom-status-widgets",
    // System
    "bloom-scale",
    "bloom-low-battery-threshold",
    "bloom-auto-update",
    "bloom-show-update-indicator",
    "bloom-announcement-dismissed",
    "bloom-time-format-24h",
    // Internal
    "bloom-first-run",
    "bloom-app-version",
];

/// True for the keys this model owns. Everything else belongs to `extras`.
pub fn is_known_key(key: &str) -> bool {
    KNOWN_KEYS.contains(&key)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    Timer,
    Quotas,
}

impl PanelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PanelKind::Timer => "timer",
            PanelKind::Quotas => "quotas",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "timer" => Some(PanelKind::Timer),
            "quotas" => Some(PanelKind::Quotas),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaLayout {
    Classic,
    Compact,
}

impl MediaLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaLayout::Classic => "classic",
            MediaLayout::Compact => "compact",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "classic" => Some(MediaLayout::Classic),
            "compact" => Some(MediaLayout::Compact),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
    Custom,
    Adaptive,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
            ThemeMode::Custom => "custom",
            ThemeMode::Adaptive => "adaptive",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "dark" => Some(ThemeMode::Dark),
            "light" => Some(ThemeMode::Light),
            "custom" => Some(ThemeMode::Custom),
            "adaptive" => Some(ThemeMode::Adaptive),
            _ => None,
        }
    }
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

/// All 41 known keys, typed. Booleans and numbers are held as their natural
/// Rust types and serialized back to the strings 3.11 expects.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    // Notch
    pub notch_mode: NotchMode,
    pub notch_edge_delay: u32,
    pub quota_compact: bool,
    // Modules
    pub music_mode_enabled: bool,
    pub music_compact_notch: bool,
    pub notch_remember_panel: bool,
    pub notch_default_panel: PanelKind,
    pub notch_last_panel: Option<PanelKind>,
    /// Legacy alias, read only when `bloom-notch-remember-panel` is absent.
    pub notch_click_to_open: bool,
    // Shelf
    pub shelf_persist: bool,
    // Notch Additions
    pub quota_watch_enabled: bool,
    pub shelf_batch_enabled: bool,
    pub presentation_enabled: bool,
    pub wda_capture_exclusion: bool,
    pub camera_enabled: bool,
    pub prompter_enabled: bool,
    // Music Appearance
    pub media_layout: MediaLayout,
    pub media_ambience_enabled: bool,
    pub media_compact_glow_enabled: bool,
    pub media_visualizer_enabled: bool,
    pub media_album_art_enabled: bool,
    pub media_lyrics_online_enabled: bool,
    // Overlays
    pub volume_overlay_enabled: bool,
    pub volume_edge_enabled: bool,
    pub brightness_overlay_enabled: bool,
    pub brightness_edge_enabled: bool,
    // Appearance
    pub theme_mode: ThemeMode,
    pub theme_color: String,
    pub theme_opacity: f64,
    pub theme_saturation: f64,
    pub theme_brightness: f64,
    pub corners_enabled: bool,
    // Status Widgets
    pub status_widgets: Value,
    // System
    pub scale: f64,
    pub low_battery_threshold: u32,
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
            notch_mode: NotchMode::Fixed,
            notch_edge_delay: 200,
            quota_compact: false,

            music_mode_enabled: true,
            music_compact_notch: true,
            notch_remember_panel: true,
            notch_default_panel: PanelKind::Timer,
            notch_last_panel: None,
            notch_click_to_open: true,

            shelf_persist: false,

            quota_watch_enabled: false,
            shelf_batch_enabled: false,
            presentation_enabled: false,
            wda_capture_exclusion: false,
            camera_enabled: false,
            prompter_enabled: false,

            media_layout: MediaLayout::Classic,
            media_ambience_enabled: true,
            media_compact_glow_enabled: true,
            media_visualizer_enabled: true,
            media_album_art_enabled: true,
            media_lyrics_online_enabled: false,

            volume_overlay_enabled: true,
            volume_edge_enabled: true,
            brightness_overlay_enabled: true,
            brightness_edge_enabled: true,

            theme_mode: ThemeMode::Dark,
            theme_color: "#007aff".to_string(),
            theme_opacity: 0.80,
            theme_saturation: 0.50,
            theme_brightness: 0.15,
            corners_enabled: false,

            status_widgets: default_status_widgets(),

            scale: 1.0,
            low_battery_threshold: 20,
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

        // Legacy aliases: the old key only fills in when the new key is absent.
        let click_to_open = flag("bloom-notch-click-to-open", true);
        let remember_panel = get("bloom-notch-remember-panel")
            .and_then(as_bool)
            .unwrap_or(click_to_open);
        let visualizer = get("bloom-media-visualizer-enabled")
            .and_then(as_bool)
            .or_else(|| get("bloom-visualizer-enabled").and_then(as_bool))
            .unwrap_or(true);

        let extras = object
            .iter()
            .filter(|(key, _)| !is_known_key(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();

        Settings {
            notch_mode: parse_notch_mode(get("bloom-notch-mode")),
            notch_edge_delay: clamp_u32(get("bloom-notch-edge-delay"), 0, 2000, 200),
            quota_compact: flag("bloom-quota-compact", false),

            music_mode_enabled: flag("bloom-music-mode-enabled", true),
            music_compact_notch: flag("bloom-music-compact-notch", true),
            notch_remember_panel: remember_panel,
            notch_default_panel: get("bloom-notch-default-panel")
                .and_then(Value::as_str)
                .and_then(PanelKind::parse)
                .unwrap_or(PanelKind::Timer),
            notch_last_panel: get("bloom-notch-last-panel")
                .and_then(Value::as_str)
                .and_then(PanelKind::parse),
            notch_click_to_open: click_to_open,

            shelf_persist: flag("bloom-shelf-persist", false),

            quota_watch_enabled: flag("bloom-quota-watch-enabled", false),
            shelf_batch_enabled: flag("bloom-shelf-batch-enabled", false),
            presentation_enabled: flag("bloom-presentation-enabled", false),
            wda_capture_exclusion: flag("bloom-wda-capture-exclusion", false),
            camera_enabled: flag("bloom-camera-enabled", false),
            prompter_enabled: flag("bloom-prompter-enabled", false),

            media_layout: get("bloom-media-layout")
                .and_then(Value::as_str)
                .and_then(MediaLayout::parse)
                .unwrap_or(MediaLayout::Classic),
            media_ambience_enabled: flag("bloom-media-ambience-enabled", true),
            media_compact_glow_enabled: flag("bloom-media-compact-glow-enabled", true),
            media_visualizer_enabled: visualizer,
            media_album_art_enabled: flag("bloom-media-album-art-enabled", true),
            media_lyrics_online_enabled: flag("bloom-media-lyrics-online-enabled", false),

            volume_overlay_enabled: flag("bloom-volume-overlay-enabled", true),
            volume_edge_enabled: flag("bloom-volume-edge-enabled", true),
            brightness_overlay_enabled: flag("bloom-brightness-overlay-enabled", true),
            brightness_edge_enabled: flag("bloom-brightness-edge-enabled", true),

            theme_mode: get("bloom-theme-mode")
                .and_then(Value::as_str)
                .and_then(ThemeMode::parse)
                .unwrap_or(ThemeMode::Dark),
            theme_color: text("bloom-theme-color", "#007aff"),
            theme_opacity: clamp_f64(get("bloom-theme-opacity"), 0.1, 1.0, 0.80),
            theme_saturation: clamp_f64(get("bloom-theme-saturation"), 0.0, 1.0, 0.50),
            theme_brightness: clamp_f64(get("bloom-theme-brightness"), 0.0, 1.0, 0.15),
            corners_enabled: flag("bloom-corners-enabled", false),

            status_widgets: parse_status_widgets(get("bloom-status-widgets")),

            scale: clamp_f64(get("bloom-scale"), 0.8, 1.3, 1.0),
            low_battery_threshold: clamp_u32(get("bloom-low-battery-threshold"), 5, 50, 20),
            auto_update: flag("bloom-auto-update", false),
            show_update_indicator: flag("bloom-show-update-indicator", true),
            announcement_dismissed: text("bloom-announcement-dismissed", ""),
            time_format_24h: flag("bloom-time-format-24h", false),

            first_run: text("bloom-first-run", ""),
            app_version: text("bloom-app-version", ""),

            extras,
        }
    }

    /// Every known key in 3.11 string form, plus `extras` verbatim.
    pub fn to_json_value(&self) -> Value {
        let status_widgets = Value::String(self.status_widgets.to_string());
        let value = json!({
            "bloom-notch-mode": notch_mode_str(self.notch_mode),
            "bloom-notch-edge-delay": self.notch_edge_delay.to_string(),
            "bloom-quota-compact": bool_str(self.quota_compact),

            "bloom-music-mode-enabled": bool_str(self.music_mode_enabled),
            "bloom-music-compact-notch": bool_str(self.music_compact_notch),
            "bloom-notch-remember-panel": bool_str(self.notch_remember_panel),
            "bloom-notch-default-panel": self.notch_default_panel.as_str(),
            // 3.11 reads every known key as a string, and the 41-key write
            // invariant keeps the key present. An unset panel is `""`, which
            // `PanelKind::parse` reads back as `None`; a JSON `null` would make
            // the 3.11 reader and the key-count check disagree.
            "bloom-notch-last-panel": self
                .notch_last_panel
                .map(PanelKind::as_str)
                .unwrap_or(""),
            "bloom-notch-click-to-open": bool_str(self.notch_click_to_open),

            "bloom-shelf-persist": bool_str(self.shelf_persist),

            "bloom-quota-watch-enabled": bool_str(self.quota_watch_enabled),
            "bloom-shelf-batch-enabled": bool_str(self.shelf_batch_enabled),
            "bloom-presentation-enabled": bool_str(self.presentation_enabled),
            "bloom-wda-capture-exclusion": bool_str(self.wda_capture_exclusion),
            "bloom-camera-enabled": bool_str(self.camera_enabled),
            "bloom-prompter-enabled": bool_str(self.prompter_enabled),

            "bloom-media-layout": self.media_layout.as_str(),
            "bloom-media-ambience-enabled": bool_str(self.media_ambience_enabled),
            "bloom-media-compact-glow-enabled": bool_str(self.media_compact_glow_enabled),
            "bloom-media-visualizer-enabled": bool_str(self.media_visualizer_enabled),
            "bloom-media-album-art-enabled": bool_str(self.media_album_art_enabled),
            "bloom-media-lyrics-online-enabled": bool_str(self.media_lyrics_online_enabled),

            "bloom-volume-overlay-enabled": bool_str(self.volume_overlay_enabled),
            "bloom-volume-edge-enabled": bool_str(self.volume_edge_enabled),
            "bloom-brightness-overlay-enabled": bool_str(self.brightness_overlay_enabled),
            "bloom-brightness-edge-enabled": bool_str(self.brightness_edge_enabled),

            "bloom-theme-mode": self.theme_mode.as_str(),
            "bloom-theme-color": self.theme_color,
            "bloom-theme-opacity": float_str(self.theme_opacity),
            "bloom-theme-saturation": float_str(self.theme_saturation),
            "bloom-theme-brightness": float_str(self.theme_brightness),
            "bloom-corners-enabled": bool_str(self.corners_enabled),

            "bloom-status-widgets": status_widgets,

            "bloom-scale": float_str(self.scale),
            "bloom-low-battery-threshold": self.low_battery_threshold.to_string(),
            "bloom-auto-update": bool_str(self.auto_update),
            "bloom-show-update-indicator": bool_str(self.show_update_indicator),
            "bloom-announcement-dismissed": self.announcement_dismissed,
            "bloom-time-format-24h": bool_str(self.time_format_24h),

            "bloom-first-run": self.first_run,
            "bloom-app-version": self.app_version,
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
}

fn default_status_widgets() -> Value {
    json!({ "left": ["cpu"], "right": ["net"] })
}

fn parse_status_widgets(value: Option<&Value>) -> Value {
    match value {
        // 3.11 stores the widget layout as a JSON string inside the string.
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| default_status_widgets())
        }
        Some(value @ Value::Object(_)) | Some(value @ Value::Array(_)) => value.clone(),
        _ => default_status_widgets(),
    }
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

fn clamp_f64(value: Option<&Value>, low: f64, high: f64, default: f64) -> f64 {
    match value.and_then(as_f64) {
        Some(number) if number.is_finite() => number.clamp(low, high),
        _ => default,
    }
}

fn clamp_u32(value: Option<&Value>, low: u32, high: u32, default: u32) -> u32 {
    match value.and_then(as_f64) {
        Some(number) if number.is_finite() => {
            (number.round() as i64).clamp(low as i64, high as i64) as u32
        }
        _ => default,
    }
}

fn parse_notch_mode(value: Option<&Value>) -> NotchMode {
    match value.and_then(Value::as_str).map(str::trim) {
        Some("smart") | Some("auto-hide") => NotchMode::Smart,
        Some("peek") => NotchMode::Peek,
        Some("fixed") => NotchMode::Fixed,
        _ => NotchMode::Fixed,
    }
}

fn notch_mode_str(mode: NotchMode) -> &'static str {
    match mode {
        NotchMode::Fixed => "fixed",
        NotchMode::Smart => "smart",
        NotchMode::Peek => "peek",
    }
}

fn bool_str(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

/// `1.0` stays `"1.0"` so 3.11's numeric readers keep a decimal point.
fn float_str(value: f64) -> String {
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
    fn settings_41_known_keys_have_defaults() {
        assert_eq!(KNOWN_KEYS.len(), 41);
        let unique: BTreeSet<&str> = KNOWN_KEYS.iter().copied().collect();
        assert_eq!(unique.len(), 41, "known keys must be unique");

        let defaults = Settings::default_map();
        assert_eq!(defaults.len(), 41);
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
            Some(41),
            "a default settings write carries all 41 known keys"
        );
    }

    #[test]
    fn notch_last_panel_serializes_without_null() {
        let value = Settings::default().to_json_value();
        let last = value
            .get("bloom-notch-last-panel")
            .expect("the known key stays present in a write");
        assert!(!last.is_null(), "an unset panel must not serialize as null");
        assert_eq!(last, &json!(""));

        // Every spelling the fixture files use reads back as `None`.
        for raw in [
            r#"{"bloom-notch-last-panel":null}"#,
            r#"{"bloom-notch-last-panel":""}"#,
            "{}",
        ] {
            let parsed = Settings::from_json_str(raw).expect("last panel parses");
            assert_eq!(parsed.notch_last_panel, None, "{raw}");
            assert_eq!(
                parsed.to_json_value()["bloom-notch-last-panel"],
                json!(""),
                "{raw}"
            );
        }

        // A real panel still round-trips as its 3.11 string.
        let quotas = Settings::from_json_str(r#"{"bloom-notch-last-panel":"quotas"}"#)
            .expect("set panel parses");
        assert_eq!(quotas.notch_last_panel, Some(PanelKind::Quotas));
        assert_eq!(
            quotas.to_json_value()["bloom-notch-last-panel"],
            json!("quotas")
        );
    }

    #[test]
    fn settings_accepts_string_and_json_values() {
        let raw =
            r#"{"bloom-quota-compact":true,"bloom-music-mode-enabled":"false","bloom-scale":1.25}"#;
        let settings = Settings::from_json_str(raw).expect("mixed forms parse");
        assert!(settings.quota_compact);
        assert!(!settings.music_mode_enabled);
        assert!((settings.scale - 1.25).abs() < f64::EPSILON);
        assert_eq!(
            settings.to_json_value()["bloom-quota-compact"],
            json!("true")
        );
    }

    #[test]
    fn settings_clamps_numeric_ranges() {
        let raw = json!({
            "bloom-notch-edge-delay": "9999",
            "bloom-theme-opacity": "1.4",
            "bloom-theme-saturation": "-1",
            "bloom-theme-brightness": "0.4",
            "bloom-scale": "0.1",
            "bloom-low-battery-threshold": "99",
        })
        .to_string();
        let settings = Settings::from_json_str(&raw).expect("clamps parse");
        assert_eq!(settings.notch_edge_delay, 2000);
        assert_eq!(settings.theme_opacity, 1.0);
        assert_eq!(settings.theme_saturation, 0.0);
        assert_eq!(settings.theme_brightness, 0.4);
        assert_eq!(settings.scale, 0.8);
        assert_eq!(settings.low_battery_threshold, 50);

        let raw = json!({
            "bloom-notch-edge-delay": "not a number",
            "bloom-theme-opacity": 0.05,
        })
        .to_string();
        let settings = Settings::from_json_str(&raw).expect("bad values fall back");
        assert_eq!(settings.notch_edge_delay, 200);
        assert_eq!(settings.theme_opacity, 0.1);
    }

    #[test]
    fn settings_reads_legacy_aliases() {
        // Legacy visualizer alias fills in only when the new key is absent.
        let legacy = Settings::from_json_str(r#"{"bloom-visualizer-enabled":"false"}"#)
            .expect("legacy visualizer");
        assert!(!legacy.media_visualizer_enabled);
        assert_eq!(legacy.extras["bloom-visualizer-enabled"], json!("false"));

        let both = Settings::from_json_str(
            r#"{"bloom-visualizer-enabled":"false","bloom-media-visualizer-enabled":"true"}"#,
        )
        .expect("both visualizer keys");
        assert!(both.media_visualizer_enabled);

        // click-to-open is a fallback for remember-panel.
        let legacy = Settings::from_json_str(r#"{"bloom-notch-click-to-open":"false"}"#)
            .expect("legacy panel");
        assert!(!legacy.notch_remember_panel);
        assert!(!legacy.notch_click_to_open);

        let both = Settings::from_json_str(
            r#"{"bloom-notch-click-to-open":"false","bloom-notch-remember-panel":"true"}"#,
        )
        .expect("both panel keys");
        assert!(both.notch_remember_panel);
        assert!(!both.notch_click_to_open);

        // auto-hide was renamed to smart.
        let mode = Settings::from_json_str(r#"{"bloom-notch-mode":"auto-hide"}"#).expect("alias");
        assert_eq!(mode.notch_mode, NotchMode::Smart);
    }

    #[test]
    fn settings_strips_bom_and_rejects_corrupt_json() {
        let with_bom = "\u{feff}{\"bloom-shelf-persist\":\"true\"}";
        assert!(
            Settings::from_json_str(with_bom)
                .expect("bom")
                .shelf_persist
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
            Settings::from_json_str(r#"{"bloom-notch-mode": "fixed", "bloom-scale":"#),
            Err(SettingsParseError::Json(_))
        ));
    }

    #[test]
    fn settings_default_status_widgets_round_trip_as_string() {
        let settings = Settings::default();
        let value = settings.to_json_value();
        assert_eq!(
            value["bloom-status-widgets"],
            json!("{\"left\":[\"cpu\"],\"right\":[\"net\"]}")
        );
        let parsed = Settings::from_json_str(&value.to_string()).expect("widgets parse");
        assert_eq!(parsed.status_widgets, settings.status_widgets);
    }
}
