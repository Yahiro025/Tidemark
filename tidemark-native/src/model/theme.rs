//! Design tokens for the taskbar pill and the Settings window.
//!
//! The brand palette (`assets/brand/BRAND.md`) is charcoal ink, stone and warm
//! sand. The UI accent is fixed Windows 11 Fluent blue; the brand's sea blues
//! live only in the brand SVGs. The pill keeps its warm cream capsule; usage
//! reads Fluent blue until it turns amber or red.

// Brand palette, sampled from the Tidemark reference board.
pub const BRAND_INK: u32 = 0x24272a;
pub const BRAND_STONE: u32 = 0xbbb5ae;
pub const BRAND_SAND: u32 = 0xe6dfd7;
// Fixed Windows 11 Fluent accents: blue on light surfaces, light blue on the
// dark hero card.
pub const BRAND_FLUENT: u32 = 0x0078d4;
pub const BRAND_FLUENT_LIGHT: u32 = 0x4cc2ff;

// The pill's warm cream surface, one tone on every taskbar.
pub const SURFACE: u32 = 0xfaf8f5;
/// Hairline inset edge: rgba(36, 39, 42, 0.10) over the cream.
pub const SURFACE_EDGE: u32 = 0xe6e4e1;
pub const TEXT_PRIMARY: u32 = BRAND_INK;
pub const TEXT_MUTED: u32 = 0x5d5f62;
/// The selected mark's underline: the Fluent blue accent, not a second accent.
pub const SELECTION: u32 = BRAND_FLUENT;
/// The ring track: rgba(36, 39, 42, 0.11) over the cream.
pub const TRACK: u32 = 0xe2e0dd;

// Usage bands. Healthy usage is Fluent blue; warn and danger stay semantic.
pub const ACCENT: u32 = BRAND_FLUENT;
/// Keeps warning meters distinct on cream, including over a dark taskbar.
pub const WARN: u32 = 0xbb641c;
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

/// The pill's own vertical inset inside the bar: `calc(100% - 10px)`.
pub const PILL_VERTICAL_INSET: f32 = 10.0;
/// One resting agent segment: 36 wide, 36 tall at 100%.
pub const SEGMENT_MIN_W: f32 = 36.0;
pub const SEGMENT_MIN_H: f32 = 36.0;
/// The "+N folded" segment.
pub const MORE_SEGMENT_W: f32 = 30.0;
/// The ring target inside a segment.
pub const RING_SIZE: f32 = 26.0;
/// The mark's inset inside its ring box.
pub const RING_MARK_INSET: f32 = 4.0;
/// The hairline under the selected mark: `12x2.5`, Fluent blue, fully round.
pub const SELECTION_BAR_W: f32 = 12.0;
pub const SELECTION_BAR_H: f32 = 2.5;
/// The hover capsule's wash: rgba(28, 25, 23, 0.08).
pub const HOVER_WASH: u32 = 0xf2efec;
/// 0.08 of ink over cream, as an alpha for `hsla` call sites.
pub const HOVER_WASH_ALPHA: f32 = 0.08;
/// The popover row's selected wash and hairline.
pub const ROW_SELECTED_ALPHA: f32 = 0.085;
pub const ROW_SELECTED_EDGE_ALPHA: f32 = 0.08;

// The dark hero card: the brand's charcoal ink.
pub const CARD_DARK: u32 = BRAND_INK;
pub const CARD_DARK_EDGE_ALPHA: f32 = 0.1;
pub const CARD_DARK_INK: u32 = 0xf4f2f6;
pub const CARD_DARK_INK_STRONG: u32 = 0xf5f5f7;
pub const CARD_DARK_INK_BODY: u32 = 0xd1d1d6;
pub const CARD_DARK_MUTED: u32 = 0x9898a0;
pub const CARD_DARK_CAPTION: u32 = 0x8e8e93;
pub const CARD_DARK_TRACK_ALPHA: f32 = 0.18;
pub const CARD_DARK_DIVIDER_ALPHA: f32 = 0.08;
/// Dark-card usage bands. Healthy is Fluent light blue, matching the blue
/// rings on cream; amber and red stay the reference's LED tones.
pub const DARK_OK: u32 = BRAND_FLUENT_LIGHT;
pub const DARK_AMBER: u32 = 0xf2b95c;
pub const DARK_RED: u32 = 0xf77865;
/// The reference's red for a failed row's reason text.
pub const DARK_ERROR: u32 = 0xff6961;

// macOS Settings chrome, warmed to the brand: a sand-gray window, a darker
// sidebar, white grouped cards, and Fluent blue as the system accent
// (macOS tints the default button and switches with the accent colour).
pub const SETTINGS_WINDOW_BG: u32 = 0xf5f2ee;
pub const SETTINGS_SIDEBAR: u32 = 0xebe6e0;
pub const SETTINGS_CARD: u32 = 0xffffff;
pub const SETTINGS_CARD_EDGE: u32 = 0xe4ded7;
pub const SETTINGS_DIVIDER: u32 = 0xebe6df;
pub const SETTINGS_SELECTED: u32 = 0xddd6ce;
pub const SETTINGS_ACCENT: u32 = BRAND_FLUENT;
pub const SETTINGS_SWITCH_ON: u32 = BRAND_FLUENT;
pub const TRAFFIC_CLOSE: u32 = 0xff5f57;
pub const TRAFFIC_MINIMIZE: u32 = 0xfebc2e;
pub const TRAFFIC_ZOOM: u32 = 0x28c840;
/// Traffic-light glyphs as `0xRRGGBBAA`: semi-transparent black, drawn with
/// `rgba`, the way the symbols sit etched into the colored dots.
pub const TRAFFIC_GLYPH_RGBA: u32 = 0x00000099;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_tokens_pin_fluent_accents() {
        assert_eq!(BRAND_FLUENT, 0x0078d4);
        assert_eq!(BRAND_FLUENT_LIGHT, 0x4cc2ff);
        assert_eq!(ACCENT, BRAND_FLUENT);
        assert_eq!(SELECTION, BRAND_FLUENT);
        assert_eq!(SETTINGS_ACCENT, BRAND_FLUENT);
        assert_eq!(SETTINGS_SWITCH_ON, BRAND_FLUENT);
        assert_eq!(DARK_OK, BRAND_FLUENT_LIGHT);
        assert_ne!(ACCENT, DARK_OK);
        assert_eq!(WARN, 0xbb641c);
        assert_eq!(DANGER, 0xdc2626);
        assert_eq!(TRACK, 0xe2e0dd);
        assert_eq!(SURFACE, 0xfaf8f5);
    }
}
