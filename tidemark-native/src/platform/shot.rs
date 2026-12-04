//! `--shot DIR`: writes `pill.png` of the live notch.
//!
//! `PrintWindow(PW_RENDERFULLCONTENT)` is the primary path. A layered
//! DirectComposition swapchain can return an all-zero bitmap on some drivers, so
//! a desktop `BitBlt` crop of the same rect is the fallback.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};

use image::RgbaImage;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ, ROP_CODE,
    SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::model::geometry::Rect;
use crate::platform::window::window_hwnd;

/// `PW_RENDERFULLCONTENT`: ask for the composited content, not the WM_PRINT path.
const PW_RENDERFULLCONTENT: u32 = 2;
/// `CAPTUREBLT`: plain `SRCCOPY` skips layered windows and returns black.
const CAPTUREBLT: u32 = 0x4000_0000;

static TARGET: AtomicIsize = AtomicIsize::new(0);

pub fn set_target(hwnd: HWND) {
    TARGET.store(hwnd.0 as isize, Ordering::SeqCst);
}

/// A capture handle `app.rs` can carry across an async task without naming a
/// Win32 type: `--shot-settings` and `--material-shots` need the HWND of a
/// window that is not the notch, and `app.rs` may not spell `windows::`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target(isize);

impl Target {
    pub fn of(window: &gpui::Window) -> Option<Self> {
        window_hwnd(window).map(|hwnd| Target(hwnd.0 as isize))
    }

    /// Decimal handle, for the log line the live UIA probe reads.
    pub fn value(self) -> isize {
        self.0
    }
}

pub fn capture_target(target: Target, path: &Path) -> anyhow::Result<PathBuf> {
    capture_hwnd(HWND(target.0 as *mut _), path)
}

/// Capture one window to one file. Serves the Settings window, the material
/// preview, and the drawer's own surface.
pub fn capture_hwnd(hwnd: HWND, path: &Path) -> anyhow::Result<PathBuf> {
    let image = capture_image(hwnd)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    image.save(path)?;
    Ok(path.to_path_buf())
}

/// Capture a window-local rectangle. The notch window is sized for the open
/// drawer at all times, so the resting pill is a crop of its top band rather
/// than a differently sized window.
pub fn capture_area(hwnd: HWND, area: Rect, path: &Path) -> anyhow::Result<PathBuf> {
    let image = capture_image(hwnd)?;
    let (width, height) = image.dimensions();
    let x = area.x.max(0.0).round() as u32;
    let y = area.y.max(0.0).round() as u32;
    let w = (area.w.round() as u32).min(width.saturating_sub(x));
    let h = (area.h.round() as u32).min(height.saturating_sub(y));
    anyhow::ensure!(
        w > 0 && h > 0,
        "capture: area has no pixels inside the window"
    );
    let cropped = image::imageops::crop_imm(&image, x, y, w, h).to_image();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    cropped.save(path)?;
    Ok(path.to_path_buf())
}

/// Capture the union of every painted rect plus `margin`, in window-local
/// pixels. This is the passive proof path: it crops around whatever the pill
/// and the popover actually painted, so a screenshot is always packed with
/// content instead of a monitor's worth of transparent pixels.
pub fn capture_painted(
    hwnd: HWND,
    painted: &[Rect],
    margin: f32,
    path: &Path,
) -> anyhow::Result<PathBuf> {
    let bounds = window_bounds(hwnd);
    let window_x = bounds.x;
    let window_y = bounds.y;
    let union =
        painted_union(painted).ok_or_else(|| anyhow::anyhow!("capture: nothing painted"))?;
    let area = Rect::new(
        union.x - window_x - margin,
        union.y - window_y - margin,
        union.w + margin * 2.0,
        union.h + margin * 2.0,
    );
    capture_area(hwnd, area, path)
}

/// The bounding box of every painted rect, in screen pixels.
pub fn painted_union(painted: &[Rect]) -> Option<Rect> {
    let first = painted.first()?;
    let mut left = first.x;
    let mut top = first.y;
    let mut right = first.right();
    let mut bottom = first.bottom();
    for rect in painted.iter().skip(1) {
        left = left.min(rect.x);
        top = top.min(rect.y);
        right = right.max(rect.right());
        bottom = bottom.max(rect.bottom());
    }
    Some(Rect::new(left, top, right - left, bottom - top))
}

/// One window's pixels, before any crop. Shared by every capture entry point.
pub fn capture_image(hwnd: HWND) -> anyhow::Result<RgbaImage> {
    let bounds = window_bounds(hwnd);
    let width = bounds.w.round() as i32;
    let height = bounds.h.round() as i32;
    anyhow::ensure!(width > 0 && height > 0, "capture: window has no area");

    // P7: the choice between the two captures is a pure function so the
    // fallback path is covered by `tests/p7_hardening.rs` without a window.
    select_capture_frame(
        capture_print_window(hwnd, width, height),
        || capture_desktop_crop(bounds, width, height),
        width,
        height,
    )
    .ok_or_else(|| anyhow::anyhow!("PrintWindow and desktop crop both failed"))
}

/// True when a raw BGRA buffer carries no visible pixel: empty, every byte zero,
/// or RGB all zero with only the alpha channel set.
///
/// The alpha-only shape is what `PrintWindow` returns for a layered GPUI window
/// (the HUD): the saved file would be pure black even though the buffer is not
/// byte-zero, so it counts as a failed capture and the desktop crop is taken.
pub fn is_all_black_bgra(bits: &[u8]) -> bool {
    bits.is_empty()
        || bits
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0)
}

/// Picks the frame to save: a non-black `PrintWindow` result wins, otherwise
/// the desktop crop is taken once. The crop closure is never called when
/// `PrintWindow` produced usable pixels, so a fallback cannot overwrite a good
/// capture.
pub fn select_capture_frame(
    print_window: Option<Vec<u8>>,
    desktop_crop: impl FnOnce() -> Option<Vec<u8>>,
    width: i32,
    height: i32,
) -> Option<RgbaImage> {
    if let Some(bits) = print_window {
        if !is_all_black_bgra(&bits) {
            return Some(bgra_to_rgba(&bits, width, height));
        }
    }
    let cropped = desktop_crop()?;
    if is_all_black_bgra(&cropped) {
        return None;
    }
    Some(bgra_to_rgba(&cropped, width, height))
}

/// `--shot DIR` capture: the notch's resting pill, cropped from the window's
/// top band because the window itself is always drawer-sized.
pub fn capture(dir: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let raw = TARGET.load(Ordering::SeqCst);
    anyhow::ensure!(raw != 0, "--shot: no notch HWND registered");
    let hwnd = HWND(raw as *mut _);
    capture_area(hwnd, resting_pill_area(hwnd), &dir.join("pill.png"))
}

/// The resting pill's window-local rectangle in physical pixels: the taskbar
/// slot the observer reported, plus a small margin so the capsule's shadow is
/// not clipped.
///
/// The window covers the monitor, so the slot's screen coordinates are the
/// window-local ones once the window origin is subtracted.
pub fn resting_pill_area(hwnd: HWND) -> Rect {
    slot_area(hwnd, 8.0)
}

/// The open popover's window-local rectangle: the card above (or beside) the
/// slot, plus the margin the region uses.
pub fn popover_area(hwnd: HWND) -> Rect {
    let bounds = window_bounds(hwnd);
    let Some(host) = crate::platform::taskbar::latest() else {
        return Rect::new(0.0, 0.0, bounds.w, bounds.h);
    };
    let Some(slot) = host.slot else {
        return Rect::new(0.0, 0.0, bounds.w, bounds.h);
    };
    let scale = crate::platform::window::window_scale(hwnd);
    let card_w = 360.0 * scale;
    let card_h = 560.0 * scale;
    let gap = 8.0 * scale;
    let anchor_x = slot.x as f32 - bounds.x;
    let anchor_y = slot.y as f32 - bounds.y;
    let (left, top) = if host.edge.is_horizontal() {
        (
            anchor_x + slot.w as f32 * 0.5 - card_w * 0.5,
            if host.edge == crate::model::taskbar::TaskbarEdge::Bottom {
                anchor_y - card_h - gap
            } else {
                anchor_y + slot.h as f32 + gap
            },
        )
    } else if host.edge == crate::model::taskbar::TaskbarEdge::Left {
        (anchor_x + slot.w as f32 + gap, anchor_y)
    } else {
        (anchor_x - card_w - gap, anchor_y)
    };
    Rect::new(
        left,
        top,
        card_w.max(1.0),
        (card_h + gap + slot.h as f32 + 8.0).max(1.0),
    )
}

fn slot_area(hwnd: HWND, margin: f32) -> Rect {
    let bounds = window_bounds(hwnd);
    let Some(host) = crate::platform::taskbar::latest() else {
        return Rect::new(0.0, 0.0, bounds.w, bounds.h);
    };
    let Some(slot) = host.slot else {
        return Rect::new(0.0, 0.0, bounds.w, bounds.h);
    };
    Rect::new(
        slot.x as f32 - bounds.x - margin,
        slot.y as f32 - bounds.y - margin,
        slot.w as f32 + margin * 2.0,
        slot.h as f32 + margin * 2.0,
    )
}

fn window_bounds(hwnd: HWND) -> Rect {
    unsafe {
        let mut rect = RECT::default();
        let sized = std::mem::size_of::<RECT>() as u32;
        let dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut c_void,
            sized,
        );
        if dwm.is_err() {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        Rect::new(
            rect.left as f32,
            rect.top as f32,
            (rect.right - rect.left) as f32,
            (rect.bottom - rect.top) as f32,
        )
    }
}

fn capture_print_window(hwnd: HWND, width: i32, height: i32) -> Option<Vec<u8>> {
    unsafe {
        render_bits(width, height, |memory, _screen| {
            PrintWindow(hwnd, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool()
        })
    }
}

fn capture_desktop_crop(bounds: Rect, width: i32, height: i32) -> Option<Vec<u8>> {
    // A negative source origin makes BitBlt return black, so clamp to the
    // primary desktop origin.
    let source_x = bounds.x.max(0.0) as i32;
    let source_y = bounds.y.max(0.0) as i32;
    unsafe {
        render_bits(width, height, |memory, screen| {
            BitBlt(
                memory,
                0,
                0,
                width,
                height,
                Some(screen),
                source_x,
                source_y,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT),
            )
            .is_ok()
        })
    }
}

/// Renders into a top-down 32-bit DIB and returns the raw BGRA bytes.
unsafe fn render_bits(
    width: i32,
    height: i32,
    draw: impl FnOnce(HDC, HDC) -> bool,
) -> Option<Vec<u8>> {
    let screen = GetDC(None);
    if screen.0.is_null() {
        return None;
    }
    let memory = CreateCompatibleDC(Some(screen));
    if memory.0.is_null() {
        ReleaseDC(None, screen);
        return None;
    }

    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut c_void = std::ptr::null_mut();
    let mut rendered = None;
    if let Ok(bitmap) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
        let previous = SelectObject(memory, HGDIOBJ(bitmap.0));
        if !bits.is_null() && draw(memory, screen) {
            let length = (width as usize) * (height as usize) * 4;
            rendered = Some(std::slice::from_raw_parts(bits as *const u8, length).to_vec());
        }
        SelectObject(memory, previous);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }

    let _ = DeleteDC(memory);
    ReleaseDC(None, screen);
    rendered
}

fn bgra_to_rgba(bits: &[u8], width: i32, height: i32) -> RgbaImage {
    let mut rgba = Vec::with_capacity(bits.len());
    for pixel in bits.chunks(4) {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xff]);
    }
    RgbaImage::from_raw(width as u32, height as u32, rgba)
        .expect("DIB buffer length matches the requested size")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_conversion_swaps_channels_and_forces_opaque() {
        let bits = [0x10u8, 0x20, 0x30, 0x00, 0xaa, 0xbb, 0xcc, 0x00];
        let image = bgra_to_rgba(&bits, 2, 1);
        assert_eq!(image.dimensions(), (2, 1));
        assert_eq!(image.get_pixel(0, 0).0, [0x30, 0x20, 0x10, 0xff]);
        assert_eq!(image.get_pixel(1, 0).0, [0xcc, 0xbb, 0xaa, 0xff]);
    }
}
