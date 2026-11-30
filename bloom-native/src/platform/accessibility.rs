//! UI Automation bridge for the Settings window (operator Hard Gate P2).
//!
//! Inspect.exe, Accessibility Insights, and `UIAutomationClient` read a Win32
//! window by sending `WM_GETOBJECT`. GPUI 0.2.2 does not implement UI
//! Automation for its windows, so the Settings HWND answers nothing and a
//! screen reader sees an empty window. This module installs an AccessKit
//! adapter on that HWND so the message returns the live tab and control tree.
//!
//! Two adapters exist because `SubclassingAdapter` refuses to be created on a
//! visible window (`IsWindowVisible` is checked and it panics). The Settings
//! window is opened with `show: true`, so which path is available depends on
//! when the caller installs:
//!
//! - Hidden window (install inside `open_window`'s init closure): AccessKit
//!   owns the subclass, [`SubclassingAdapter`] handles everything.
//! - Already-visible window: this module owns a `SetWindowSubclass` hook and
//!   forwards `WM_GETOBJECT` to a plain [`Adapter`], which has no visibility
//!   precondition.
//!
//! Both paths expose the same [`SettingsA11yHost::update`] call, so the caller
//! does not care which one it got. `layer_purity` keeps the reverse edge clean:
//! this file never names `crate::ui`, and `ui/settings/**` never names this
//! module — `app.rs` is the only place that joins them.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Role, Toggled, TreeId, TreeInfo,
    TreeUpdate,
};
use accesskit_windows::{Adapter, SubclassingAdapter};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, WM_GETOBJECT, WM_NCDESTROY};

use crate::model::notch::NotchMode;
use crate::model::settings::{Settings, ThemeMode};

/// Subclass id for the visible-window fallback. Distinct from the notch
/// subclass id in `window.rs` so the two hooks cannot replace each other.
const SETTINGS_SUBCLASS_ID: usize = 0x0000_B10E;

const ROOT_ID: NodeId = NodeId(1);
const TAB_LIST_ID: NodeId = NodeId(2);
const TAB_ID_BASE: u64 = 10;
const CONTROL_ID_BASE: u64 = 100;

/// One flat read of the Settings window for the accessibility tree.
///
/// `app.rs` builds it from the live [`Settings`] on every edit and after every
/// tab switch; the tab is a label because `ui/` types may not cross into
/// `platform/`.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsA11ySnapshot {
    pub active_tab: &'static str,
    pub notch_mode: &'static str,
    pub theme_mode: &'static str,
    pub theme_opacity: f32,
    pub scale: f32,
    pub time_24h: bool,
    pub low_battery: u8,
    pub volume_hud: bool,
    pub brightness_hud: bool,
    pub corners_enabled: bool,
    pub music_mode: bool,
    pub shelf_persist: bool,
    pub label_text: String,
}

impl SettingsA11ySnapshot {
    /// Defaults with no active-tab claim; useful before the window exists.
    pub fn new(active_tab: &'static str) -> Self {
        Self::from_settings(&Settings::default(), active_tab)
    }

    pub fn from_settings(settings: &Settings, active_tab: &'static str) -> Self {
        Self {
            active_tab,
            notch_mode: notch_mode_str(settings.notch_mode),
            theme_mode: theme_mode_str(settings.theme_mode),
            theme_opacity: settings.theme_opacity as f32,
            scale: settings.scale as f32,
            time_24h: settings.time_format_24h,
            low_battery: settings.low_battery_threshold.min(u8::MAX as u32) as u8,
            volume_hud: settings.volume_overlay_enabled,
            brightness_hud: settings.brightness_overlay_enabled,
            corners_enabled: settings.corners_enabled,
            music_mode: settings.music_mode_enabled,
            shelf_persist: settings.shelf_persist,
            label_text: String::new(),
        }
    }
}

fn notch_mode_str(mode: NotchMode) -> &'static str {
    match mode {
        NotchMode::Fixed => "fixed",
        NotchMode::Smart => "smart",
        NotchMode::Peek => "peek",
    }
}

fn theme_mode_str(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Dark => "dark",
        ThemeMode::Light => "light",
        ThemeMode::Custom => "custom",
        ThemeMode::Adaptive => "adaptive",
    }
}

fn labelled(role: Role, label: &str) -> Node {
    let mut node = Node::new(role);
    node.set_label(label.to_string());
    node
}

fn toggled(role: Role, label: &str, on: bool) -> Node {
    let mut node = labelled(role, label);
    node.set_toggled(if on { Toggled::True } else { Toggled::False });
    node
}

/// The complete tree for one snapshot. Called once for the initial request and
/// again on every `update`, so it must be self-contained: the whole tree is
/// rebuilt instead of diffed, which is cheap at this size and cannot drift.
pub fn build_settings_tree(snapshot: &SettingsA11ySnapshot) -> TreeUpdate {
    let mut nodes: Vec<(NodeId, Node)> = Vec::new();

    let tabs = ["General", "Appearance", "Notch", "Overlays", "About"];
    let tab_ids: Vec<NodeId> = (0..tabs.len())
        .map(|index| NodeId(TAB_ID_BASE + index as u64))
        .collect();

    let mut tab_list = labelled(Role::TabList, "Settings sections");
    tab_list.set_children(tab_ids.clone());
    nodes.push((TAB_LIST_ID, tab_list));

    for ((id, label), index) in tab_ids.iter().zip(tabs.iter()).zip(0..tabs.len()) {
        let mut tab = labelled(Role::Tab, label);
        // `selected` is how UIA reports the active tab; the snapshot carries
        // the label, not an index, so the comparison is by localized name.
        tab.set_selected(*label == snapshot.active_tab);
        let _ = index;
        nodes.push((*id, tab));
    }

    let mut control_ids: Vec<NodeId> = Vec::new();
    let mut next = CONTROL_ID_BASE;
    let mut control = |node: Node| {
        let id = NodeId(next);
        next += 1;
        control_ids.push(id);
        nodes.push((id, node));
    };

    let mut notch_combo = labelled(Role::ComboBox, "Notch mode");
    notch_combo.set_value(snapshot.notch_mode.to_string());
    control(notch_combo);

    let mut theme_combo = labelled(Role::ComboBox, "Theme mode");
    theme_combo.set_value(snapshot.theme_mode.to_string());
    control(theme_combo);

    let mut opacity = labelled(Role::Slider, "Theme opacity");
    opacity.set_numeric_value(f64::from(snapshot.theme_opacity) * 100.0);
    opacity.set_value(format!("{:.0}%", snapshot.theme_opacity * 100.0));
    control(opacity);

    let mut scale = labelled(Role::Slider, "UI and font scale");
    scale.set_numeric_value(f64::from(snapshot.scale) * 100.0);
    scale.set_value(format!("{:.0}%", snapshot.scale * 100.0));
    control(scale);

    let mut low_battery = labelled(Role::Slider, "Low battery threshold");
    low_battery.set_numeric_value(f64::from(snapshot.low_battery));
    low_battery.set_value(format!("{}%", snapshot.low_battery));
    control(low_battery);

    control(toggled(Role::CheckBox, "24-hour time", snapshot.time_24h));
    control(toggled(Role::CheckBox, "Volume HUD", snapshot.volume_hud));
    control(toggled(
        Role::CheckBox,
        "Brightness HUD",
        snapshot.brightness_hud,
    ));
    control(toggled(
        Role::CheckBox,
        "Rounded screen corners",
        snapshot.corners_enabled,
    ));
    control(toggled(Role::CheckBox, "Music mode", snapshot.music_mode));
    control(toggled(
        Role::CheckBox,
        "Keep shelf items",
        snapshot.shelf_persist,
    ));

    for button in [
        "Apply",
        "Save",
        "Export settings",
        "Import settings",
        "Restart Bloom",
        "Reset to defaults",
        "Quit Bloom",
    ] {
        control(labelled(Role::Button, button));
    }

    let mut text_input = labelled(Role::TextInput, "Notch label");
    text_input.set_value(snapshot.label_text.clone());
    control(text_input);

    let mut root = labelled(Role::Window, "Bloom Settings");
    root.set_description("Native Rust and GPUI settings for the Bloom notch.");
    let mut children = vec![TAB_LIST_ID];
    children.extend(control_ids);
    root.set_children(children);
    nodes.push((ROOT_ID, root));

    let mut tree = TreeInfo::new(ROOT_ID);
    tree.toolkit_name = Some("GPUI".to_string());
    tree.toolkit_version = Some("0.2.2".to_string());

    TreeUpdate {
        nodes,
        tree: Some(tree),
        tree_id: TreeId::ROOT,
        focus: ROOT_ID,
    }
}

/// Merge a possibly-poisoned lock. A panic inside a subtree must not turn every
/// later accessibility read into a second panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Supplies the full tree when UI Automation activates the adapter.
struct SnapshotHandler {
    tree: Arc<Mutex<TreeUpdate>>,
}

impl ActivationHandler for SnapshotHandler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(lock(&self.tree).clone())
    }
}

/// Assistive technologies ask for toggles and focus; this build only publishes
/// the tree, so the actions are acknowledged and dropped. Input still reaches
/// GPUI normally, and the tree is refreshed from the real state afterwards.
struct IgnoreActions;

impl ActionHandler for IgnoreActions {
    fn do_action(&mut self, _request: ActionRequest) {}
}

/// Why a host could not be installed. Both variants are recoverable: the
/// Settings window keeps working without a UIA tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yError {
    /// The window exposed no Win32 handle.
    NoHwnd,
}

impl fmt::Display for A11yError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            A11yError::NoHwnd => f.write_str("settings window exposed no HWND"),
        }
    }
}

impl std::error::Error for A11yError {}

struct VisibleBridge {
    hwnd: HWND,
    adapter: Arc<Mutex<Adapter>>,
    tree: Arc<Mutex<TreeUpdate>>,
}

type AdapterRef = Arc<Mutex<Adapter>>;
type TreeRef = Arc<Mutex<TreeUpdate>>;
type BridgeSlot = (isize, AdapterRef, TreeRef);

/// Live bridges for the visible-window path, keyed by HWND. The subclass
/// procedure is a plain function and has no `self`, so it needs this lookup;
/// the host removes its entry on drop.
static VISIBLE_BRIDGES: Mutex<Vec<BridgeSlot>> = Mutex::new(Vec::new());

fn bridge_for(hwnd: HWND) -> Option<(AdapterRef, TreeRef)> {
    let key = hwnd.0 as isize;
    let bridges = lock(&VISIBLE_BRIDGES);
    bridges
        .iter()
        .find(|(candidate, _, _)| *candidate == key)
        .map(|(_, adapter, tree)| (Arc::clone(adapter), Arc::clone(tree)))
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_GETOBJECT => {
            if let Some((adapter, tree)) = bridge_for(hwnd) {
                let mut adapter = lock(&adapter);
                let mut handler = SnapshotHandler { tree };
                let result = adapter.handle_wm_getobject(wparam, lparam, &mut handler);
                if let Some(result) = result {
                    // AccessKit may start a nested `WM_GETOBJECT` while the
                    // result is realised; dropping both guards first keeps
                    // that nested call from waiting on this same lock.
                    drop(handler);
                    drop(adapter);
                    return result.into();
                }
            }
        }
        WM_NCDESTROY => {
            // The handle dies with the window. Dropping the entry keeps a
            // recycled HWND from being answered with the old tree.
            let key = hwnd.0 as isize;
            lock(&VISIBLE_BRIDGES).retain(|(candidate, _, _)| *candidate != key);
        }
        _ => {}
    }

    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

enum HostKind {
    /// AccessKit owns the subclass; created before the window was shown.
    Subclassing(Box<SubclassingAdapter>),
    /// Installed on an already-visible window; this module owns the subclass.
    Visible(VisibleBridge),
}

/// Owns the accessibility adapter for one Settings HWND.
///
/// Must be created and updated on the thread that owns the window.
pub struct SettingsA11yHost {
    kind: HostKind,
}

impl SettingsA11yHost {
    /// Installs the adapter on a raw HWND.
    ///
    /// `hwnd` is the same `windows::Win32::Foundation::HWND` that
    /// `accesskit_windows` re-exports, so no handle conversion happens here.
    pub fn install(hwnd: HWND, snapshot: &SettingsA11ySnapshot) -> Result<Self, A11yError> {
        if hwnd.0.is_null() {
            return Err(A11yError::NoHwnd);
        }

        let tree = build_settings_tree(snapshot);

        // Hidden window: the adapter AccessKit designed for subclassing, which
        // also handles focus changes and destroys itself with the window.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let adapter = SubclassingAdapter::new(
                hwnd,
                SnapshotHandler {
                    tree: Arc::new(Mutex::new(tree)),
                },
                IgnoreActions,
            );
            return Ok(Self {
                kind: HostKind::Subclassing(Box::new(adapter)),
            });
        }

        // Visible window: `SubclassingAdapter::new` panics here, so route
        // `WM_GETOBJECT` through our own subclass instead.
        let adapter = Arc::new(Mutex::new(Adapter::new(hwnd, false, IgnoreActions)));
        let tree = Arc::new(Mutex::new(tree));
        lock(&VISIBLE_BRIDGES).push((hwnd.0 as isize, Arc::clone(&adapter), Arc::clone(&tree)));
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(settings_wnd_proc), SETTINGS_SUBCLASS_ID, 0);
        }
        Ok(Self {
            kind: HostKind::Visible(VisibleBridge {
                hwnd,
                adapter,
                tree,
            }),
        })
    }

    /// Installs on the HWND behind a GPUI window. `app.rs` is the only caller:
    /// `ui/` may not reach `platform/`.
    pub fn install_for_window(
        window: &gpui::Window,
        snapshot: &SettingsA11ySnapshot,
    ) -> Result<Self, A11yError> {
        let hwnd = super::window::window_hwnd(window).ok_or(A11yError::NoHwnd)?;
        Self::install(hwnd, snapshot)
    }

    /// Publishes a new snapshot. Safe to call while no assistive technology is
    /// listening: both adapters skip the work until the tree is active.
    pub fn update(&mut self, snapshot: &SettingsA11ySnapshot) {
        let tree = build_settings_tree(snapshot);
        match &mut self.kind {
            HostKind::Subclassing(adapter) => {
                if let Some(queued) = adapter.update_if_active(|| tree.clone()) {
                    queued.raise();
                }
            }
            HostKind::Visible(bridge) => {
                *lock(&bridge.tree) = tree;
                let mut adapter = lock(&bridge.adapter);
                if let Some(queued) = adapter.update_if_active(|| build_settings_tree(snapshot)) {
                    queued.raise();
                }
            }
        }
    }
}

impl Drop for SettingsA11yHost {
    fn drop(&mut self) {
        if let HostKind::Visible(bridge) = &self.kind {
            let key = bridge.hwnd.0 as isize;
            lock(&VISIBLE_BRIDGES).retain(|(candidate, _, _)| *candidate != key);
            unsafe {
                let _ = RemoveWindowSubclass(
                    bridge.hwnd,
                    Some(settings_wnd_proc),
                    SETTINGS_SUBCLASS_ID,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn interactive(role: Role) -> bool {
        matches!(
            role,
            Role::TextInput | Role::ComboBox | Role::Slider | Role::CheckBox | Role::Button
        )
    }

    fn descendants(root: NodeId, nodes: &HashMap<NodeId, Node>) -> Vec<Node> {
        // Breadth-first so the returned order is the document order: the tap
        // strip must read General, Appearance, Notch, Overlays, About.
        let mut found = Vec::new();
        let mut pending = std::collections::VecDeque::from([root]);
        while let Some(id) = pending.pop_front() {
            let Some(node) = nodes.get(&id) else {
                continue;
            };
            pending.extend(node.children().iter().copied());
            if id != root {
                found.push(node.clone());
            }
        }
        found
    }

    #[test]
    fn settings_accesskit_tree_exposes_ten_plus_named_controls() {
        let snapshot = SettingsA11ySnapshot::from_settings(&Settings::default(), "General");
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();

        let root = nodes.get(&ROOT_ID).expect("root window node");
        assert_eq!(root.role(), Role::Window);
        assert_eq!(root.label(), Some("Bloom Settings"));
        assert_eq!(
            update.tree.as_ref().map(|tree| tree.root),
            Some(ROOT_ID),
            "the tree must name the same root the nodes carry"
        );

        let all = descendants(ROOT_ID, &nodes);
        let tabs: Vec<&Node> = all.iter().filter(|node| node.role() == Role::Tab).collect();
        let labels: Vec<&str> = tabs.iter().filter_map(|tab| tab.label()).collect();
        assert_eq!(
            labels,
            vec!["General", "Appearance", "Notch", "Overlays", "About"],
            "every tab is reachable from the window root"
        );
        assert_eq!(
            tabs.iter()
                .filter(|tab| tab.is_selected() == Some(true))
                .filter_map(|tab| tab.label())
                .collect::<Vec<_>>(),
            vec!["General"],
            "the active tab is reported as selected"
        );

        let controls: Vec<&Node> = all.iter().filter(|node| interactive(node.role())).collect();
        assert!(
            controls.len() >= 10,
            "expected at least 10 interactive controls, found {}",
            controls.len()
        );

        for control in &controls {
            let label = control.label().unwrap_or_default();
            assert!(
                !label.trim().is_empty(),
                "every control needs a non-empty name, got {:?}",
                control.role()
            );
            let state = match control.role() {
                Role::CheckBox => control.toggled().is_some(),
                Role::Slider => control.numeric_value().is_some(),
                Role::ComboBox | Role::TextInput => control.value().is_some(),
                Role::Button => true,
                other => panic!("unexpected interactive role {other:?}"),
            };
            assert!(state, "control {label:?} carries no value or toggled state");
        }

        // The states come from the snapshot, not from a fixed literal.
        let corner = controls
            .iter()
            .find(|node| node.label() == Some("Rounded screen corners"))
            .expect("corners checkbox");
        assert_eq!(corner.toggled(), Some(Toggled::False));

        let snapshot = SettingsA11ySnapshot {
            corners_enabled: true,
            notch_mode: "smart",
            theme_opacity: 0.5,
            ..snapshot
        };
        let updated = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = updated.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let corner = all
            .iter()
            .find(|node| node.label() == Some("Rounded screen corners"))
            .expect("corners checkbox after update");
        assert_eq!(corner.toggled(), Some(Toggled::True));
        let notch = all
            .iter()
            .find(|node| node.label() == Some("Notch mode"))
            .expect("notch combo box");
        assert_eq!(notch.value(), Some("smart"));
        let opacity = all
            .iter()
            .find(|node| node.label() == Some("Theme opacity"))
            .expect("opacity slider");
        assert_eq!(opacity.numeric_value(), Some(50.0));
    }

    #[test]
    fn settings_a11y_snapshot_mirrors_typed_settings() {
        let settings = Settings {
            notch_mode: NotchMode::Peek,
            theme_mode: ThemeMode::Adaptive,
            theme_opacity: 0.25,
            scale: 1.2,
            time_format_24h: true,
            low_battery_threshold: 45,
            volume_overlay_enabled: false,
            brightness_overlay_enabled: true,
            corners_enabled: true,
            music_mode_enabled: false,
            shelf_persist: true,
            ..Settings::default()
        };
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "Appearance");
        assert_eq!(snapshot.active_tab, "Appearance");
        assert_eq!(snapshot.notch_mode, "peek");
        assert_eq!(snapshot.theme_mode, "adaptive");
        assert_eq!(snapshot.theme_opacity, 0.25);
        assert_eq!(snapshot.scale, 1.2);
        assert!(snapshot.time_24h);
        assert_eq!(snapshot.low_battery, 45);
        assert!(!snapshot.volume_hud);
        assert!(snapshot.brightness_hud);
        assert!(snapshot.corners_enabled);
        assert!(!snapshot.music_mode);
        assert!(snapshot.shelf_persist);
    }
}
