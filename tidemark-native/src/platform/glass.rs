//! Native acrylic backdrop for the notch's floating cards.
//!
//! Windows 11's acrylic accent (`ACCENT_ENABLE_ACRYLICBLURBEHIND`) blurs the
//! *whole* window rectangle and ignores `SetWindowRgn`. Hosting it on the
//! permanently 460x600 notch HWND therefore frosted the transparent gap around
//! the pill and around the card. This module owns a separate window whose
//! rectangle *is* the card, so there is nothing to spill into, and Windows
//! still owns the blur.
//!
//! The backdrop never activates and never takes a click. It is inserted
//! directly below the notch in z-order, so the card's own tint paints on top
//! of the frost, and `DWMWA_WINDOW_CORNER_PREFERENCE` makes DWM round the
//! acrylic to the card's own radius.
//!
//! One backdrop per process: the notch shows at most one card at a time, and a
//! second window would only fight the first for z-order.

use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, HTTRANSPARENT, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::model::geometry::Rect;

const CLASS_NAME: PCWSTR = w!("TidemarkAcrylicBackdrop");

/// 0 = not tried yet, 1 = registered, 2 = Windows refused the class.
static CLASS_STATE: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    /// HWND is not `Send`, so the backdrop lives on the thread that owns the
    /// notch window.
    static BACKDROP: RefCell<Option<Backdrop>> = const { RefCell::new(None) };
}

struct Backdrop {
    hwnd: HWND,
    notch: HWND,
    visible: bool,
}

/// The card minus its corner radius. The acrylic is a rectangle, so an inset
/// is what guarantees the frost never peeks past the card's rounded edge. A
/// card that cannot afford the inset gets no acrylic at all: its own fill is
/// the only surface there, and a square frost patch would read as a bug.
fn inner_rect(card: Rect, radius: f32) -> Option<Rect> {
    let inset = radius.max(0.0).min(card.w * 0.25).min(card.h * 0.25);
    let w = card.w - 2.0 * inset;
    let h = card.h - 2.0 * inset;
    (w >= 2.0 && h >= 2.0).then(|| Rect::new(card.x + inset, card.y + inset, w, h))
}

/// Frosts exactly `card` and places the acrylic below `notch`. A card with no
/// area, or any failure, hides the acrylic and leaves the card's own fill.
pub fn show_under(notch: HWND, card: Rect, radius: f32) {
    if card.w < 1.0 || card.h < 1.0 {
        hide();
        return;
    }
    BACKDROP.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let backdrop = match borrowed.as_mut() {
            Some(backdrop) => backdrop,
            None => match Backdrop::create(notch) {
                Some(backdrop) => borrowed.insert(backdrop),
                None => return,
            },
        };
        if backdrop.notch != notch {
            backdrop.notch = notch;
        }
        backdrop.show(card, radius);
    });
}

/// Hides the acrylic. Safe to call when nothing was ever created.
pub fn hide() {
    BACKDROP.with(|slot| {
        if let Some(backdrop) = slot.borrow_mut().as_mut() {
            backdrop.hide();
        }
    });
}

impl Backdrop {
    fn create(notch: HWND) -> Option<Self> {
        unsafe {
            match CLASS_STATE.load(Ordering::SeqCst) {
                2 => return None,
                0 => {
                    let class = WNDCLASSW {
                        style: CS_HREDRAW | CS_VREDRAW,
                        lpfnWndProc: Some(backdrop_proc),
                        hInstance: GetModuleHandleW(None).ok()?.into(),
                        lpszClassName: CLASS_NAME,
                        ..Default::default()
                    };
                    if RegisterClassW(&class) == 0 {
                        CLASS_STATE.store(2, Ordering::SeqCst);
                        return None;
                    }
                    CLASS_STATE.store(1, Ordering::SeqCst);
                }
                _ => {}
            }

            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                CLASS_NAME,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(GetModuleHandleW(None).ok()?.into()),
                None,
            )
            .ok()?;

            if !enable_acrylic(hwnd) {
                // A window with no accent shows nothing but an opaque
                // rectangle behind a 90% card. No backdrop beats a black one.
                let _ = DestroyWindow(hwnd);
                println!("glass_accent=unavailable");
                return None;
            }
            println!("glass_accent=ok");
            Some(Self {
                hwnd,
                notch,
                visible: false,
            })
        }
    }

    fn show(&mut self, card: Rect, radius: f32) {
        let Some(inner) = inner_rect(card, radius) else {
            self.hide();
            return;
        };
        unsafe {
            // `SetWindowPos(hwnd, insert, ..)` places `hwnd` *after* `insert`,
            // so naming the notch keeps the acrylic directly underneath it.
            // That insert must run on every show: DWM drops the backdrop to
            // the bottom of its band when the notch is re-raised.
            let _ = SetWindowPos(
                self.hwnd,
                Some(self.notch),
                inner.x.floor() as i32,
                inner.y.floor() as i32,
                inner.w.ceil() as i32,
                inner.h.ceil() as i32,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
            );
            if !self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            // DWM rounds the frost to the window's own corners, but its radius
            // is a fixed 8 px while the cards round at 14-18 px, so rounding
            // alone still leaves a square blur sliver past each card corner.
            // The rect is already inset by the radius; rounding the inner
            // shape only softens the acrylic's own edge under the card fill.
            apply_corner_radius(self.hwnd, radius);
        }
    }

    fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// `DWMWCP_ROUNDSMALL` for the tooltip's tighter radius; `DWMWCP_ROUND` for the
/// dashboard. DWM rounds the frost itself, so the acrylic never paints a square
/// corner the card does not cover.
fn apply_corner_radius(hwnd: HWND, radius: f32) {
    use windows::Win32::Graphics::Dwm::{DWMWCP_ROUNDSMALL, DWM_WINDOW_CORNER_PREFERENCE};
    let preference: DWM_WINDOW_CORNER_PREFERENCE = if radius <= 16.0 {
        DWMWCP_ROUNDSMALL
    } else {
        DWMWCP_ROUND
    };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&preference) as u32,
        );
    }
}

/// Inert: it never erases a background and never answers a hit test.
unsafe extern "system" fn backdrop_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttributeData {
    attrib: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

type SetWindowCompositionAttribute =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttributeData) -> i32;

/// `ACCENT_ENABLE_ACRYLICBLURBEHIND` with a light tint, the same accent GPUI
/// applies to a `Blurred` window.
fn enable_acrylic(hwnd: HWND) -> bool {
    const WCA_ACCENT_POLICY: u32 = 0x13;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return false;
        };
        let Some(proc) = GetProcAddress(user32, windows::core::s!("SetWindowCompositionAttribute"))
        else {
            return false;
        };
        let set: SetWindowCompositionAttribute = std::mem::transmute(proc);
        let mut accent = AccentPolicy {
            state: ACCENT_ENABLE_ACRYLICBLURBEHIND,
            flags: 0,
            // AABBGGRR. GPUI nudges alpha off zero so a clear tint still asks
            // for acrylic; a light tint keeps the card's dark ink readable
            // over any desktop underneath.
            gradient_color: 0xd0f5_faf7,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttributeData {
            attrib: WCA_ACCENT_POLICY,
            data: &mut accent as *mut _ as *mut core::ffi::c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        set(hwnd, &mut data) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backdrop_never_leaves_the_card() {
        // The requirement is containment, not a particular inset: whatever the
        // radius does to a card, the frost must stay strictly inside it.
        for (w, h, radius) in [
            (406.0, 300.0, 18.0),
            (300.0, 108.0, 14.0),
            (200.0, 120.0, 24.0),
            (20.0, 20.0, 14.0),
            (4.0, 4.0, 14.0),
        ] {
            let card = Rect::new(100.0, 50.0, w, h);
            if let Some(inner) = inner_rect(card, radius) {
                assert!(
                    inner.x >= card.x && inner.y >= card.y,
                    "{inner:?} escaped {card:?}"
                );
                assert!(
                    inner.right() <= card.right() && inner.bottom() <= card.bottom(),
                    "{inner:?} escaped {card:?}"
                );
                assert!(inner.w > 0.0 && inner.h > 0.0);
            }
        }

        let card = Rect::new(100.0, 50.0, 406.0, 300.0);
        let inner = inner_rect(card, 18.0).expect("a 300 px card keeps a backdrop");
        assert!(inner.x > card.x && inner.right() < card.right());
        assert!(inner.y > card.y && inner.bottom() < card.bottom());

        assert_eq!(inner_rect(Rect::new(0.0, 0.0, 0.0, 0.0), 0.0), None);
    }
}
