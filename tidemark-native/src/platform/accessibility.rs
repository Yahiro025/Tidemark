//! UI Automation bridge for the Settings window.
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
//! `layer_purity` keeps the reverse edge clean: this file never names
//! `crate::ui`, and `ui/settings/**` never names this module — `app.rs` is the
//! only place that joins them.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Role, Toggled, TreeId,
    TreeInfo, TreeUpdate,
};
use accesskit_windows::{Adapter, SubclassingAdapter};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetGUIThreadInfo, IsWindowVisible, GUITHREADINFO, WM_GETOBJECT,
    WM_KILLFOCUS, WM_NCDESTROY, WM_SETFOCUS,
};

use crate::model::quota::{agent_name, QUOTA_AGENT_IDS};
use crate::model::settings::{Settings, TIDEMARK_BUILD_VERSION};

/// Subclass id for the visible-window fallback. Distinct from the pill
/// subclass id in `window.rs` so the two hooks cannot replace each other.
const SETTINGS_SUBCLASS_ID: usize = 0x0000_B10E;

const ROOT_ID: NodeId = NodeId(1);
const TAB_LIST_ID: NodeId = NodeId(2);
const TAB_ID_BASE: u64 = 10;

// An action queued for a row must keep its meaning after a tab change.
#[derive(Clone, Copy)]
#[repr(u64)]
enum ControlId {
    AgentClaude = 100,
    AgentKiro,
    AgentCodex,
    AgentOpendesign,
    AgentCopilot,
    AgentDevin,
    AgentAntigravity,
    AgentGrokbot,
    AgentCommandcode,
    AgentQoder,
    AgentOpencode,
    KeepOpen,
    Watch,
    Version,
    Clock,
    Restart,
    Quit,
    Apply,
    Save,
}

/// The per-agent checkbox ids in [`QUOTA_AGENT_IDS`] order, so the tree and
/// the window share one roster order.
const AGENT_CONTROLS: [ControlId; 11] = [
    ControlId::AgentClaude,
    ControlId::AgentKiro,
    ControlId::AgentCodex,
    ControlId::AgentOpendesign,
    ControlId::AgentCopilot,
    ControlId::AgentDevin,
    ControlId::AgentAntigravity,
    ControlId::AgentGrokbot,
    ControlId::AgentCommandcode,
    ControlId::AgentQoder,
    ControlId::AgentOpencode,
];

/// The Settings tabs, in display order. Kept as labels because `ui/` types may
/// not cross into `platform/`. Must match `SettingsTab::label()`.
pub const TABS: [&str; 3] = ["General", "Agents & watch", "About"];

/// One flat read of the Settings window for the accessibility tree. Only the
/// active tab plus the always-visible footer belong in the tree: hidden tabs
/// stay out. The About header block (icon, name, version, tagline) is one
/// label node, mirroring the centered visual.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsA11ySnapshot {
    pub active_tab: &'static str,
    pub focused_index: usize,
    pub hidden_agents: Vec<String>,
    pub pinned: bool,
    pub watch_enabled: bool,
    pub time_24h: bool,
    pub app_version: String,
}

impl SettingsA11ySnapshot {
    /// Defaults with no active-tab claim; useful before the window exists.
    pub fn new(active_tab: &'static str) -> Self {
        Self::from_settings(&Settings::default(), active_tab)
    }

    pub fn from_settings(settings: &Settings, active_tab: &'static str) -> Self {
        Self {
            active_tab,
            focused_index: TABS.iter().position(|tab| *tab == active_tab).unwrap_or(0),
            hidden_agents: settings.quota_hidden_agents.clone(),
            pinned: settings.quota_pinned,
            watch_enabled: settings.quota_watch_enabled,
            time_24h: settings.time_format_24h,
            app_version: settings.app_version.clone(),
        }
    }
}

fn labelled(role: Role, label: &str) -> Node {
    let mut node = Node::new(role);
    node.set_label(label.to_string());
    node
}

fn toggled(role: Role, label: &str, on: bool) -> Node {
    let mut node = actionable(role, label);
    node.set_toggled(if on { Toggled::True } else { Toggled::False });
    node
}

fn actionable(role: Role, label: &str) -> Node {
    let mut node = labelled(role, label);
    node.add_action(Action::Focus);
    node.add_action(Action::Click);
    node
}

fn focus_order(nodes: &[(NodeId, Node)]) -> impl Iterator<Item = NodeId> + '_ {
    nodes
        .iter()
        .filter_map(|(id, node)| node.supports_action(Action::Focus).then_some(*id))
}

/// The complete tree for one snapshot. Called once for the initial request and
/// again on every `update`, so it must be self-contained: the whole tree is
/// rebuilt instead of diffed, which is cheap at this size and cannot drift.
///
/// Only the active tab plus the always-visible Apply/Save footer are exposed.
/// Hidden tabs stay out of the tree, and there is no opacity slider: no tab
/// renders `tidemark-theme-opacity`, so the old slider was phantom. Every action
/// in the tree is wired; the removed reset/export/import rows are gone here
/// too, matching the window.
pub fn build_settings_tree(snapshot: &SettingsA11ySnapshot) -> TreeUpdate {
    let mut nodes: Vec<(NodeId, Node)> = Vec::new();

    let tab_ids: Vec<NodeId> = (0..TABS.len())
        .map(|index| NodeId(TAB_ID_BASE + index as u64))
        .collect();

    let mut tab_list = labelled(Role::TabList, "Settings sections");
    tab_list.set_children(tab_ids.clone());
    nodes.push((TAB_LIST_ID, tab_list));

    for (id, label) in tab_ids.iter().zip(TABS.iter()) {
        let mut tab = actionable(Role::Tab, label);
        let selected = *label == snapshot.active_tab;
        tab.set_selected(selected);
        nodes.push((*id, tab));
    }

    let mut control_ids: Vec<NodeId> = Vec::new();
    let mut control = |key: ControlId, node: Node| {
        let id = NodeId(key as u64);
        control_ids.push(id);
        nodes.push((id, node));
    };

    // A value the user reads but cannot edit here.
    let readout = |label: &str, value: String| {
        let mut node = labelled(Role::Label, label);
        // UI Automation uses the value of a text node for its spoken name.
        node.set_value(format!("{label}, {value}"));
        node
    };
    match snapshot.active_tab {
        "Agents & watch" => {
            for (id, control_id) in QUOTA_AGENT_IDS.iter().zip(AGENT_CONTROLS.iter()) {
                let id: &'static str = id;
                let visible = !snapshot
                    .hidden_agents
                    .iter()
                    .any(|hidden| hidden.as_str() == id);
                control(
                    *control_id,
                    toggled(Role::CheckBox, agent_name(id), visible),
                );
            }
            control(
                ControlId::KeepOpen,
                toggled(Role::CheckBox, "Keep popover open", snapshot.pinned),
            );
            control(
                ControlId::Watch,
                toggled(Role::CheckBox, "Quota-ready watch", snapshot.watch_enabled),
            );
        }
        "About" => {
            let version = if snapshot.app_version.is_empty() {
                TIDEMARK_BUILD_VERSION.to_string()
            } else {
                snapshot.app_version.clone()
            };
            // The centered header block: one label carrying name and version.
            control(
                ControlId::Version,
                readout("Tidemark", format!("Version {version}")),
            );
        }
        // "General" and any unexpected label fall back to the opening tab.
        _ => {
            control(
                ControlId::Clock,
                toggled(Role::CheckBox, "24-hour time", snapshot.time_24h),
            );
            control(
                ControlId::Restart,
                actionable(Role::Button, "Restart Tidemark"),
            );
            control(ControlId::Quit, actionable(Role::Button, "Quit Tidemark"));
        }
    }

    // The footer is always visible, so Apply/Save belong to every tab.
    control(ControlId::Apply, actionable(Role::Button, "Apply"));
    control(ControlId::Save, actionable(Role::Button, "Save"));

    let mut root = labelled(Role::Window, "Tidemark Settings");
    root.set_description("Native Rust and GPUI settings for the Tidemark taskbar pill.");
    let mut children = vec![TAB_LIST_ID];
    children.extend(control_ids);
    root.set_children(children);
    nodes.push((ROOT_ID, root));

    let mut tree = TreeInfo::new(ROOT_ID);
    tree.toolkit_name = Some("GPUI".to_string());
    tree.toolkit_version = Some("0.2.2".to_string());

    let focus = focus_order(&nodes)
        .nth(snapshot.focused_index)
        .unwrap_or(TAB_LIST_ID);
    TreeUpdate {
        nodes,
        tree: Some(tree),
        tree_id: TreeId::ROOT,
        focus,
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

/// Dispatch actions on the GPUI thread through the app's existing wake loop.
struct QueueActions(flume::Sender<ActionRequest>);

impl ActionHandler for QueueActions {
    fn do_action(&mut self, request: ActionRequest) {
        if self.0.send(request).is_ok() {
            super::wake::wake();
        }
    }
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

/// True when `hwnd` holds the keyboard focus a user would perceive: it is the
/// thread's focus window (`GetFocus`, read on the window's own thread) and the
/// foreground window. A background thread keeps its focus window after losing
/// activation, so thread focus alone would report a Settings control as
/// focused while the user works in another app.
fn has_keyboard_focus(hwnd: HWND) -> bool {
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    let thread_focus = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) }.is_ok()
        && info.hwndFocus == hwnd;
    thread_focus && unsafe { GetForegroundWindow() } == hwnd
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
        WM_SETFOCUS | WM_KILLFOCUS => {
            if let Some((adapter, _)) = bridge_for(hwnd) {
                let events = lock(&adapter).update_window_focus_state(msg == WM_SETFOCUS);
                if let Some(events) = events {
                    events.raise();
                }
            }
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
    tree: TreeRef,
    actions: flume::Receiver<ActionRequest>,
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

        let tree = Arc::new(Mutex::new(build_settings_tree(snapshot)));
        let (send, actions) = flume::unbounded();
        let handler = QueueActions(send);

        // Hidden window: the adapter AccessKit designed for subclassing, which
        // also handles focus changes and destroys itself with the window.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let adapter = SubclassingAdapter::new(
                hwnd,
                SnapshotHandler {
                    tree: Arc::clone(&tree),
                },
                handler,
            );
            return Ok(Self {
                kind: HostKind::Subclassing(Box::new(adapter)),
                tree,
                actions,
            });
        }

        // Visible window: `SubclassingAdapter::new` panics here, so route
        // `WM_GETOBJECT` through our own subclass instead.
        // GPUI focuses the window while opening it, before this subclass
        // exists, and the foreground switch can land later without a second
        // `WM_SETFOCUS`. `update` re-syncs on every tree change for that case.
        let focused = has_keyboard_focus(hwnd);
        let adapter = Arc::new(Mutex::new(Adapter::new(hwnd, focused, handler)));
        lock(&VISIBLE_BRIDGES).push((hwnd.0 as isize, Arc::clone(&adapter), Arc::clone(&tree)));
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(settings_wnd_proc), SETTINGS_SUBCLASS_ID, 0);
        }
        Ok(Self {
            kind: HostKind::Visible(VisibleBridge { hwnd, adapter }),
            tree,
            actions,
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
        *lock(&self.tree) = tree.clone();
        let queued = match &mut self.kind {
            HostKind::Subclassing(adapter) => adapter.update_if_active(|| tree),
            HostKind::Visible(bridge) => {
                let mut adapter = lock(&bridge.adapter);
                // GPUI can focus the window during `open_window`, before the
                // subclass exists, so no `WM_SETFOCUS` ever reaches it. Every
                // update re-reads the real focus; the adapter only raises an
                // event when the state actually changes.
                let focused = has_keyboard_focus(bridge.hwnd);
                if let Some(events) = adapter.update_window_focus_state(focused) {
                    events.raise();
                }
                adapter.update_if_active(|| tree)
            }
        };
        if let Some(queued) = queued {
            queued.raise();
        }
    }

    pub fn take_action(&self) -> Option<(usize, bool)> {
        while let Ok(request) = self.actions.try_recv() {
            let activate = match request.action {
                Action::Click => true,
                Action::Focus => false,
                _ => continue,
            };
            let index =
                focus_order(&lock(&self.tree).nodes).position(|id| id == request.target_node);
            if let Some(index) = index {
                return Some((index, activate));
            }
        }
        None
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
        matches!(role, Role::CheckBox | Role::Button | Role::Label)
    }

    fn descendants(root: NodeId, nodes: &HashMap<NodeId, Node>) -> Vec<Node> {
        // Breadth-first so the returned order is the document order: the tab
        // strip must read General, Agents & watch, About.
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

    fn labels_for(active_tab: &'static str, settings: &Settings) -> (Vec<String>, NodeId) {
        let snapshot = SettingsA11ySnapshot::from_settings(settings, active_tab);
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let labels = all
            .iter()
            .filter(|node| interactive(node.role()))
            .filter_map(|node| node.label().map(str::to_string))
            .collect();
        (labels, update.focus)
    }

    #[test]
    fn settings_accesskit_tree_exposes_tabs_and_only_the_active_tab() {
        let settings = Settings::default();
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "General");
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();

        let root = nodes.get(&ROOT_ID).expect("root window node");
        assert_eq!(root.role(), Role::Window);
        assert_eq!(root.label(), Some("Tidemark Settings"));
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
            TABS.to_vec(),
            "every tab is reachable from the root"
        );
        assert_eq!(
            tabs.iter()
                .filter(|tab| tab.is_selected() == Some(true))
                .filter_map(|tab| tab.label())
                .collect::<Vec<_>>(),
            vec!["General"],
            "the active tab is reported as selected"
        );
        // Focus follows the visible selection, not the window root.
        let focused = nodes.get(&update.focus).expect("focus node exists");
        assert_eq!(focused.role(), Role::Tab);
        assert_eq!(focused.label(), Some("General"));

        // No phantom slider: no tab renders `tidemark-theme-opacity`.
        assert!(
            all.iter()
                .all(|node| node.label() != Some("Popover opacity")),
            "the old opacity slider must stay out of the tree"
        );
        assert!(
            all.iter().all(|node| node.role() != Role::Slider),
            "no slider belongs in the Settings tree"
        );

        for control in all.iter().filter(|node| interactive(node.role())) {
            let label = control.label().unwrap_or_default();
            assert!(
                !label.trim().is_empty(),
                "every control needs a non-empty name, got {:?}",
                control.role()
            );
            let state = match control.role() {
                Role::CheckBox | Role::Label => {
                    control.toggled().is_some() || control.value().is_some()
                }
                Role::Button => true,
                other => panic!("unexpected interactive role {other:?}"),
            };
            assert!(state, "control {label:?} carries no value or toggled state");
        }

        // Per-tab scope: General shows its own rows plus the footer.
        let (general, _) = labels_for("General", &settings);
        for label in [
            "24-hour time",
            "Restart Tidemark",
            "Quit Tidemark",
            "Apply",
            "Save",
        ] {
            assert!(
                general.iter().any(|name| name == label),
                "General tree misses {label:?}: {general:?}"
            );
        }
        for label in [
            "Claude",
            "Keep popover open",
            "Quota-ready watch",
            "Tidemark",
            "Export settings",
            "Import settings",
            "Reset to defaults",
        ] {
            assert!(
                !general.iter().any(|name| name == label),
                "General tree leaks {label:?}: {general:?}"
            );
        }

        let (agents, _) = labels_for("Agents & watch", &settings);
        for label in [
            "Claude",
            "Kiro",
            "Codex",
            "Open Design",
            "Copilot",
            "Devin",
            "Antigravity",
            "Grok Bot",
            "Command Code",
            "Qoder",
            "OpenCode",
            "Keep popover open",
            "Quota-ready watch",
            "Apply",
            "Save",
        ] {
            assert!(
                agents.iter().any(|name| name == label),
                "Agents tree misses {label:?}: {agents:?}"
            );
        }
        for label in [
            "Hidden agents",
            "24-hour time",
            "Restart Tidemark",
            "Tidemark",
        ] {
            assert!(
                !agents.iter().any(|name| name == label),
                "Agents tree leaks {label:?}: {agents:?}"
            );
        }

        let (about, _) = labels_for("About", &settings);
        for label in ["Tidemark", "Apply", "Save"] {
            assert!(
                about.iter().any(|name| name == label),
                "About tree misses {label:?}: {about:?}"
            );
        }
        for label in [
            "24-hour time",
            "Keep popover open",
            "Restart Tidemark",
            "Export settings",
            "Import settings",
            "Reset to defaults",
            "Tidemark version",
        ] {
            assert!(
                !about.iter().any(|name| name == label),
                "About tree leaks {label:?}: {about:?}"
            );
        }

        // The About header is one label carrying the version.
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "About");
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let header = all
            .iter()
            .find(|node| node.label() == Some("Tidemark"))
            .expect("About header");
        assert_eq!(header.role(), Role::Label);
        assert!(
            header
                .value()
                .is_some_and(|value| value.starts_with("Tidemark, Version ")),
            "the About header must carry the version, got {:?}",
            header.value()
        );

        // The states come from the snapshot, not from a fixed literal. The
        // pin checkbox lives on the Agents tab.
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "Agents & watch");
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let pinned = all
            .iter()
            .find(|node| node.label() == Some("Keep popover open"))
            .expect("pin checkbox");
        assert_eq!(pinned.toggled(), Some(Toggled::False));

        let mut toggled = settings.clone();
        toggled.quota_pinned = true;
        toggled.quota_watch_enabled = true;
        let snapshot = SettingsA11ySnapshot::from_settings(&toggled, "Agents & watch");
        let updated = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = updated.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let pinned = all
            .iter()
            .find(|node| node.label() == Some("Keep popover open"))
            .expect("pin checkbox after update");
        assert_eq!(pinned.toggled(), Some(Toggled::True));
    }

    #[test]
    fn settings_focus_follows_wired_actions() {
        let mut snapshot = SettingsA11ySnapshot::new("General");
        snapshot.focused_index = 3;
        let general = build_settings_tree(&snapshot);
        assert_eq!(general.focus, NodeId(ControlId::Clock as u64));

        snapshot.active_tab = "Agents & watch";
        // Eleven per-agent checkboxes lead the tab, so index 3 is the first
        // agent and the pin checkbox sits eleven stops later.
        let agents = build_settings_tree(&snapshot);
        assert_eq!(agents.focus, NodeId(ControlId::AgentClaude as u64));
        assert!(!focus_order(&agents.nodes).any(|id| id == general.focus));
        snapshot.focused_index = 14;
        let agents = build_settings_tree(&snapshot);
        assert_eq!(agents.focus, NodeId(ControlId::KeepOpen as u64));
    }

    #[test]
    fn settings_a11y_snapshot_mirrors_typed_settings() {
        let settings = Settings {
            quota_hidden_agents: vec!["kiro".into(), "qoder".into()],
            quota_pinned: true,
            quota_watch_enabled: true,
            time_format_24h: true,
            app_version: "5.0.0-dev".into(),
            ..Settings::default()
        };
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "Agents & watch");
        assert_eq!(snapshot.active_tab, "Agents & watch");
        assert_eq!(
            snapshot.hidden_agents,
            vec!["kiro".to_string(), "qoder".to_string()]
        );
        assert!(snapshot.pinned);
        assert!(snapshot.watch_enabled);
        assert!(snapshot.time_24h);
        assert_eq!(snapshot.app_version, "5.0.0-dev");
    }

    #[test]
    fn settings_agent_checkboxes_reflect_hidden_list() {
        let settings = Settings {
            quota_hidden_agents: vec!["kiro".into()],
            ..Settings::default()
        };
        let snapshot = SettingsA11ySnapshot::from_settings(&settings, "Agents & watch");
        let update = build_settings_tree(&snapshot);
        let nodes: HashMap<NodeId, Node> = update.nodes.iter().cloned().collect();
        let all = descendants(ROOT_ID, &nodes);
        let state = |label: &str| {
            all.iter()
                .find(|node| node.label() == Some(label))
                .unwrap_or_else(|| panic!("{label:?} missing"))
                .toggled()
        };
        // Checked means visible: the hidden agent reads False, the rest True.
        assert_eq!(state("Kiro"), Some(Toggled::False));
        assert_eq!(state("Claude"), Some(Toggled::True));
        assert_eq!(state("Qoder"), Some(Toggled::True));
    }
}
