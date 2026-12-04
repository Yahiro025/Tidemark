//! Read-only observation of the primary taskbar.
//!
//! The pill has to sit exactly where the shipping app put it: inside the free
//! span left of the Windows 11 icon group, at the bar's own thickness. This
//! module answers only that: edge, rectangle, free slot, theme tone and state.
//! It never moves, hides, or re-parents a shell window.
//!
//! Windows 11 draws its taskbar buttons in a XAML island, so the legacy
//! `ReBarWindow32` child reports a stale, short span. UI Automation's buttons
//! are the real geometry; without them the slot falls back to the layout
//! guess, which is conservative enough that the pill never covers an icon.
//!
//! Observation runs on its own thread: UIA can take up to a second when
//! Explorer is busy, and the UI thread must never wait on the shell.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, TreeScope_Descendants,
    UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_GETTASKBARPOS,
    ABS_AUTOHIDE, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClassNameW, GetWindowRect, IsWindowVisible,
};

use crate::model::taskbar::{TaskbarBox, TaskbarEdge, TaskbarHostSnapshot};

/// The bar polls at the same cadence as the shell-facing watchers; a slower
/// rate would make an Explorer restart or an edge move look like a glitch.
const POLL_INTERVAL_MS: i64 = 2_000;

/// Tolerance for "flush with the monitor edge": the visible sliver of an
/// auto-hidden bar is within two pixels of it.
const EDGE_TOLERANCE: i32 = 2;

/// Faces reserved at the bar's trailing end for the tray: chevron, promoted
/// icons and the clock.
const TRAY_FACES: i32 = 4;

/// Smallest icon-group reservation, in bar faces, before any measurement of
/// the running icons exists.
const MIN_ICON_FACES: i32 = 6;

/// UIA's default transaction timeout can stall the observer for seconds while
/// Explorer hangs; a short ceiling costs one skipped read.
const UIA_TIMEOUT_MS: u32 = 1_000;

/// A sanity window for the bar's short axis. Windows 11's bar is 48 logical
/// pixels, so anything past a few hundred physical pixels is a bogus rect.
const MAX_THICKNESS: i32 = 256;

/// `TaskbarAl`: 1 (or missing) centers the icon group, 0 left-aligns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Centered,
    LeftAligned,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    pub monitor: RECT,
    pub rect: RECT,
    pub edge: TaskbarEdge,
    pub thickness: i32,
    pub layout: Layout,
    /// Occupied spans along the bar's long axis, in physical pixels. Empty
    /// when the shell exposed none, which falls back to the layout guess.
    pub occupied: Vec<(i32, i32)>,
}

/// Auto-hide, fullscreen and the Start menu, as the bar reports them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VisibleState {
    pub auto_hide: bool,
    pub fullscreen: bool,
    pub start_open: bool,
}

/// Maps the shell's `ABE_*` edge value onto [`TaskbarEdge`].
pub fn edge_from_abe(u_edge: u32) -> Option<TaskbarEdge> {
    match u_edge {
        ABE_LEFT => Some(TaskbarEdge::Left),
        ABE_TOP => Some(TaskbarEdge::Top),
        ABE_RIGHT => Some(TaskbarEdge::Right),
        ABE_BOTTOM => Some(TaskbarEdge::Bottom),
        _ => None,
    }
}

/// Geometric fallback: which monitor edge a `Shell_TrayWnd` rect is docked
/// to. An auto-hidden bar slides mostly off its edge, so the visible part is
/// what names it. `None` for a degenerate rect, a floating strip, or a window
/// covering the whole monitor.
pub fn edge_from_rects(tray: RECT, monitor: RECT) -> Option<TaskbarEdge> {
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
    if right - left >= monitor.right - monitor.left - EDGE_TOLERANCE
        && bottom - top <= MAX_THICKNESS
        && touches_top != touches_bottom
    {
        return Some(if touches_top {
            TaskbarEdge::Top
        } else {
            TaskbarEdge::Bottom
        });
    }
    if bottom - top >= monitor.bottom - monitor.top - EDGE_TOLERANCE
        && right - left <= MAX_THICKNESS
        && touches_left != touches_right
    {
        return Some(if touches_left {
            TaskbarEdge::Left
        } else {
            TaskbarEdge::Right
        });
    }
    None
}

/// The bar's thickness along its short axis, physical pixels.
pub fn thickness_of(edge: TaskbarEdge, rect: RECT) -> i32 {
    match edge {
        TaskbarEdge::Bottom | TaskbarEdge::Top => rect.bottom - rect.top,
        TaskbarEdge::Left | TaskbarEdge::Right => rect.right - rect.left,
    }
}

/// `TaskbarAl`: 1 (or a missing value) centers the icon group.
pub fn layout_from_taskbar_al(value: Option<u32>) -> Layout {
    match value {
        Some(0) => Layout::LeftAligned,
        _ => Layout::Centered,
    }
}

/// `SystemUsesLightTheme`: a missing value keeps the light default, which is
/// what the pill's dark-ink theme is built for.
pub fn light_from_registry(value: Option<u32>) -> bool {
    value != Some(0)
}

/// The widest open span inside the bar. The Start button and the tray are
/// reserved at the corners; the icon group is reserved centered or right
/// after Start. Until real buttons are measured the reservation is a
/// conservative share of the monitor.
pub fn free_slot(
    monitor: RECT,
    taskbar: RECT,
    edge: TaskbarEdge,
    layout: Layout,
) -> Option<TaskbarBox> {
    free_slot_with(monitor, taskbar, edge, layout, &[])
}

/// [`free_slot`] with the bar's real occupied spans. Measured spans win over
/// the layout guess, so a centered Windows 11 bar, whose Start button sits
/// beside the icons rather than in the corner, still leaves a clear slot.
pub fn free_slot_with(
    monitor: RECT,
    taskbar: RECT,
    edge: TaskbarEdge,
    layout: Layout,
    occupied: &[(i32, i32)],
) -> Option<TaskbarBox> {
    let horizontal = edge.is_horizontal();
    let bar_from = if horizontal {
        taskbar.left
    } else {
        taskbar.top
    };
    let bar_to = if horizontal {
        taskbar.right
    } else {
        taskbar.bottom
    };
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
    edge: TaskbarEdge,
    reserved: &[(i32, i32)],
    taskbar: RECT,
) -> Option<TaskbarBox> {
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
        TaskbarEdge::Bottom | TaskbarEdge::Top => {
            TaskbarBox::new(best_from, taskbar.top, best_len, thickness)
        }
        TaskbarEdge::Left | TaskbarEdge::Right => {
            TaskbarBox::new(taskbar.left, best_from, thickness, best_len)
        }
    })
}

/// A foreground window whose frame covers the whole monitor is a fullscreen
/// yield.
pub fn covers_monitor(window: RECT, monitor: RECT) -> bool {
    window.left <= monitor.left
        && window.top <= monitor.top
        && window.right >= monitor.right
        && window.bottom >= monitor.bottom
}

/// `ABM_GETSTATE` returns the bar's `ABS_*` bits; only `ABS_AUTOHIDE` matters.
pub fn auto_hide_from_state(state: u32) -> bool {
    state & ABS_AUTOHIDE != 0
}

/// Rects mapped to spans along the bar's long axis, clipped to the bar. Rects
/// with no area (UIA's hidden elements) reserve nothing.
pub fn long_axis_spans(bar: RECT, edge: TaskbarEdge, rects: &[RECT]) -> Vec<(i32, i32)> {
    let horizontal = edge.is_horizontal();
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

/// Set only by `--shot-all`. The Start menu withholds the slot in every
/// shipping run; the passive proof needs the pill painted where the shell's
/// own geometry puts it even when a Start or Search pane happens to be open,
/// and it may not dismiss that pane (no input injection).
static PROOF_IGNORES_START_MENU: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Called once by the `--shot-all` proof before the pill's first frame.
pub fn proof_ignores_start_menu() {
    PROOF_IGNORES_START_MENU.store(true, Ordering::SeqCst);
}

fn slot_yielded(visible: VisibleState) -> bool {
    visible.start_open && !proof_flag_set()
}

/// Reads the proof flag. Split out so the unit test can name both states
/// without touching the process-wide static.
fn proof_flag_set() -> bool {
    PROOF_IGNORES_START_MENU.load(Ordering::SeqCst)
}

/// Turns one observation into the model's snapshot. The slot is withheld
/// while the Start menu overlays the bar, because that surface is the one
/// channel the contract has for the yield.
pub fn snapshot_from(
    geometry: Option<&Geometry>,
    visible: VisibleState,
    light: bool,
    scale: f32,
) -> TaskbarHostSnapshot {
    let Some(geometry) = geometry else {
        return TaskbarHostSnapshot {
            scale,
            auto_hide: visible.auto_hide,
            fullscreen: visible.fullscreen,
            slot: None,
            dark_taskbar: !light,
            ..TaskbarHostSnapshot::default()
        };
    };
    let slot = free_slot_with(
        geometry.monitor,
        geometry.rect,
        geometry.edge,
        geometry.layout,
        &geometry.occupied,
    );
    TaskbarHostSnapshot {
        edge: geometry.edge,
        bar_rect: TaskbarBox::new(
            geometry.rect.left,
            geometry.rect.top,
            geometry.rect.right - geometry.rect.left,
            geometry.rect.bottom - geometry.rect.top,
        ),
        slot: slot.filter(|_| !slot_yielded(visible)),
        monitor: TaskbarBox::new(
            geometry.monitor.left,
            geometry.monitor.top,
            geometry.monitor.right - geometry.monitor.left,
            geometry.monitor.bottom - geometry.monitor.top,
        ),
        scale,
        auto_hide: visible.auto_hide,
        dark_taskbar: !light,
        fullscreen: visible.fullscreen,
    }
}

/// Reads one `REG_DWORD` under HKCU.
unsafe fn read_user_dword(subkey: PCWSTR, name: PCWSTR) -> Option<u32> {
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

/// Light or dark bar, from `SystemUsesLightTheme`.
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

thread_local! {
    /// One UI Automation client per observing thread, created in its own COM
    /// apartment.
    static AUTOMATION: Option<IUIAutomation> = unsafe { new_automation() };
}

unsafe fn new_automation() -> Option<IUIAutomation> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    // The observer thread outlives every poll, so apartment teardown never
    // matters here.
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let automation: IUIAutomation =
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
    if let Ok(timeouts) = automation.cast::<IUIAutomation2>() {
        let _ = timeouts.SetConnectionTimeout(UIA_TIMEOUT_MS);
        let _ = timeouts.SetTransactionTimeout(UIA_TIMEOUT_MS);
    }
    Some(automation)
}

/// Every button UI Automation finds under the bar, in one cached round trip.
fn observe_buttons(bar_hwnd: HWND) -> Option<Vec<RECT>> {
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
fn is_xaml_bar(bar_hwnd: HWND) -> bool {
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

/// The bar's occupied spans, read from the child windows a legacy bar
/// exposes: Start, the buttons/search rebar, and the tray.
fn legacy_child_spans(bar_hwnd: HWND, bar: RECT, edge: TaskbarEdge) -> Vec<(i32, i32)> {
    const PARTS: [&str; 3] = ["Start", "ReBarWindow32", "TrayNotifyWnd"];
    let mut rects = Vec::new();
    unsafe {
        let mut child = HWND::default();
        loop {
            let Ok(next) =
                FindWindowExW(Some(bar_hwnd), Some(child), PCWSTR::null(), PCWSTR::null())
            else {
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

/// The bar's occupied spans along its long axis. UIA buttons win; a legacy
/// bar falls back to its children; a XAML bar with no UIA yields an empty
/// list, which reserves nothing and therefore yields the widest slot.
fn observe_occupied(bar: RECT, edge: TaskbarEdge) -> Vec<(i32, i32)> {
    let Ok(bar_hwnd) = (unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }) else {
        return Vec::new();
    };
    let spans = observe_buttons(bar_hwnd)
        .map(|buttons| long_axis_spans(bar, edge, &buttons))
        .unwrap_or_default();
    if !spans.is_empty() {
        return spans;
    }
    if is_xaml_bar(bar_hwnd) {
        return Vec::new();
    }
    legacy_child_spans(bar_hwnd, bar, edge)
}

/// The primary bar's edge and rect. `ABM_GETTASKBARPOS` is the shell's own
/// answer and stays correct while the bar auto-hides; the tray window's rect
/// is the fallback while Explorer rebuilds it.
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
            occupied: observe_occupied(rect, edge),
        })
    }
}

/// Auto-hide from `ABM_GETSTATE`, fullscreen from the foreground frame, Start
/// menu from its visible CoreWindow.
fn observe_visible(monitor: RECT) -> VisibleState {
    let state = unsafe {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32
    };
    VisibleState {
        auto_hide: auto_hide_from_state(state),
        fullscreen: foreground_covers(monitor),
        start_open: start_menu_visible(),
    }
}

/// A foreground window covering the monitor, ignoring this process's own
/// windows (the pill itself must never count as fullscreen).
fn foreground_covers(monitor: RECT) -> bool {
    use windows::Win32::Graphics::Dwm::DWMWA_EXTENDED_FRAME_BOUNDS;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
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
/// (the Search pane is titled "Search"). Windows 11 keeps both alive after
/// they close, so an uncloaked window is the only "really open" signal.
fn start_menu_visible() -> bool {
    unsafe {
        for title in [w!("Start"), w!("Search")] {
            if let Ok(hwnd) = FindWindowW(w!("Windows.UI.Core.CoreWindow"), title) {
                if IsWindowVisible(hwnd).as_bool() && !window_cloaked(hwnd) {
                    return true;
                }
            }
        }
        false
    }
}

/// Whether DWM is compositing the window. A failed read counts as uncloaked.
fn window_cloaked(hwnd: HWND) -> bool {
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

/// The primary monitor's full rectangle, physical pixels.
fn primary_monitor() -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
    };
    unsafe {
        let monitor = MonitorFromPoint(
            windows::Win32::Foundation::POINT { x: 0, y: 0 },
            MONITOR_DEFAULTTOPRIMARY,
        );
        if monitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        Some(info.rcMonitor)
    }
}

/// The bar's own DPI scale; 1.0 whenever the bar cannot be asked.
fn observe_scale() -> f32 {
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    unsafe {
        let scale = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .map(|tray| GetDpiForWindow(tray) as f32 / 96.0)
            .unwrap_or(1.0);
        if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        }
    }
}

/// One complete observation. Read-only; safe on any thread with an initialized
/// COM apartment ([`TaskbarWatcher`]'s own thread is).
pub fn observe() -> TaskbarHostSnapshot {
    let scale = observe_scale();
    let Some(monitor) = primary_monitor() else {
        return TaskbarHostSnapshot {
            scale,
            ..TaskbarHostSnapshot::default()
        };
    };
    let geometry = observe_geometry(monitor);
    let visible = observe_visible(monitor);
    snapshot_from(geometry.as_ref(), visible, observe_light(), scale)
}

static LAST_POLL_MS: AtomicI64 = AtomicI64::new(0);
static LATEST: Mutex<Option<TaskbarHostSnapshot>> = Mutex::new(None);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The latest snapshot, for a caller that cannot wait for the next poll.
pub fn latest() -> Option<TaskbarHostSnapshot> {
    LATEST.lock().ok().and_then(|slot| *slot)
}

/// Observes once, rate-limited, stores the result, and wakes the app when the
/// snapshot changed. Returns the snapshot it stored.
fn poll_once() -> Option<TaskbarHostSnapshot> {
    let now = now_ms();
    if now.saturating_sub(LAST_POLL_MS.load(Ordering::Relaxed)) < POLL_INTERVAL_MS {
        return None;
    }
    LAST_POLL_MS.store(now, Ordering::Relaxed);
    let snapshot = observe();
    let changed = match LATEST.lock() {
        Ok(mut slot) => {
            let changed = slot.as_ref() != Some(&snapshot);
            *slot = Some(snapshot);
            changed
        }
        Err(_) => false,
    };
    if changed {
        crate::platform::wake::wake();
    }
    Some(snapshot)
}

/// The observing thread. Dropping it stops the poll after at most one tick.
pub struct TaskbarWatcher {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TaskbarWatcher {
    pub fn start(interval: std::time::Duration) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = std::sync::Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("taskbar-watch".to_string())
            .spawn(move || {
                // The first read happens before the first sleep, so the pill
                // can be placed on its very first frame.
                poll_once();
                let z_step = interval.min(std::time::Duration::from_millis(250));
                while !thread_stop.load(Ordering::SeqCst) {
                    std::thread::sleep(z_step);
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    // Clicking the taskbar or opening Start lifts Shell_TrayWnd
                    // above other topmost windows; catch that within 250 ms
                    // while keeping UIA taskbar polling rate-limited to 1 s.
                    crate::platform::window::check_taskbar_zorder();
                    poll_once();
                }
            })
            .ok();
        TaskbarWatcher { stop, handle }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TaskbarWatcher {
    fn drop(&mut self) {
        self.stop();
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

    #[test]
    fn abe_values_map_to_edges() {
        assert_eq!(edge_from_abe(ABE_LEFT), Some(TaskbarEdge::Left));
        assert_eq!(edge_from_abe(ABE_TOP), Some(TaskbarEdge::Top));
        assert_eq!(edge_from_abe(ABE_RIGHT), Some(TaskbarEdge::Right));
        assert_eq!(edge_from_abe(ABE_BOTTOM), Some(TaskbarEdge::Bottom));
        assert_eq!(edge_from_abe(9), None);
    }

    #[test]
    fn the_geometric_fallback_detects_all_four_edges() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(
            edge_from_rects(rect(0, 1032, 1920, 1080), monitor),
            Some(TaskbarEdge::Bottom)
        );
        assert_eq!(
            edge_from_rects(rect(0, 0, 1920, 48), monitor),
            Some(TaskbarEdge::Top)
        );
        assert_eq!(
            edge_from_rects(rect(0, 0, 48, 1080), monitor),
            Some(TaskbarEdge::Left)
        );
        assert_eq!(
            edge_from_rects(rect(1872, 0, 1920, 1080), monitor),
            Some(TaskbarEdge::Right)
        );
    }

    #[test]
    fn the_fallback_reads_the_visible_sliver_of_an_auto_hidden_bar() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(
            edge_from_rects(rect(0, 1078, 1920, 1126), monitor),
            Some(TaskbarEdge::Bottom)
        );
        assert_eq!(
            edge_from_rects(rect(1918, 0, 1968, 1080), monitor),
            Some(TaskbarEdge::Right)
        );
    }

    #[test]
    fn the_fallback_rejects_floating_full_cover_and_degenerate_rects() {
        let monitor = rect(0, 0, 1920, 1080);
        assert_eq!(edge_from_rects(rect(500, 500, 900, 548), monitor), None);
        assert_eq!(edge_from_rects(rect(0, 0, 1920, 1080), monitor), None);
        assert_eq!(edge_from_rects(rect(10, 10, 10, 20), monitor), None);
        assert_eq!(edge_from_rects(rect(0, 0, 900, 1080), monitor), None);
    }

    #[test]
    fn a_centered_layout_takes_the_widest_flank() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 1032, 1920, 1080);
        // Start [0,48], icons [720,1200], tray [1728,1920]; widest gap
        // [48,720] is 672 wide.
        assert_eq!(
            free_slot(monitor, bar, TaskbarEdge::Bottom, Layout::Centered),
            Some(TaskbarBox::new(48, 1032, 672, 48))
        );
    }

    #[test]
    fn a_left_aligned_layout_places_the_slot_after_start_and_the_icons() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 1032, 1920, 1080);
        assert_eq!(
            free_slot(monitor, bar, TaskbarEdge::Bottom, Layout::LeftAligned),
            Some(TaskbarBox::new(688, 1032, 1040, 48))
        );
    }

    #[test]
    fn a_top_bar_slot_is_edge_aligned() {
        let monitor = rect(0, 0, 1920, 1080);
        let bar = rect(0, 0, 1920, 48);
        assert_eq!(
            free_slot(monitor, bar, TaskbarEdge::Top, Layout::Centered),
            Some(TaskbarBox::new(48, 0, 672, 48))
        );
    }

    #[test]
    fn side_bars_use_the_free_vertical_span_at_the_bar_thickness() {
        let monitor = rect(0, 0, 1080, 1920);
        assert_eq!(
            free_slot(
                monitor,
                rect(0, 0, 48, 1920),
                TaskbarEdge::Left,
                Layout::Centered
            ),
            Some(TaskbarBox::new(0, 48, 48, 672))
        );
        assert_eq!(
            free_slot(
                monitor,
                rect(1032, 0, 1080, 1920),
                TaskbarEdge::Right,
                Layout::Centered
            ),
            Some(TaskbarBox::new(1032, 48, 48, 672))
        );
    }

    #[test]
    fn no_slot_when_reservations_fill_a_tiny_bar() {
        let monitor = rect(0, 0, 200, 48);
        assert_eq!(
            free_slot(
                monitor,
                rect(0, 0, 200, 48),
                TaskbarEdge::Bottom,
                Layout::Centered
            ),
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
            free_slot_with(
                monitor,
                bar,
                TaskbarEdge::Bottom,
                Layout::Centered,
                &occupied
            ),
            Some(TaskbarBox::new(0, 1032, 574, 48))
        );
    }

    #[test]
    fn measured_spans_clamp_to_the_bar() {
        let monitor = rect(0, 0, 1080, 1920);
        let bar = rect(0, 0, 48, 1920);
        let occupied = [(0, 48), (48, 700), (1700, 2100)];
        assert_eq!(
            free_slot_with(monitor, bar, TaskbarEdge::Left, Layout::Centered, &occupied),
            Some(TaskbarBox::new(0, 700, 48, 1000))
        );
    }

    #[test]
    fn uia_buttons_keep_the_slot_off_live_task_buttons() {
        // Measured on Windows 11 build 26300 at 125%: the legacy rebar
        // reported [406,1066] while UI Automation's buttons ran from Start at
        // 350 to the last task button at 1451, tray from 1523.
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
        // A zero-height element reserves nothing, even inside the open flank.
        buttons.push(rect(100, 1140, 200, 1140));
        let occupied = long_axis_spans(bar, TaskbarEdge::Bottom, &buttons);
        assert_eq!(
            free_slot_with(
                monitor,
                bar,
                TaskbarEdge::Bottom,
                Layout::Centered,
                &occupied
            ),
            Some(TaskbarBox::new(0, 1140, 350, 60))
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
    fn a_missing_light_theme_value_defaults_to_light() {
        assert!(light_from_registry(Some(1)));
        assert!(!light_from_registry(Some(0)));
        assert!(light_from_registry(None));
    }

    #[test]
    fn the_snapshot_converts_physical_geometry_into_a_slot() {
        let geometry = Geometry {
            monitor: rect(0, 0, 1920, 1200),
            rect: rect(0, 1140, 1920, 1200),
            edge: TaskbarEdge::Bottom,
            thickness: 60,
            layout: Layout::Centered,
            occupied: vec![(350, 1500), (1523, 1920)],
        };
        let snapshot = snapshot_from(Some(&geometry), VisibleState::default(), true, 1.25);
        assert_eq!(snapshot.edge, TaskbarEdge::Bottom);
        assert_eq!(snapshot.slot, Some(TaskbarBox::new(0, 1140, 350, 60)));
        assert_eq!(snapshot.scale, 1.25);
        assert!(!snapshot.dark_taskbar);
        assert_eq!(snapshot.bar_rect, TaskbarBox::new(0, 1140, 1920, 60));
    }

    #[test]
    fn an_open_start_menu_withholds_the_slot_but_keeps_the_state() {
        let geometry = Geometry {
            monitor: rect(0, 0, 1920, 1080),
            rect: rect(0, 1032, 1920, 1080),
            edge: TaskbarEdge::Bottom,
            thickness: 48,
            layout: Layout::Centered,
            occupied: Vec::new(),
        };
        let visible = VisibleState {
            start_open: true,
            auto_hide: true,
            ..VisibleState::default()
        };
        let snapshot = snapshot_from(Some(&geometry), visible, false, 1.0);
        assert_eq!(snapshot.slot, None);
        assert!(snapshot.auto_hide);
        assert!(snapshot.dark_taskbar);
        assert_eq!(snapshot.bar_rect.w, 1920);
    }

    #[test]
    fn the_proof_flag_is_the_only_way_a_start_menu_stops_yielding_the_slot() {
        // Shipping runs yield: an open Start pane is the contract's pause.
        assert!(slot_yielded(VisibleState {
            start_open: true,
            ..VisibleState::default()
        }));
        // Every other visible state keeps the slot.
        assert!(!slot_yielded(VisibleState::default()));
        assert!(!slot_yielded(VisibleState {
            auto_hide: true,
            fullscreen: true,
            start_open: false,
        }));
        // The flag starts off and is process-wide, so the proof can prove it
        // without the live shell being asked to close its pane.
        assert!(!proof_flag_set());
    }

    #[test]
    fn no_geometry_still_reports_a_usable_snapshot() {
        let snapshot = snapshot_from(None, VisibleState::default(), true, 1.0);
        assert_eq!(snapshot.slot, None);
        assert_eq!(snapshot.bar_rect, TaskbarBox::default());
    }

    #[test]
    fn observing_never_panics_without_a_shell() {
        // A locked or headless session may answer with nothing; the probe has
        // to fail soft and leave the pill on its defaults.
        let _ = observe();
    }
}
