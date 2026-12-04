//! The only writer of the pill HWND's state: styles, z-order, subclass, DPI.
//!
//! The window proc is installed with `SetWindowSubclass` so GPUI keeps its own
//! `WNDPROC`; a subclass survives GPUI's internal re-wrapping far better than
//! swapping `GWLP_WNDPROC` would, and `WM_STYLECHANGED` re-stamps the styles
//! the OS and GPUI both rewrite after creation.
//!
//! The window itself is the whole monitor: the pill and its popover paint
//! inside it, and the window region published from [`publish_hit`] is what
//! makes the empty space click-through to the desktop and the taskbar.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromWindow,
    SetWindowRgn, MONITORINFO, MONITOR_DEFAULTTONEAREST, RGN_OR,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClientRect, GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect,
    LoadImageW, SendMessageW, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, GW_HWNDPREV,
    HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
    MA_NOACTIVATE, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    WM_DPICHANGED, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_SETICON, WM_STYLECHANGED, WS_CAPTION,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

/// `WM_MOUSELEAVE` is 0x02A3. `windows` 0.62 exports only the non-client
/// `WM_NCMOUSELEAVE`, so the client message is named here instead of pulled
/// from the crate.
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::model::geometry::{HitMap, Point, Rect};

/// Stable id for our subclass, so a re-adopt replaces rather than stacks.
pub const PILL_SUBCLASS_ID: usize = 0xB100_0A01;

/// Alias the app layer uses instead of naming the raw Win32 type.
pub type PillHandle = HWND;

static HIT: Mutex<Option<HitMap>> = Mutex::new(None);
static STAMP: Mutex<Option<AdoptOptions>> = Mutex::new(None);
static DPI_CHANGED: AtomicBool = AtomicBool::new(false);
/// Set when `Shell_TrayWnd` has risen above the pill in the topmost z-order
/// (for example after clicking the taskbar or opening Start).
static RAISE_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Set when the pointer leaves the pill HWND. GPUI's own leave handler only
/// reports window hover to the app shell, so the pill needs its own signal.
static POINTER_LEFT: AtomicBool = AtomicBool::new(false);
/// The adopted pill, kept as a raw value for callers that have only a hit map.
static PILL_HWND: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdoptOptions {
    pub click_through_regions: bool,
    pub topmost: bool,
    pub no_activate: bool,
}

impl Default for AdoptOptions {
    fn default() -> Self {
        Self {
            click_through_regions: true,
            topmost: true,
            no_activate: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdoptedWindow {
    pub hwnd: HWND,
    pub previous_style: i32,
    pub previous_ex_style: i32,
}

#[derive(Debug)]
pub enum AdoptError {
    NoRawHandle,
    NotWin32,
    Win32(windows::core::Error),
    Subclass,
}

impl std::fmt::Display for AdoptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdoptError::NoRawHandle => write!(f, "gpui window exposed no raw handle"),
            AdoptError::NotWin32 => write!(f, "raw handle is not a Win32 HWND"),
            AdoptError::Win32(err) => write!(f, "Win32 call failed: {err}"),
            AdoptError::Subclass => write!(f, "SetWindowSubclass rejected the pill proc"),
        }
    }
}

impl std::error::Error for AdoptError {}

impl From<windows::core::Error> for AdoptError {
    fn from(err: windows::core::Error) -> Self {
        AdoptError::Win32(err)
    }
}

/// Extracts the HWND with the fully qualified trait call. `gpui::Window` has an
/// inherent `window_handle()` returning an `AnyWindowHandle`, so relying on
/// method resolution here would silently read the wrong handle.
pub fn window_hwnd(window: &gpui::Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win) => Some(HWND(win.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub(crate) fn set_app_icon(window: &gpui::Window) -> anyhow::Result<()> {
    let hwnd = window_hwnd(window).ok_or(AdoptError::NoRawHandle)?;
    unsafe {
        let module = GetModuleHandleW(None)?;
        // Resource 1 in tidemark.rc. MAKEINTRESOURCE passes that integer ID as the
        // pointer value, so ptr::dangling (address 2) would load the wrong icon.
        // Windows owns these shared icon handles.
        let resource = PCWSTR(std::ptr::without_provenance(1));
        for (kind, width, height) in [
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            (ICON_BIG, SM_CXICON, SM_CYICON),
        ] {
            let icon = LoadImageW(
                Some(module.into()),
                resource,
                IMAGE_ICON,
                GetSystemMetrics(width),
                GetSystemMetrics(height),
                LR_SHARED,
            )?;
            SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(kind as usize)),
                Some(LPARAM(icon.0 as isize)),
            );
        }
    }
    Ok(())
}

fn required_hwnd(window: &gpui::Window) -> Result<HWND, AdoptError> {
    let handle = HasWindowHandle::window_handle(window).map_err(|_| AdoptError::NoRawHandle)?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win) => Ok(HWND(win.hwnd.get() as *mut _)),
        _ => Err(AdoptError::NotWin32),
    }
}

/// Strips the caption, stamps tool-window/no-activate, subclasses, and pushes
/// the window into the topmost band without activating it.
pub fn adopt(window: &gpui::Window, options: AdoptOptions) -> Result<AdoptedWindow, AdoptError> {
    let hwnd = required_hwnd(window)?;
    let previous_style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as i32;
    let previous_ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as i32;

    if let Ok(mut stamp) = STAMP.lock() {
        *stamp = Some(options);
    }

    unsafe {
        let style = (previous_style as isize) & !(WS_CAPTION.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);
    }

    stamp_styles(hwnd, options)?;

    let subclassed = unsafe { SetWindowSubclass(hwnd, Some(pill_proc), PILL_SUBCLASS_ID, 0) };
    if !subclassed.as_bool() {
        return Err(AdoptError::Subclass);
    }
    PILL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

    Ok(AdoptedWindow {
        hwnd,
        previous_style,
        previous_ex_style,
    })
}

fn stamp_styles(hwnd: HWND, options: AdoptOptions) -> Result<(), AdoptError> {
    unsafe {
        let mut ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as isize;
        if options.no_activate {
            ex_style |= WS_EX_NOACTIVATE.0 as isize;
        }
        ex_style |= WS_EX_TOOLWINDOW.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);

        let insert_after = if options.topmost {
            Some(HWND_TOPMOST)
        } else {
            None
        };
        let mut flags =
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_FRAMECHANGED;
        if !options.topmost {
            flags |= SWP_NOZORDER;
        }
        SetWindowPos(hwnd, insert_after, 0, 0, 0, 0, flags)?;
    }
    Ok(())
}

/// Re-applies the two ex-style bits after the OS or GPUI rewrites them. It does
/// not call `SetWindowPos`, so handling `WM_STYLECHANGED` cannot recurse.
fn restamp_ex_style(hwnd: HWND) {
    let Ok(options) = STAMP.lock() else {
        return;
    };
    let Some(options) = *options else {
        return;
    };
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as isize;
        let mut required = WS_EX_TOOLWINDOW.0 as isize;
        if options.no_activate {
            required |= WS_EX_NOACTIVATE.0 as isize;
        }
        // Only write when a bit actually went missing: every extra
        // `SetWindowLongPtrW` here would re-enter `WM_STYLECHANGED`.
        if ex_style & required != required {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | required);
        }

        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as isize;
        if style & (WS_CAPTION.0 as isize) != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_CAPTION.0 as isize));
        }
    }
}

/// Publishes the exact painted surface in physical screen coordinates.
/// `WM_NCHITTEST` reads it, so clicks on holes reach the window behind.
pub fn publish_hit(hit: HitMap) {
    // `WM_NCHITTEST` returning `HTTRANSPARENT` only passes clicks to windows on
    // this thread; another process still finds this window under the cursor.
    // A window region removes the holes from hit-testing entirely, so the
    // click lands on whatever process owns the window behind.
    apply_window_region(pill_hwnd(), &hit);
    if let Ok(mut slot) = HIT.lock() {
        *slot = Some(hit);
    }
}

pub fn clear_hit() {
    if let Ok(mut slot) = HIT.lock() {
        *slot = None;
    }
}

fn pill_hwnd() -> HWND {
    HWND(PILL_HWND.load(Ordering::SeqCst) as *mut _)
}

/// Painted rects as window-local physical pixels, rounded outwards so a
/// fractional screen edge never clips a painted pixel.
fn window_local_rects(painted: &[Rect], origin: (i32, i32)) -> Vec<(i32, i32, i32, i32)> {
    painted
        .iter()
        .map(|rect| {
            (
                (rect.x - origin.0 as f32).floor() as i32,
                (rect.y - origin.1 as f32).floor() as i32,
                (rect.right() - origin.0 as f32).ceil() as i32,
                (rect.bottom() - origin.1 as f32).ceil() as i32,
            )
        })
        .collect()
}

/// Union of the painted rects as the window's own region. Windows owns the
/// region on success, so it is deleted only when `SetWindowRgn` rejects it.
fn apply_window_region(hwnd: HWND, hit: &HitMap) {
    if hwnd.is_invalid() {
        return;
    }
    let mut wr = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return;
        }
        let parts = window_local_rects(hit.painted(), (wr.left, wr.top));
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.0.is_null() {
            return;
        }
        for (left, top, right, bottom) in parts {
            let part = CreateRectRgn(left, top, right, bottom);
            if part.0.is_null() {
                let _ = DeleteObject(region.into());
                return;
            }
            CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
            let _ = DeleteObject(part.into());
        }
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(region.into());
        }
    }
}

fn paints_at(point: Point) -> bool {
    HIT.lock()
        .ok()
        .and_then(|hit| hit.as_ref().map(|map| map.paints(point)))
        .unwrap_or(false)
}

fn screen_point(lparam: LPARAM) -> Point {
    let x = (lparam.0 & 0xffff) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
    Point::new(x, y)
}

/// Subclass proc for the pill only. Deliberately has no Esc and no activation
/// path: the pill is never focusable, and a click outside it is a desktop
/// click the window region already routed away.
///
/// # Safety
///
/// Installed with `SetWindowSubclass`, so it is only called by Win32 for the
/// pill HWND with a valid message, `wparam`, and `lparam`.
pub unsafe extern "system" fn pill_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    crate::platform::hooks::observe(msg);
    match msg {
        WM_NCHITTEST => {
            if paints_at(screen_point(lparam)) {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_STYLECHANGED => {
            restamp_ex_style(hwnd);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            DPI_CHANGED.store(true, Ordering::SeqCst);
            // The action loop parks until signalled, so a DPI change has to
            // wake it to re-solve the pill geometry.
            crate::platform::wake::wake();
            restamp_ex_style(hwnd);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        WM_MOUSELEAVE => {
            POINTER_LEFT.store(true, Ordering::SeqCst);
            crate::platform::wake::wake();
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// True once after the pointer left the pill. The app drops the hover state on
/// it, so a card never stays open over the desktop.
pub fn take_pointer_left() -> bool {
    POINTER_LEFT.swap(false, Ordering::SeqCst)
}

/// True once after a DPI change forced a re-adopt. The app re-solves geometry.
pub fn take_dpi_changed() -> bool {
    DPI_CHANGED.swap(false, Ordering::SeqCst)
}

/// True once after `Shell_TrayWnd` moved above the pill in z-order.
pub fn take_raise_requested() -> bool {
    RAISE_REQUESTED.swap(false, Ordering::SeqCst)
}

fn has_painted_hit() -> bool {
    HIT.lock()
        .ok()
        .and_then(|hit| hit.as_ref().map(|map| !map.painted().is_empty()))
        .unwrap_or(false)
}

/// True when `Shell_TrayWnd` sits above `hwnd` in the topmost band.
pub fn is_behind_taskbar(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    unsafe {
        let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) else {
            return false;
        };
        if tray.is_invalid() || tray == hwnd {
            return false;
        }
        // Walk upward in z-order from `hwnd`. Reaching `tray` proves the
        // taskbar is painting over the pill.
        let mut cursor = hwnd;
        for _ in 0..128 {
            let Ok(prev) = GetWindow(cursor, GW_HWNDPREV) else {
                break;
            };
            if prev.is_invalid() || prev == cursor {
                break;
            }
            if prev == tray {
                return true;
            }
            cursor = prev;
        }
        false
    }
}

/// Safe to call from the taskbar observer thread: wakes the UI thread only
/// when the pill is visibly painted and has slipped behind `Shell_TrayWnd`.
pub fn check_taskbar_zorder() {
    if !has_painted_hit() {
        return;
    }
    let hwnd = pill_hwnd();
    if is_behind_taskbar(hwnd) {
        RAISE_REQUESTED.store(true, Ordering::SeqCst);
        crate::platform::wake::wake();
    }
}

/// Re-asserts topmost z-order above `Shell_TrayWnd` without activating or
/// changing visibility. Must be called on the UI thread that owns `hwnd`.
pub fn raise_above_taskbar(hwnd: HWND) -> Result<(), AdoptError> {
    if hwnd.is_invalid() {
        return Ok(());
    }
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
    }
    Ok(())
}

/// Moves and sizes the pill window. Placement is not an animation: the frame
/// only changes on a display or DPI event, and the spring runs inside the
/// render, not in the OS.
pub fn place(hwnd: HWND, rect: Rect) -> Result<(), AdoptError> {
    let mut frame = RECT::default();
    let mut client = RECT::default();
    // The render target needs the monitor's full client size. Windows keeps
    // a border around the transparent GPUI window after caption removal, and
    // the border is uneven (1 px top, 9 px bottom at 125%), so the client
    // inset is read exactly instead of split in half.
    let (inset_left, inset_top, frame_width, frame_height) = unsafe {
        match (
            GetWindowRect(hwnd, &mut frame).is_ok() && GetClientRect(hwnd, &mut client).is_ok(),
            client_origin(hwnd),
        ) {
            (true, Some((cx, cy))) => (
                (cx - frame.left).max(0),
                (cy - frame.top).max(0),
                (frame.right - frame.left - (client.right - client.left)).max(0),
                (frame.bottom - frame.top - (client.bottom - client.top)).max(0),
            ),
            _ => (0, 0, 0, 0),
        }
    };
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rect.x.round() as i32 - inset_left,
            rect.y.round() as i32 - inset_top,
            rect.w.round().max(0.0) as i32 + frame_width,
            rect.h.round().max(0.0) as i32 + frame_height,
            SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )?;
    }
    // The region lives in window-local pixels, so a move invalidates it even
    // when the hit map is unchanged.
    if let Ok(hit) = HIT.lock() {
        if let Some(hit) = hit.as_ref() {
            apply_window_region(hwnd, hit);
        }
    }
    Ok(())
}

/// Brings an existing pill back to the top without taking the foreground.
/// Used when a second launch asks the primary to reveal itself.
pub fn reveal(hwnd: HWND) -> Result<(), AdoptError> {
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
        )?;
    }
    Ok(())
}

/// The monitor's full rectangle, physical pixels. The pill window covers this
/// so a popover can open in any direction without resizing.
pub fn monitor_rect(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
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
        rect_from(info.rcMonitor)
    }
}

/// Physical work area of the monitor that owns `hwnd`.
pub fn work_area(hwnd: HWND) -> Option<Rect> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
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
        rect_from(info.rcWork)
    }
}

/// Moves a normal window to the center of its monitor's work area, keeping
/// its size. GPUI's `WindowBounds::centered` centers on the full monitor
/// (`rcMonitor`), so a bottom taskbar leaves the window half a taskbar too
/// low; every coordinate here is physical, so non-100% scales need no
/// conversion. Best effort like [`begin_caption_drag`]: on failure the
/// window stays where GPUI put it.
pub fn center_on_work_area(hwnd: HWND) {
    let (mut frame, mut info) = (
        RECT::default(),
        MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        },
    );
    let (x, y) = unsafe {
        if GetWindowRect(hwnd, &mut frame).is_err() {
            return;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() || !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return;
        }
        centered_origin(frame, info.rcWork)
    };
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Top-left that centers `window` inside `work`. Truncates toward zero, so
/// an odd spare pixel lands one px high/left; negative (off-primary)
/// coordinates pass through unchanged.
fn centered_origin(window: RECT, work: RECT) -> (i32, i32) {
    (
        work.left + (work.right - work.left - (window.right - window.left)) / 2,
        work.top + (work.bottom - work.top - (window.bottom - window.top)) / 2,
    )
}

fn rect_from(rect: RECT) -> Option<Rect> {
    let w = (rect.right - rect.left) as f32;
    let h = (rect.bottom - rect.top) as f32;
    (w > 0.0 && h > 0.0).then(|| Rect::new(rect.left as f32, rect.top as f32, w, h))
}

/// Screen-space origin of GPUI's paint area. A window can have invisible
/// non-client borders even when the taskbar overlay looks frameless.
pub fn client_origin(hwnd: PillHandle) -> Option<(i32, i32)> {
    let mut origin = POINT::default();
    unsafe { ClientToScreen(hwnd, &mut origin).as_bool() }.then_some((origin.x, origin.y))
}

/// DPI scale of the pill window, 1.0 when the API returns nothing useful.
pub fn window_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).max(0.5)
    }
}

/// The pill window's last error state, for a diagnostic line.
pub fn last_error() -> u32 {
    unsafe { GetLastError().0 }
}

/// Follow the desktop's animation accessibility setting.
pub fn reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut enabled = 1_i32;
    // SPI_GETCLIENTAREAANIMATION writes one Win32 BOOL to this buffer.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    enabled == 0
}

/// Kept for wiring code that starts from a title rather than a GPUI window.
pub fn hwnd_from_name(title: &str) -> Option<HWND> {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr()))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_local_rects_subtract_the_origin_and_round_outwards() {
        let painted = [
            Rect::new(608.25, 4.5, 340.0, 40.0),
            Rect::new(950.0, 0.0, 10.0, 10.0),
        ];
        assert_eq!(
            window_local_rects(&painted, (608, 0)),
            vec![(0, 4, 341, 45), (342, 0, 352, 10)],
            "outer edges must never clip a half-painted pixel"
        );
    }

    #[test]
    fn window_local_rects_handles_a_negative_origin() {
        // A monitor left of the primary has negative screen coordinates.
        let painted = [Rect::new(-1900.0, 8.0, 340.0, 40.0)];
        assert_eq!(
            window_local_rects(&painted, (-1920, 0)),
            vec![(20, 8, 360, 48)]
        );
    }

    #[test]
    fn centered_origin_uses_the_work_area_not_the_full_monitor() {
        // Measured 125% laptop: 694x568 window, 1536x912 work area, 48 px taskbar.
        let window = RECT {
            left: 421,
            top: 196,
            right: 1115,
            bottom: 764,
        };
        let work = RECT {
            left: 0,
            top: 0,
            right: 1536,
            bottom: 912,
        };
        assert_eq!(centered_origin(window, work), (421, 172));
    }

    #[test]
    fn an_unadopted_window_has_no_pill_handle() {
        assert!(pill_hwnd().is_invalid());
    }
}
