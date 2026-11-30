//! Notch modes, content extents, and corner policy. Pure.

use super::layout::PILL_HEIGHT;

/// Hidden "peek" strip height at 100% scale.
pub const PEEK_HEIGHT: f32 = 12.0;
pub const MAX_CORNER_RADIUS: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotchMode {
    Fixed,
    Smart,
    Peek,
}

impl NotchMode {
    /// Height the pill asks for, in logical pixels, before scaling.
    pub fn pill_height(&self, content: ContentExtent) -> f32 {
        match self {
            NotchMode::Fixed => PILL_HEIGHT,
            NotchMode::Smart => PILL_HEIGHT.max(content.h),
            NotchMode::Peek => PEEK_HEIGHT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentExtent {
    pub w: f32,
    pub h: f32,
}

/// A capsule of half the height, never exceeding the 20 px logical cap.
pub fn pill_radius(height: f32, scale: f32) -> f32 {
    if height <= 0.0 || scale <= 0.0 {
        return 0.0;
    }
    (height * 0.5).min(MAX_CORNER_RADIUS * scale)
}
