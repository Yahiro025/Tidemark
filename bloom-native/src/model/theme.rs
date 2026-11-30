//! Design tokens. One source for colours, type, radii, and spacing so the
//! strip, the future panel, and `--shot` golden diffs agree.

// The 3.10.0 resting housing is matte black with a hairline border.
pub const PILL_BG: u32 = 0x0a0a0c;
pub const PILL_BORDER: u32 = 0x1c1c20;
pub const TEXT_PRIMARY: u32 = 0xf4f4f5;
pub const TEXT_MUTED: u32 = 0x8b8b93;
pub const ACCENT: u32 = 0x34d399;
pub const WARN: u32 = 0xfbbf24;
pub const DANGER: u32 = 0xf87171;
pub const STATUS_ACTIVE: u32 = 0x22d3ee;

pub const RADIUS_PILL: f32 = 20.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_BADGE: f32 = 5.0;

pub const TYPE_LABEL: f32 = 11.0;
pub const TYPE_VALUE: f32 = 12.0;
pub const TYPE_TITLE: f32 = 13.0;

pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;

pub const NOTCH_FRAME_W: f32 = 360.0;
pub const NOTCH_FRAME_H: f32 = 48.0;
