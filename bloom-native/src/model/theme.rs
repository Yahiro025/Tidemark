//! Design tokens for the taskbar pill and the Settings window.
//!
//! The values are the shipping taskbar strip's own (`bloom/src/taskbar.css` in
//! the reference commit): one warm cream capsule with dark ink on both light
//! and dark Windows bars, and the usage bands from the ring's own palette.

// The pill's warm cream surface, one tone on every taskbar.
pub const SURFACE: u32 = 0xfaf8f5;
/// Hairline inset edge: rgba(28, 25, 23, 0.10) over the cream.
pub const SURFACE_EDGE: u32 = 0xe7e4e0;
pub const TEXT_PRIMARY: u32 = 0x1c1917;
pub const TEXT_MUTED: u32 = 0x57534e;
/// The selected mark's terracotta underline.
pub const SELECTION: u32 = 0xc2410c;
/// The ring track: rgba(24, 24, 27, 0.11) over the cream.
pub const TRACK: u32 = 0xe2ded9;

// Usage bands, from the ring's `data-band` colours.
pub const ACCENT: u32 = 0x10b981;
pub const WARN: u32 = 0xf97316;
pub const DANGER: u32 = 0xdc2626;
/// The muted amber/red the strip's compact digits use.
pub const STRIP_AMBER: u32 = 0xb45309;
pub const STRIP_RED: u32 = 0xdc2626;
/// A waiting mark dims to this share of full opacity.
pub const WAITING_OPACITY: f32 = 0.5;

pub const RADIUS_PILL: f32 = 12.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_ICON_BTN: f32 = 5.0;
pub const RADIUS_BADGE: f32 = 8.0;

pub const TYPE_LABEL: f32 = 11.0;
pub const TYPE_VALUE: f32 = 12.0;
pub const TYPE_TITLE: f32 = 13.0;

pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;

/// The pill's own vertical inset inside the bar: `calc(100% - 8px)`.
pub const PILL_VERTICAL_INSET: f32 = 8.0;
/// One resting agent segment: 42 wide, 40 tall at 100%.
pub const SEGMENT_MIN_W: f32 = 42.0;
pub const SEGMENT_MIN_H: f32 = 40.0;
/// The "+N folded" segment.
pub const MORE_SEGMENT_W: f32 = 30.0;
/// The ring target inside a segment.
pub const RING_SIZE: f32 = 32.0;
/// The mark's inset inside its ring box.
pub const RING_MARK_INSET: f32 = 4.0;
/// The hairline under the selected mark: `14x2`, terracotta, fully round.
pub const SELECTION_BAR_W: f32 = 14.0;
pub const SELECTION_BAR_H: f32 = 2.0;
/// The hover capsule's wash: rgba(28, 25, 23, 0.08).
pub const HOVER_WASH: u32 = 0xf2efec;
/// 0.08 of ink over cream, as an alpha for `hsla` call sites.
pub const HOVER_WASH_ALPHA: f32 = 0.08;
/// The popover row's selected wash and hairline.
pub const ROW_SELECTED_ALPHA: f32 = 0.085;
pub const ROW_SELECTED_EDGE_ALPHA: f32 = 0.08;

// The dark hero card. Reference `.qs-display.spotlight-card`.
pub const CARD_DARK: u32 = 0x121318;
pub const CARD_DARK_EDGE_ALPHA: f32 = 0.1;
pub const CARD_DARK_INK: u32 = 0xf4f2f6;
pub const CARD_DARK_INK_STRONG: u32 = 0xf5f5f7;
pub const CARD_DARK_INK_BODY: u32 = 0xd1d1d6;
pub const CARD_DARK_MUTED: u32 = 0x9898a0;
pub const CARD_DARK_CAPTION: u32 = 0x8e8e93;
pub const CARD_DARK_TRACK_ALPHA: f32 = 0.14;
pub const CARD_DARK_DIVIDER_ALPHA: f32 = 0.08;
/// Dark-card usage bands: the reference's LED greens and ambers.
pub const DARK_GREEN: u32 = 0x32d74b;
pub const DARK_AMBER: u32 = 0xffd60a;
pub const DARK_RED: u32 = 0xff453a;
/// The reference's red for a failed row's reason text.
pub const DARK_ERROR: u32 = 0xff6961;
/// A failed ring's track carries this red at 40% alpha.
pub const FAILED_TRACK_RED: u32 = 0xff453a;
