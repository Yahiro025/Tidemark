//! Native Windows 11 taskbar observation for the host-surface union.
//!
//! Read-only: the primary taskbar's edge, free slot and state are polled on
//! the existing worker cadence so an Explorer restart or an edge move is
//! picked up without extra hooks. The shell's own windows are never changed
//! here. Host-surface priority is strict: MyFinder (Dock.exe running) owns
//! the bar whenever it is available, and while it is, Bloom is neither moved
//! nor told taskbar state.

use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use tauri::{AppHandle, Emitter, Manager};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_GETTASKBARPOS, ABS_AUTOHIDE,
    APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
};

/// The observer rides the reconciliation worker, which wakes far more often
/// during MyFinder menu follow-ups; this gate keeps the taskbar reads at the
/// specified cadence.
const POLL_INTERVAL_MS: i64 = 2000;

/// Tolerance for "flush with the monitor edge": the visible sliver of an
/// auto-hidden bar is within two pixels of it.
const EDGE_TOLERANCE: i32 = 2;

/// Faces reserved at the bar's trailing end for the tray: chevron, promoted
/// icons and the clock. A generous count only shrinks the slot; a slot that
/// stops short of the tray can never let the pill reach it.
const TRAY_FACES: i32 = 4;

/// Smallest icon-group reservation, in bar faces, before any measurement of
/// the running icons exists.
const MIN_ICON_FACES: i32 = 6;

/// UI Automation's default transaction timeout is long enough to stall the
/// shared reconciliation worker if Explorer hangs; a short ceiling only
/// costs one skipped taskbar read.
const UIA_TIMEOUT_MS: u32 = 1000;

/// A sanity window for the bar's short axis: Windows 11's bar is 48 logical
/// pixels, so anything past a few hundred physical pixels is a bogus rect,
/// not a taskbar.
const MAX_THICKNESS: i32 = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceKind {
    #[default]
    Standalone,
    Myfinder,
    Taskbar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

/// `TaskbarAl`: 1 (or missing) centers the icon group, 0 left-aligns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Centered,
    LeftAligned,
}

/// Everything the poll reads from the shell about the primary bar. Physical
/// pixels, screen coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Geometry {
    pub monitor: RECT,
    pub rect: RECT,
    pub edge: Edge,
    pub thickness: i32,
    pub layout: Layout,
    /// Occupied spans along the bar's long axis, measured from the bar's own
    /// buttons through UI Automation, or on a legacy bar from its child
    /// windows (Start, buttons/search, tray). Empty when the shell did
    /// not expose them, in which case `free_slot` falls back to its
    /// conservative layout guess.
    pub occupied: Vec<(i32, i32)>,
}

/// The widest open span inside the bar. Physical pixels, screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Where the main window's frame is anchored, and the frame size the
/// window-local slot was computed against. Physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The taskbar state the frontend needs to decide visibility. The Start
/// menu yields the reported slot (it overlays the bar); auto-hide and
/// fullscreen travel as their own flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VisibleState {
    pub auto_hide: bool,
    pub fullscreen: bool,
    pub start_open: bool,
}

/// Slot geometry in logical pixels, the shape the frontend contract fixes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// The host surface payload, event and command body alike. Logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSurface {
    pub kind: SurfaceKind,
    pub edge: Option<Edge>,
    pub thickness: f64,
    pub slot: Option<LogicalRect>,
    pub scale: f64,
    pub light: bool,
    pub auto_hide: bool,
    pub fullscreen: bool,
}

impl Default for HostSurface {
    fn default() -> Self {
        Self::standalone(true, 1.0)
    }
}

impl HostSurface {
    /// A surface with no taskbar geometry attached.
    fn bare(kind: SurfaceKind, light: bool, scale: f64) -> Self {
        Self {
            kind,
            edge: None,
            thickness: 0.0,
            slot: None,
            scale,
            light,
            auto_hide: false,
            fullscreen: false,
        }
    }

    /// No taskbar observed (Explorer restarting) or its slot unusable.
    pub(crate) fn standalone(light: bool, scale: f64) -> Self {
        Self::bare(SurfaceKind::Standalone, light, scale)
    }

    /// MyDockFinder owns the bar; its own reconciliation stays in charge.
    pub(crate) fn myfinder(light: bool, scale: f64) -> Self {
        Self::bare(SurfaceKind::Myfinder, light, scale)
    }
}

static SURFACE: Mutex<Option<HostSurface>> = Mutex::new(None);
static ANCHOR: Mutex<Option<Anchor>> = Mutex::new(None);
/// The main frame's size before the first taskbar anchor, restored when the
/// host surface leaves the taskbar.
static NOTCH_SIZE: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static LAST_POLL_MS: AtomicI64 = AtomicI64::new(0);

/// Maps the shell's `ABE_*` edge value onto [`Edge`].
pub(crate) fn edge_from_abe(u_edge: u32) -> Option<Edge> {
    match u_edge {
        ABE_LEFT => Some(Edge::Left),
        ABE_TOP => Some(Edge::Top),
        ABE_RIGHT => Some(Edge::Right),
        ABE_BOTTOM => Some(Edge::Bottom),
        _ => None,
    }
}

/// Geometric fallback: which monitor edge a `Shell_TrayWnd` rect is docked
/// to, judged on its intersection with the monitor. An auto-hidden bar
/// slides mostly off its edge, so the visible part is what names it. `None`
/// for a degenerate rect, a floating strip, or a window covering the whole
/// monitor: none of those is the taskbar.
pub(crate) fn edge_from_rects(tray: RECT, monitor: RECT) -> Option<Edge> {
    let left = tray.left.max(monitor.left);
    let top = tray.top.max(monitor.top);
    let right = tray.right.min(monitor.right);
    let bottom = tray.bottom.min(monitor.bottom);
    if right - left <= 0 || bottom - top <= 0 {
        return None;
    }
    let touches_top = top <= monitor.top + EDGE_TOLERANCE;
    let touches_bottom = bottom >= monitor.bottom - EDGE_TOLERANCE;
    let touches_left = left <= monitor.left + EDGE_TOLERANCE;
    let touches_right = right >= monitor.right - EDGE_TOLERANCE;
    // Spans one axis while staying bar-thin along the other, docked to
    // exactly one edge: a full-height half-screen window is a snapped app,
    // not a taskbar.
    if right - left >= monitor.right - monitor.left - EDGE_TOLERANCE
        && bottom - top <= MAX_THICKNESS
        && touches_top != touches_bottom
    {
        return Some(if touches_top { Edge::Top } else { Edge::Bottom });
    }
    if bottom - top >= monitor.bottom - monitor.top - EDGE_TOLERANCE
        && right - left <= MAX_THICKNESS
        && touches_left != touches_right
    {
        return Some(if touches_left { Edge::Left } else { Edge::Right });
    }
    None
}

/// The bar's thickness along its short axis, physical pixels.
pub(crate) fn thickness_of(edge: Edge, rect: RECT) -> i32 {
    match edge {
        Edge::Bottom | Edge::Top => rect.bottom - rect.top,
        Edge::Left | Edge::Right => rect.right - rect.left,
    }
}

/// `TaskbarAl`: 1 (or a missing value) centers the icon group, 0
/// left-aligns it.
pub(crate) fn layout_from_taskbar_al(value: Option<u32>) -> Layout {
    match value {
        Some(0) => Layout::LeftAligned,
        _ => Layout::Centered,
    }
}

/// `SystemUsesLightTheme`: a missing value keeps Windows' light default.
pub(crate) fn light_from_registry(value: Option<u32>) -> bool {
    value != Some(0)
}

/// The widest open span inside the taskbar that Bloom may occupy. The Start
/// button sits at the bar's leading corner and the tray at its trailing
/// end; the icon group is reserved centered (`TaskbarAl=1`) or right after
/// Start (left-aligned). Until the running icons are measured, the group's
/// reservation is a conservative share of the monitor, so the slot can only
/// crowd a bar packed well past a typical icon set. Physical pixels.
#[cfg(test)]
pub(crate) fn free_slot(monitor: RECT, taskbar: RECT, edge: Edge, layout: Layout) -> Option<Slot> {
    free_slot_with(monitor, taskbar, edge, layout, &[])
}

/// `free_slot` with the bar's real occupied spans. Measured spans win over
/// the layout guess, so a centered Windows 11 bar, whose Start button sits
/// beside the icons rather than in the corner, still leaves a clear slot.
pub(crate) fn free_slot_with(
    monitor: RECT,
    taskbar: RECT,
    edge: Edge,
    layout: Layout,
    occupied: &[(i32, i32)],
) -> Option<Slot> {
    let horizontal = matches!(edge, Edge::Bottom | Edge::Top);
    let bar_from = if horizontal { taskbar.left } else { taskbar.top };
    let bar_to = if horizontal { taskbar.right } else { taskbar.bottom };
    let thickness = thickness_of(edge, taskbar);
    let span = bar_to - bar_from;
    let monitor_span = if horizontal {
        monitor.right - monitor.left
    } else {
        monitor.bottom - monitor.top
    };
    if span <= 0 || thickness <= 0 {
        return None;
    }
    if !occupied.is_empty() {
        return span_slot(bar_from, bar_to, thickness, edge, occupied, taskbar);
    }
    let icon_width = match layout {
        Layout::Centered => (monitor_span / 4).max(MIN_ICON_FACES * thickness),
        Layout::LeftAligned => (monitor_span / 3).max(MIN_ICON_FACES * thickness),
    };
    let start = (bar_from, bar_from + thickness);
    let tray = (bar_to - TRAY_FACES * thickness, bar_to);
    let icons = match layout {
        Layout::Centered => {
            let mid = bar_from + span / 2;
            (mid - icon_width / 2, mid + icon_width / 2)
        }
        Layout::LeftAligned => (start.1, start.1 + icon_width),
    };
    span_slot(
        bar_from,
        bar_to,
        thickness,
        edge,
        &[start, icons, tray],
        taskbar,
    )
}

/// The widest gap between reserved spans, mapped onto the bar's long axis.
fn span_slot(
    bar_from: i32,
    bar_to: i32,
    thickness: i32,
    edge: Edge,
    reserved: &[(i32, i32)],
    taskbar: RECT,
) -> Option<Slot> {
    let mut reserved = reserved.to_vec();
    reserved.sort_by_key(|part| part.0);
    let mut best_len = 0;
    let mut best_from = 0;
    let mut cursor = bar_from;
    for (from, to) in reserved {
        let from = from.max(bar_from);
        let to = to.min(bar_to);
        if from > cursor && from - cursor > best_len {
            best_len = from - cursor;
            best_from = cursor;
        }
        cursor = cursor.max(to);
    }
    if bar_to > cursor && bar_to - cursor > best_len {
        best_len = bar_to - cursor;
        best_from = cursor;
    }
    if best_len <= 0 {
        return None;
    }
    Some(match edge {
        Edge::Bottom | Edge::Top => Slot {
            x: best_from,
            y: taskbar.top,
            w: best_len,
            h: thickness,
        },
        Edge::Left | Edge::Right => Slot {
            x: taskbar.left,
            y: best_from,
            w: thickness,
            h: best_len,
        },
    })
}

/// A foreground window whose frame covers the whole monitor is a fullscreen
/// yield, the same shape the exclusive-fullscreen probe uses.
pub(crate) fn covers_monitor(window: RECT, monitor: RECT) -> bool {
    window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

/// `ABM_GETSTATE` returns the taskbar's `ABS_*` bits; only `ABS_AUTOHIDE`
/// matters here.
pub(crate) fn auto_hide_from_state(state: u32) -> bool {
    state & ABS_AUTOHIDE != 0
}

/// Whether a newly observed surface warrants an emission. While MyFinder
/// holds the bar, taskbar state changes are suppressed: only a kind
/// transition emits.
pub(crate) fn should_emit(old: Option<&HostSurface>, new: &HostSurface) -> bool {
    match old {
        None => true,
        Some(old) => {
            old.kind != new.kind || (new.kind != SurfaceKind::Myfinder && *old != *new)
        }
    }
}

/// Host-surface union with strict priority: MyFinder (Dock.exe running) >
/// Taskbar > Standalone. While MyFinder is active, Bloom is neither moved
/// nor told taskbar state. An open Start menu yields the reported slot (the
/// window itself stays anchored) because the contract's slot is the one
/// channel it has for that yield.
pub(crate) fn evaluate(
    myfinder_available: bool,
    native_taskbar_hidden: bool,
    geometry: Option<Geometry>,
    visible: VisibleState,
    light: bool,
    scale: f64,
    window: (i32, i32),
) -> (HostSurface, Option<Anchor>) {
    if myfinder_available {
        return (HostSurface::myfinder(light, scale), None);
    }
    let Some(geometry) = geometry else {
        return (HostSurface::standalone(light, scale), None);
    };
    // A hidden native taskbar (legacy mode) offers no visible slot either.
    if native_taskbar_hidden {
        return (HostSurface::standalone(light, scale), None);
    }
    let Some(slot) = free_slot_with(
        geometry.monitor,
        geometry.rect,
        geometry.edge,
        geometry.layout,
        &geometry.occupied,
    ) else {
        return (HostSurface::standalone(light, scale), None);
    };
    let anchor = anchor_for(&geometry, slot, window);
    let surface = HostSurface {
        kind: SurfaceKind::Taskbar,
        edge: Some(geometry.edge),
        thickness: geometry.thickness as f64 / scale,
        // Window-local: the frontend paints inside the anchored frame, so
        // the band's offset from the window's own origin is what it needs.
        slot: (!visible.start_open).then(|| local_slot(slot, anchor, scale)),
        scale,
        light,
        auto_hide: visible.auto_hide,
        fullscreen: visible.fullscreen,
    };
    (surface, Some(anchor))
}

/// Anchors the frame to the whole primary monitor. The bar's slot sits on
/// the monitor's own edge inside that frame, so the rest of the frame is
/// real room for hover cards and the full dropdown instead of a strip-sized
/// canvas that would force the menu to scroll.
fn anchor_for(geometry: &Geometry, _slot: Slot, _window: (i32, i32)) -> Anchor {
    let monitor = geometry.monitor;
    Anchor {
        x: monitor.left,
        y: monitor.top,
        width: monitor.right - monitor.left,
        height: monitor.bottom - monitor.top,
    }
}

/// The slot in the window's own logical pixels, clamped to the frame, the
/// shape the frontend contract fixes.
fn local_slot(slot: Slot, anchor: Anchor, scale: f64) -> LogicalRect {
    let x = ((slot.x - anchor.x) as f64 / scale).max(0.0);
    let y = ((slot.y - anchor.y) as f64 / scale).max(0.0);
    let right = (anchor.width as f64 / scale).max(x);
    let bottom = (anchor.height as f64 / scale).max(y);
    LogicalRect {
        x,
        y,
        w: (slot.w as f64 / scale).min(right - x).max(0.0),
        h: (slot.h as f64 / scale).min(bottom - y).max(0.0),
    }
}

/// Reads one `REG_DWORD` under HKCU, the inline open/query/close pattern the
/// accent-color reader uses.
unsafe fn read_user_dword(
    subkey: windows::core::PCWSTR,
    name: windows::core::PCWSTR,
) -> Option<u32> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    };
    let mut hkey = HKEY::default();
    if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_err() {
        return None;
    }
    let mut kind = REG_DWORD;
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ok = RegQueryValueExW(
        hkey,
        name,
        None,
        Some(&mut kind),
        Some(&mut data as *mut u32 as *mut u8),
        Some(&mut size),
    )
    .is_ok()
        && kind == REG_DWORD;
    let _ = RegCloseKey(hkey);
    ok.then_some(data)
}

/// Light or dark material, from `SystemUsesLightTheme`.
fn observe_light() -> bool {
    unsafe {
        light_from_registry(read_user_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
        ))
    }
}

/// Centered vs left-aligned icons, from `TaskbarAl`.
fn observe_layout() -> Layout {
    unsafe {
        layout_from_taskbar_al(read_user_dword(
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            w!("TaskbarAl"),
        ))
    }
}

/// The primary taskbar's edge and rect. `ABM_GETTASKBARPOS` is the shell's
/// own answer and stays correct while the bar auto-hides; the tray window's
/// rect is the fallback when Explorer refuses the query (it can while the
/// bar rebuilds).
fn observe_geometry(monitor: RECT) -> Option<Geometry> {
    unsafe {
        let mut edge = None;
        let mut rect = RECT::default();
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        if SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) != 0 {
            rect = abd.rc;
            edge = edge_from_abe(abd.uEdge);
        }
        if edge.is_none() {
            if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
                if GetWindowRect(tray, &mut rect).is_ok() {
                    edge = edge_from_rects(rect, monitor);
                }
            }
        }
        let edge = edge?;
        let thickness = thickness_of(edge, rect);
        if !(1..=MAX_THICKNESS).contains(&thickness) {
            return None;
        }
        Some(Geometry {
            monitor,
            rect,
            edge,
            thickness,
            layout: observe_layout(),
            occupied: observe_occupied(rect, edge)?,
        })
    }
}

/// The bar's occupied spans along its long axis. UI Automation's buttons
/// (Start, Search, Task View, every task button and the tray's buttons) are
/// the real geometry: Windows 11 draws them in XAML, and its legacy
/// `ReBarWindow32` child keeps a stale, capped rect (on build 26300 it
/// reported [406,1066] while task buttons ran to 1451), so trusting it put
/// the strip over live task buttons. Without UIA buttons, a legacy bar falls
/// back to its child windows; a XAML bar yields `None`, because no slot is
/// better than a slot over the user's apps.
fn observe_occupied(bar: RECT, edge: Edge) -> Option<Vec<(i32, i32)>> {
    let Ok(bar_hwnd) = (unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }) else {
        return Some(Vec::new());
    };
    let spans = observe_buttons(bar_hwnd)
        .map(|buttons| long_axis_spans(bar, edge, &buttons))
        .unwrap_or_default();
    if !spans.is_empty() {
        return Some(spans);
    }
    if is_xaml_bar(bar_hwnd) {
        return None;
    }
    Some(legacy_child_spans(bar_hwnd, bar, edge))
}

/// Rects mapped to spans along the bar's long axis, clipped to the bar.
/// Rects with no area (UIA's hidden elements) reserve nothing. Only the long
/// axis is read, so an auto-hidden bar sliding off its edge keeps its spans.
pub(crate) fn long_axis_spans(bar: RECT, edge: Edge, rects: &[RECT]) -> Vec<(i32, i32)> {
    let horizontal = matches!(edge, Edge::Bottom | Edge::Top);
    let (span_from, span_to) = if horizontal {
        (bar.left, bar.right)
    } else {
        (bar.top, bar.bottom)
    };
    rects
        .iter()
        .filter(|rect| rect.right > rect.left && rect.bottom > rect.top)
        .map(|rect| {
            let (from, to) = if horizontal {
                (rect.left, rect.right)
            } else {
                (rect.top, rect.bottom)
            };
            (from.max(span_from), to.min(span_to))
        })
        .filter(|(from, to)| to > from)
        .collect()
}

thread_local! {
    /// One UI Automation client for the observing thread (the reconciliation
    /// worker, which lives as long as Bloom), created in its COM apartment.
    static AUTOMATION: Option<windows::Win32::UI::Accessibility::IUIAutomation> =
        unsafe { new_automation() };
}

unsafe fn new_automation() -> Option<windows::Win32::UI::Accessibility::IUIAutomation> {
    use windows::core::Interface;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, IUIAutomation2};
    // Never uninitialized: the worker thread outlives every poll.
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let automation: IUIAutomation =
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
    if let Ok(timeouts) = automation.cast::<IUIAutomation2>() {
        let _ = timeouts.SetConnectionTimeout(UIA_TIMEOUT_MS);
        let _ = timeouts.SetTransactionTimeout(UIA_TIMEOUT_MS);
    }
    Some(automation)
}

/// Every button UI Automation finds under the bar, in one cached
/// round trip. `None` when UIA is unavailable or Explorer did not answer.
fn observe_buttons(bar_hwnd: windows::Win32::Foundation::HWND) -> Option<Vec<RECT>> {
    use windows::Win32::UI::Accessibility::{
        TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
        UIA_ControlTypePropertyId,
    };
    AUTOMATION.with(|automation| unsafe {
        let automation = automation.as_ref()?;
        let cache = automation.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_ControlTypePropertyId).ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let every = automation.CreateTrueCondition().ok()?;
        let found = automation
            .ElementFromHandle(bar_hwnd)
            .ok()?
            .FindAllBuildCache(TreeScope_Descendants, &every, &cache)
            .ok()?;
        let mut rects = Vec::new();
        for index in 0..found.Length().ok()? {
            let Ok(element) = found.GetElement(index) else {
                continue;
            };
            if element.CachedControlType().ok() != Some(UIA_ButtonControlTypeId) {
                continue;
            }
            if let Ok(rect) = element.CachedBoundingRectangle() {
                rects.push(rect);
            }
        }
        Some(rects)
    })
}

/// Windows 11's bar hosts its buttons in a XAML island; its legacy child
/// windows no longer describe them.
fn is_xaml_bar(bar_hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
    unsafe {
        FindWindowExW(
            Some(bar_hwnd),
            None,
            w!("Windows.UI.Composition.DesktopWindowContentBridge"),
            PCWSTR::null(),
        )
        .is_ok()
    }
}

/// The bar's occupied spans along its long axis, read from the child windows
/// the shell exposes: Start, the buttons/search rebar, and the tray. These
/// are the real geometry on a legacy bar, so a centered bar's Start button is
/// excluded wherever it actually sits.
fn legacy_child_spans(
    bar_hwnd: windows::Win32::Foundation::HWND,
    bar: RECT,
    edge: Edge,
) -> Vec<(i32, i32)> {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetClassNameW};
    const PARTS: [&str; 3] = ["Start", "ReBarWindow32", "TrayNotifyWnd"];
    let mut rects = Vec::new();
    unsafe {
        let mut child = windows::Win32::Foundation::HWND::default();
        loop {
            let Ok(next) = FindWindowExW(
                Some(bar_hwnd),
                Some(child),
                PCWSTR::null(),
                PCWSTR::null(),
            ) else {
                break;
            };
            if next == child || next.is_invalid() {
                break;
            }
            child = next;
            let mut class = [0u16; 64];
            let len = GetClassNameW(child, &mut class) as usize;
            if !PARTS.contains(&String::from_utf16_lossy(&class[..len]).as_str()) {
                continue;
            }
            let mut rect = RECT::default();
            if GetWindowRect(child, &mut rect).is_ok() {
                rects.push(rect);
            }
        }
    }
    long_axis_spans(bar, edge, &rects)
}

/// Auto-hide from `ABM_GETSTATE`, fullscreen from the foreground window's
/// frame, Start menu from its visible CoreWindow.
fn observe_visible(monitor: RECT) -> VisibleState {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        let state = SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32;
        VisibleState {
            auto_hide: auto_hide_from_state(state),
            fullscreen: foreground_covers(monitor),
            start_open: start_menu_visible(),
        }
    }
}

/// A foreground window covering the monitor, ignoring Bloom's own windows.
fn foreground_covers(monitor: RECT) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id() {
            return false;
        }
        let mut rect = RECT::default();
        let read = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
            || GetWindowRect(hwnd, &mut rect).is_ok();
        read && covers_monitor(rect, monitor)
    }
}

/// The Start menu surfaces as a visible top-level CoreWindow titled "Start"
/// (the Search pane is titled "Search"), the same identity the notch's own
/// foreground classifier accepts.
fn start_menu_visible() -> bool {
    unsafe {
        for title in [w!("Start"), w!("Search")] {
            if let Ok(hwnd) = FindWindowW(w!("Windows.UI.Core.CoreWindow"), title) {
                // Windows 11 keeps both CoreWindows alive and nominally
                // visible after they close, so visibility alone would read
                // "open" forever and withhold the slot. DWM cloaks the
                // closed surfaces; uncloaked means it is really on screen.
                if IsWindowVisible(hwnd).as_bool() && !window_cloaked(hwnd) {
                    return true;
                }
            }
        }
        false
    }
}

/// Whether DWM is compositing the window. A failed read counts as uncloaked.
fn window_cloaked(hwnd: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    let mut cloaked = 0u32;
    let read = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
    };
    read.is_ok() && cloaked != 0
}

/// The taskbar's own DPI scale; 1.0 whenever the bar cannot be asked.
fn observe_scale() -> f64 {
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    unsafe {
        let scale = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .map(|tray| GetDpiForWindow(tray) as f64 / 96.0)
            .unwrap_or(1.0);
        if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        }
    }
}

/// Observes once, stores the anchor for the pin loop, and emits
/// `host-surface-changed` only when the surface changed.
pub fn poll(app: &AppHandle, monitor: RECT) {
    let now = crate::utils::get_now_ms();
    if now.saturating_sub(LAST_POLL_MS.load(Ordering::Relaxed)) < POLL_INTERVAL_MS {
        return;
    }
    LAST_POLL_MS.store(now, Ordering::Relaxed);
    let hidden = crate::state::NATIVE_TASKBAR_HIDDEN.load(Ordering::Relaxed);
    let window = app
        .get_webview_window("main")
        .and_then(|win| win.outer_size().ok())
        .map(|size| (size.width as i32, size.height as i32))
        .unwrap_or((0, 0));
    // Captured before the first taskbar pin, so leaving the taskbar restores
    // the notch's own canvas instead of a monitor-sized window.
    if window.0 > 0 && window.1 > 0 {
        if let Ok(mut size) = NOTCH_SIZE.lock() {
            if size.is_none() {
                *size = Some(window);
            }
        }
    }
    let (surface, anchor) = evaluate(
        crate::myfinder::get_myfinder_state().available,
        hidden,
        observe_geometry(monitor),
        observe_visible(monitor),
        observe_light(),
        observe_scale(),
        window,
    );
    if let Ok(mut slot) = ANCHOR.lock() {
        *slot = anchor;
    }
    if let Ok(mut current) = SURFACE.lock() {
        if !should_emit(current.as_ref(), &surface) {
            return;
        }
        *current = Some(surface);
        drop(current);
        let _ = app.emit("host-surface-changed", surface);
    }
}

/// The physical top-left corner the main window is anchored to, when the
/// native taskbar owns the surface. `None` keeps the existing notch target.
pub fn anchor_target() -> Option<(i32, i32)> {
    ANCHOR.lock().ok().and_then(|anchor| anchor.map(|a| (a.x, a.y)))
}

/// The monitor-sized frame the taskbar surface needs so the dropdown shows
/// every row, physical pixels. `None` outside taskbar mode.
pub fn anchor_size() -> Option<(i32, i32)> {
    ANCHOR
        .lock()
        .ok()
        .and_then(|anchor| anchor.map(|a| (a.width, a.height)))
}

/// The notch canvas size captured before the first taskbar anchor.
pub fn restore_size() -> Option<(i32, i32)> {
    NOTCH_SIZE.lock().ok().and_then(|size| *size)
}

/// The latest host surface for `get_host_surface`; the default is a
/// standalone surface before the first poll lands.
pub fn current() -> HostSurface {
    match SURFACE.lock() {
        Ok(surface) => surface.unwrap_or_default(),
        Err(_) => HostSurface::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::ABS_ALWAYSONTOP;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn geometry_bottom() -> Geometry {
        Geometry {
            monitor: rect(0, 0, 1920, 1080),
            rect: rect(0, 1032, 1920, 1080),
            edge: Edge::Bottom,
            thickness: 48,
            layout: Layout::Centered,
            occupied: Vec::new(),
        }
    }

    fn geometry_left() -> Geometry {
        Geometry {
            monitor: rect(0, 0, 1080, 1920),
            rect: rect(0, 0, 48, 1920),
            edge: Edge::Left,
            thickness: 48,
            layout: Layout::Centered,
            occupied: Vec::new(),
        }
    }

    /// The main frame's physical size used by every anchor assertion.
    const WINDOW: (i32, i32) = (1920, 525);

    #[test]
    fn abe_values_map_to_edges() {
        assert_eq!(edge_from_abe(ABE_LEFT), Some(Edge::Left));
        assert_eq!(edge_from_abe(ABE_TOP), Some(Edge::Top));
        assert_eq!(edge_from_abe(ABE_RIGHT), Some(Edge::Right));
        assert_eq!(edge_from_abe(ABE_BOTTOM), Some(Edge::Bottom));
        assert_eq!(edge_from_abe(9), None);
    }

    #[test]
    fn geometric_fallback_detects_all_four_edges_from_literal_rects() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(
            edge_from_rects(rect(0, 1032, 1920, 1080), monitor),
            Some(Edge::Bottom)
        );
        assert_eq!(edge_from_rects(rect(0, 0, 1920, 48), monitor), Some(Edge::Top));
        assert_eq!(edge_from_rects(rect(0, 0, 48, 1080), monitor), Some(Edge::Left));
        assert_eq!(
            edge_from_rects(rect(1872, 0, 1920, 1080), monitor),
            Some(Edge::Right)
        );
    }

    #[test]
    fn geometric_fallback_reads_the_visible_sliver_of_an_auto_hidden_bar() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(
            edge_from_rects(rect(0, 1078, 1920, 1126), monitor),
            Some(Edge::Bottom)
        );
        assert_eq!(
            edge_from_rects(rect(1918, 0, 1968, 1080), monitor),
            Some(Edge::Right)
        );
    }

    #[test]
    fn geometric_fallback_rejects_floating_full_cover_and_degenerate_rects() {
        let monitor = rect(0, 0, 1920, 1080);
        // A floating strip is not the taskbar.
        assert_eq!(edge_from_rects(rect(500, 500, 900, 548), monitor), None);
        // A window covering the monitor names no single edge.
        assert_eq!(edge_from_rects(rect(0, 0, 1920, 1080), monitor), None);
        assert_eq!(edge_from_rects(rect(10, 10, 10, 20), monitor), None);
        // A full-height snapped window at the left edge is an app, not a
        // bar: the strip is far too wide to be a taskbar.
        assert_eq!(edge_from_rects(rect(0, 0, 900, 1080), monitor), None);
    }

    #[test]
    fn centered_layout_picks_the_widest_flank_between_start_icons_and_tray() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 1032, 1920, 1080);
        // Start [0,48], icons [720,1200], tray [1728,1920]; widest gap
        // [48,720].
        assert_eq!(
            free_slot(monitor, bar, Edge::Bottom, Layout::Centered),
            Some(Slot {
                x: 48,
                y: 1032,
                w: 672,
                h: 48
            })
        );
    }

    #[test]
    fn left_aligned_layout_places_the_slot_after_start_and_the_icons() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 1032, 1920, 1080);
        // Icons run [48,688]; the gap before the tray is the whole span.
        assert_eq!(
            free_slot(monitor, bar, Edge::Bottom, Layout::LeftAligned),
            Some(Slot {
                x: 688,
                y: 1032,
                w: 1040,
                h: 48
            })
        );
    }

    #[test]
    fn top_bar_slot_is_edge_aligned() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 0, 1920, 48);
        assert_eq!(
            free_slot(monitor, bar, Edge::Top, Layout::Centered),
            Some(Slot {
                x: 48,
                y: 0,
                w: 672,
                h: 48
            })
        );
    }

    #[test]
    fn side_bars_use_the_free_vertical_span_at_the_bar_thickness() {
        let monitor = rect(0, 0, 1080, 1920);
        // Portrait bar: Start [0,48], icons [720,1200], tray [1728,1920];
        // widest vertical gap [48,720].
        assert_eq!(
            free_slot(monitor, rect(0, 0, 48, 1920), Edge::Left, Layout::Centered),
            Some(Slot {
                x: 0,
                y: 48,
                w: 48,
                h: 672
            })
        );
        assert_eq!(
            free_slot(
                monitor,
                rect(1032, 0, 1080, 1920),
                Edge::Right,
                Layout::Centered
            ),
            Some(Slot {
                x: 1032,
                y: 48,
                w: 48,
                h: 672
            })
        );
    }

    #[test]
    fn no_slot_when_reservations_fill_a_tiny_bar() {
        let monitor = rect(0, 0, 200, 48);
        assert_eq!(
            free_slot(monitor, rect(0, 0, 200, 48), Edge::Bottom, Layout::Centered),
            None
        );
    }

    #[test]
    fn measured_spans_place_the_slot_clear_of_a_centered_start_button() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 1032, 1920, 1080);
        // The live centered bar: Start [574,630], buttons/search [630,1070],
        // tray [1559,1920]. The widest clear span is the empty left flank.
        let occupied = [(574, 630), (630, 1070), (1559, 1920)];
        assert_eq!(
            free_slot_with(monitor, bar, Edge::Bottom, Layout::Centered, &occupied),
            Some(Slot {
                x: 0,
                y: 1032,
                w: 574,
                h: 48
            })
        );
    }

    #[test]
    fn measured_spans_clamp_to_the_bar_and_merge_adjacent_parts() {
        let monitor = rect(0, 0, 1080, 1920);
        let bar = rect(0, 0, 48, 1920);
        // Start and buttons/search touch; the tray ends at the bar's edge.
        // Spans outside the bar are clipped, so they cannot fake a gap.
        let occupied = [(0, 48), (48, 700), (1700, 2100)];
        assert_eq!(
            free_slot_with(monitor, bar, Edge::Left, Layout::Centered, &occupied),
            Some(Slot {
                x: 0,
                y: 700,
                w: 48,
                h: 1000
            })
        );
    }

    #[test]
    fn uia_buttons_keep_the_slot_off_live_task_buttons() {
        // Measured on Windows 11 build 26300 at 125%: the legacy rebar
        // reported [406,1066] while UI Automation's buttons ran from Start
        // at 350 to the last task button at 1451, tray from 1523. The rebar
        // span put the strip over seven live task buttons; the buttons
        // leave only the left flank.
        let monitor = rect(0, 0, 1920, 1200);
        let bar = rect(0, 1140, 1920, 1200);
        let mut buttons = vec![
            rect(350, 1140, 406, 1200),
            rect(406, 1140, 461, 1200),
            rect(461, 1140, 516, 1200),
        ];
        buttons.extend((0..17).map(|i| rect(516 + 55 * i, 1140, 571 + 55 * i, 1200)));
        for (left, right) in [
            (1523, 1563),
            (1563, 1603),
            (1603, 1658),
            (1663, 1693),
            (1698, 1728),
            (1733, 1768),
            (1778, 1865),
            (1870, 1900),
            (1905, 1920),
        ] {
            buttons.push(rect(left, 1140, right, 1200));
        }
        // An element UIA reports with no height is hidden; it reserves
        // nothing, even inside the open flank.
        buttons.push(rect(100, 1140, 200, 1140));
        let occupied = long_axis_spans(bar, Edge::Bottom, &buttons);
        assert_eq!(
            free_slot_with(monitor, bar, Edge::Bottom, Layout::Centered, &occupied),
            Some(Slot {
                x: 0,
                y: 1140,
                w: 350,
                h: 60
            })
        );
    }

    #[test]
    fn auto_hide_reads_only_the_appbar_autohide_bit() {
        assert!(auto_hide_from_state(ABS_AUTOHIDE));
        assert!(auto_hide_from_state(ABS_AUTOHIDE | ABS_ALWAYSONTOP));
        assert!(!auto_hide_from_state(0));
        assert!(!auto_hide_from_state(ABS_ALWAYSONTOP));
    }

    #[test]
    fn fullscreen_is_a_foreground_rect_covering_the_monitor() {
        let monitor = rect(0, 0, 1920, 1080);
        assert!(covers_monitor(rect(0, 0, 1920, 1080), monitor));
        assert!(covers_monitor(rect(-8, -8, 1928, 1088), monitor));
        assert!(!covers_monitor(rect(0, 0, 1919, 1080), monitor));
        assert!(!covers_monitor(rect(0, 0, 1920, 900), monitor));
    }

    #[test]
    fn taskbar_al_zero_is_left_aligned_and_missing_is_centered() {
        assert_eq!(layout_from_taskbar_al(Some(0)), Layout::LeftAligned);
        assert_eq!(layout_from_taskbar_al(Some(1)), Layout::Centered);
        assert_eq!(layout_from_taskbar_al(None), Layout::Centered);
    }

    #[test]
    fn missing_light_theme_value_defaults_to_light() {
        assert!(light_from_registry(Some(1)));
        assert!(!light_from_registry(Some(0)));
        assert!(light_from_registry(None));
    }

    #[test]
    fn myfinder_outranks_a_live_taskbar_and_suppresses_its_state() {
        let (surface, anchor) = evaluate(
            true,
            false,
            Some(geometry_bottom()),
            VisibleState {
                auto_hide: true,
                fullscreen: true,
                start_open: true,
            },
            true,
            1.0,
            WINDOW,
        );
        assert_eq!(surface.kind, SurfaceKind::Myfinder);
        assert_eq!(surface.edge, None);
        assert_eq!(surface.slot, None);
        assert_eq!(anchor, None);
    }

    #[test]
    fn standalone_when_no_taskbar_or_the_legacy_bar_is_hidden() {
        let (surface, anchor) =
            evaluate(false, false, None, VisibleState::default(), true, 1.0, WINDOW);
        assert_eq!(surface.kind, SurfaceKind::Standalone);
        assert_eq!(surface.slot, None);
        assert_eq!(anchor, None);

        let (surface, anchor) = evaluate(
            false,
            true,
            Some(geometry_bottom()),
            VisibleState::default(),
            true,
            1.0,
            WINDOW,
        );
        assert_eq!(surface.kind, SurfaceKind::Standalone);
        assert_eq!(anchor, None);
    }

    #[test]
    fn taskbar_surface_reports_slot_and_anchor_in_physical_pixels() {
        let (surface, anchor) = evaluate(
            false,
            false,
            Some(geometry_bottom()),
            VisibleState {
                auto_hide: true,
                ..Default::default()
            },
            false,
            1.5,
            WINDOW,
        );
        assert_eq!(surface.kind, SurfaceKind::Taskbar);
        assert_eq!(surface.edge, Some(Edge::Bottom));
        // 48 physical px at 150% is 32 logical px.
        assert_eq!(surface.thickness, 32.0);
        // Window-local: the frame is the whole monitor, so the band's
        // offset is its screen offset in logical pixels.
        let slot = surface.slot.unwrap();
        assert_eq!((slot.x, slot.y, slot.w, slot.h), (32.0, 688.0, 448.0, 32.0));
        assert!(surface.auto_hide);
        assert!(!surface.fullscreen);
        assert!(!surface.light);
        let anchor = anchor.unwrap();
        assert_eq!((anchor.x, anchor.y), (0, 0));
        assert_eq!((anchor.width, anchor.height), (1920, 1080));
    }

    #[test]
    fn side_bar_anchors_the_full_monitor_frame() {
        let (surface, anchor) = evaluate(
            false,
            false,
            Some(geometry_left()),
            VisibleState::default(),
            true,
            1.0,
            WINDOW,
        );
        assert_eq!(surface.edge, Some(Edge::Left));
        let slot = surface.slot.unwrap();
        assert_eq!((slot.x, slot.y), (0.0, 48.0));
        assert_eq!((slot.w, slot.h), (48.0, 672.0));
        let anchor = anchor.unwrap();
        assert_eq!((anchor.x, anchor.y), (0, 0));
        assert_eq!((anchor.width, anchor.height), (1080, 1920));
    }

    #[test]
    fn start_menu_open_yields_the_slot_but_keeps_the_anchor() {
        let (surface, anchor) = evaluate(
            false,
            false,
            Some(geometry_bottom()),
            VisibleState {
                start_open: true,
                ..Default::default()
            },
            true,
            1.0,
            WINDOW,
        );
        assert_eq!(surface.kind, SurfaceKind::Taskbar);
        // The Start menu overlays the bar: the slot yields, the window
        // stays anchored.
        assert_eq!(surface.slot, None);
        assert!(anchor.is_some());
    }

    #[test]
    fn emissions_fire_on_change_but_never_while_myfinder_holds_the_bar() {
        let standalone = HostSurface::standalone(true, 1.0);
        let myfinder = HostSurface::myfinder(true, 1.0);
        assert!(should_emit(None, &standalone));
        // Entering and leaving MyFinder always emits.
        assert!(should_emit(Some(&standalone), &myfinder));
        assert!(should_emit(Some(&myfinder), &standalone));
        // Any change while it stays active is suppressed, even a real one.
        assert!(!should_emit(Some(&myfinder), &myfinder));
        let mut darker = myfinder;
        darker.light = false;
        assert!(!should_emit(Some(&myfinder), &darker));
        // Taskbar surfaces emit on any field change and not otherwise.
        let (taskbar, _) = evaluate(
            false,
            false,
            Some(geometry_bottom()),
            VisibleState::default(),
            true,
            1.0,
            WINDOW,
        );
        let mut yielded = taskbar;
        yielded.slot = None;
        assert!(should_emit(Some(&taskbar), &yielded));
        assert!(!should_emit(Some(&taskbar), &taskbar));
    }

    #[test]
    fn payload_serializes_the_fixed_frontend_contract() {
        let surface = HostSurface {
            kind: SurfaceKind::Taskbar,
            edge: Some(Edge::Bottom),
            thickness: 32.0,
            slot: Some(LogicalRect {
                x: 32.0,
                y: 688.0,
                w: 448.0,
                h: 32.0,
            }),
            scale: 1.5,
            light: true,
            auto_hide: false,
            fullscreen: true,
        };
        let value = serde_json::to_value(surface).unwrap();
        assert_eq!(value["kind"], "taskbar");
        assert_eq!(value["edge"], "bottom");
        assert_eq!(value["thickness"], 32.0);
        assert_eq!(value["slot"]["x"], 32.0);
        assert_eq!(value["slot"]["y"], 688.0);
        assert_eq!(value["slot"]["w"], 448.0);
        assert_eq!(value["slot"]["h"], 32.0);
        assert_eq!(value["scale"], 1.5);
        assert_eq!(value["light"], true);
        assert_eq!(value["autoHide"], false);
        assert_eq!(value["fullscreen"], true);

        // Non-taskbar surfaces carry no edge and no slot.
        let bare = serde_json::to_value(HostSurface::myfinder(true, 1.0)).unwrap();
        assert_eq!(bare["kind"], "myfinder");
        assert_eq!(bare["edge"], serde_json::Value::Null);
        assert_eq!(bare["slot"], serde_json::Value::Null);
        assert_eq!(bare["thickness"], 0.0);
        let standalone = serde_json::to_value(HostSurface::standalone(true, 1.0)).unwrap();
        assert_eq!(standalone["kind"], "standalone");
    }
}
