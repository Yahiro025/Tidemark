//! The only writer of notch HWND state: styles, z-order, subclass, DPI.
//!
//! The window proc is installed with `SetWindowSubclass` so GPUI keeps its own
//! `WNDPROC`; a subclass survives GPUI's internal re-wrapping far better than
//! swapping `GWLP_WNDPROC` would, and `WM_STYLECHANGED` re-stamps the styles
//! the OS and GPUI both rewrite after creation.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromWindow, SetWindowRgn,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, RGN_OR,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE,
    HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, WM_DPICHANGED,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WM_STYLECHANGED, WS_CAPTION, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::model::layout::{HitMap, Point, Rect};

/// Stable id for our subclass, so a re-adopt replaces rather than stacks.
pub const NOTCH_SUBCLASS_ID: usize = 0xB100_0A01;

/// Alias the app layer uses instead of naming the raw Win32 type.
pub type NotchHandle = HWND;

static HIT: Mutex<Option<HitMap>> = Mutex::new(None);
static STAMP: Mutex<Option<AdoptOptions>> = Mutex::new(None);
static DPI_CHANGED: AtomicBool = AtomicBool::new(false);
/// The adopted notch, kept as a raw value for callers that have only a hit map.
static NOTCH_HWND: AtomicIsize = AtomicIsize::new(0);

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
            AdoptError::Subclass => write!(f, "SetWindowSubclass rejected the notch proc"),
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

    let subclassed = unsafe { SetWindowSubclass(hwnd, Some(notch_proc), NOTCH_SUBCLASS_ID, 0) };
    if !subclassed.as_bool() {
        return Err(AdoptError::Subclass);
    }
    NOTCH_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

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

/// Re-points the module's primary HWND.
///
/// `adopt` stamps the window it styled as primary, which is right for the notch
/// and wrong for the HUD: `publish_hit`, `place`'s region re-apply, and
/// `reveal` all resolve through this handle, so a HUD adopted later would take
/// the notch's hit map and be clipped by it.
pub fn set_primary(hwnd: HWND) {
    NOTCH_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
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
    apply_window_region(notch_hwnd(), &hit);
    if let Ok(mut slot) = HIT.lock() {
        *slot = Some(hit);
    }
}

pub fn clear_hit() {
    if let Ok(mut slot) = HIT.lock() {
        *slot = None;
    }
}

fn notch_hwnd() -> HWND {
    HWND(NOTCH_HWND.load(Ordering::SeqCst) as *mut _)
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

/// Subclass proc for the notch only. Deliberately has no Esc, no click-outside,
/// and no activation path: the notch is never focusable.
///
/// # Safety
///
/// Installed with `SetWindowSubclass`, so it is only called by Win32 for the
/// notch HWND with a valid message, `wparam`, and `lparam`.
pub unsafe extern "system" fn notch_proc(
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
            // wake it to re-solve the layout.
            crate::platform::wake::wake();
            restamp_ex_style(hwnd);
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// True once after a DPI change forced a re-adopt. The app re-solves layout.
pub fn take_dpi_changed() -> bool {
    DPI_CHANGED.swap(false, Ordering::SeqCst)
}

/// Moves and sizes the notch. Placement is not an animation: mode changes set a
/// fixed size once, and the spring runs inside the render, not in the OS.
pub fn place(hwnd: HWND, rect: Rect) -> Result<(), AdoptError> {
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            rect.x.round() as i32,
            rect.y.round() as i32,
            rect.w.round().max(0.0) as i32,
            rect.h.round().max(0.0) as i32,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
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

/// Brings an existing notch back to the top without taking the foreground.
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

fn rect_from(rect: RECT) -> Option<Rect> {
    let w = (rect.right - rect.left) as f32;
    let h = (rect.bottom - rect.top) as f32;
    (w > 0.0 && h > 0.0).then(|| Rect::new(rect.left as f32, rect.top as f32, w, h))
}

/// DPI scale of the notch window, 1.0 when the API returns nothing useful.
pub fn window_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        (dpi as f32 / 96.0).max(0.5)
    }
}

/// Applies the notch's last error state to a diagnostic line. Only used by
/// `--bench` and tests; kept here so no other layer calls `GetLastError`.
pub fn last_error() -> u32 {
    unsafe { GetLastError().0 }
}

/// Explicit stacking between the notch and the on-demand HUD. The HUD may sit
/// above the notch, but it never takes the foreground.
#[derive(Debug, Default)]
pub struct ZOrderStack {
    notch: Option<isize>,
    hud: Option<isize>,
}

impl ZOrderStack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_notch(&mut self, hwnd: HWND) {
        self.notch = Some(hwnd.0 as isize);
    }

    pub fn register_hud(&mut self, hwnd: HWND) {
        self.hud = Some(hwnd.0 as isize);
    }

    pub fn notch(&self) -> Option<HWND> {
        self.notch.map(|raw| HWND(raw as *mut _))
    }

    pub fn hud(&self) -> Option<HWND> {
        self.hud.map(|raw| HWND(raw as *mut _))
    }

    /// Places the HUD directly above the notch in z-order, without activation.
    pub fn raise_hud(&self) -> Result<bool, AdoptError> {
        let (Some(hud), Some(notch)) = (self.hud(), self.notch()) else {
            return Ok(false);
        };
        unsafe {
            // `SetWindowPos(hwnd, insert_after, ...)` puts `hwnd` *below*
            // `insert_after`, so passing the notch here would sink the HUD.
            // Put the HUD at the top, then re-insert the notch directly under
            // it; both calls are no-activate, so neither window takes focus.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            SetWindowPos(hud, Some(HWND_TOPMOST), 0, 0, 0, 0, flags)?;
            SetWindowPos(notch, Some(hud), 0, 0, 0, 0, flags)?;
        }
        Ok(true)
    }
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
    fn z_order_stack_is_inert_until_both_windows_exist() {
        let mut stack = ZOrderStack::new();
        assert!(!stack.raise_hud().unwrap());
        let notch = HWND(0x1000 as *mut _);
        stack.register_notch(notch);
        assert_eq!(stack.notch(), Some(notch));
        assert!(
            !stack.raise_hud().unwrap(),
            "hud missing must not call Win32"
        );
        stack.register_hud(HWND(0x2000 as *mut _));
        assert!(stack.hud().is_some());
    }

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
}
