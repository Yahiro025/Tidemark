//! The eleven agent marks, drawn from the shipping app's own artwork.
//!
//! Every mark is bare glyph: no tile, no plate, no border. Claude, Codex,
//! Copilot, Devin, Grok Bot and OpenCode are vector paths; Kiro, Antigravity,
//! Open Design, Command Code and Qoder ship as PNGs. The pad fractions and the
//! ink roles are ported from `tidemark/src/quota/marks/index.tsx`, so a mark sits
//! at the same optical size and in the same ink as the reference.
//!
//! The three monochrome PNGs are recoloured once, in memory: a PNG's pixels
//! cannot take a text colour, and recolouring on the paint path would allocate
//! every frame.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{div, prelude::*, px, rgb, svg, AnyElement, Image, ImageFormat, SharedString};

/// The glyph's ink for a monochrome mark on the pill's cream surface.
pub const INK: u32 = 0x18181b;
/// The glyph's ink on the dark hero card and the watch spotlight: the same
/// near-white the card's own strong text uses.
pub const INK_DARK: u32 = 0xf5f5f7;
/// Devin sits one step quieter than the rest.
pub const MUTED_INK: u32 = 0x52525b;
/// OpenCode's inner square.
pub const INNER_INK: u32 = 0x9ca3af;
/// Claude's published asterisk orange, on every surface.
pub const CLAUDE_ORANGE: u32 = 0xd97757;

/// Inset of the glyph inside the 24-unit box, matching the Go `pad` fraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkSpec {
    pub pad: f32,
    /// Whether the artwork is a raster rather than an SVG path.
    pub raster: bool,
    /// Whether the raster is a single-colour glyph that takes the pill's ink.
    pub mono: bool,
}

impl MarkSpec {
    /// The rendered box for a 24-unit mark at `size` pixels.
    pub fn box_for(&self, size: f32) -> f32 {
        size * (1.0 - 2.0 * self.pad)
    }
}

/// Every mark the pill can name, with the reference pad.
pub fn spec(id: &str) -> Option<MarkSpec> {
    let spec = |pad: f32, raster: bool, mono: bool| MarkSpec { pad, raster, mono };
    Some(match id {
        "claude" => spec(0.10, false, false),
        "kiro" => spec(0.11, true, false),
        // The readers still report "codex"; OpenAI's blossom replaces the old
        // mark.
        "codex" | "chatgpt" => spec(0.09, false, false),
        "opendesign" => spec(0.13, true, true),
        "copilot" => spec(0.11, false, false),
        "devin" => spec(0.12, false, false),
        "antigravity" => spec(0.12, true, false),
        "grokbot" => spec(0.13, false, false),
        "commandcode" => spec(0.12, true, true),
        "qoder" => spec(0.12, true, true),
        "opencode" => spec(0.14, false, false),
        _ => return None,
    })
}

/// The SVG file for a vector mark, or `None` for a raster one.
pub fn svg_path(id: &str) -> Option<&'static str> {
    Some(match id {
        "claude" => "marks/claude.svg",
        "codex" | "chatgpt" => "marks/chatgpt.svg",
        "copilot" => "marks/copilot.svg",
        "devin" => "marks/devin.svg",
        "grokbot" => "marks/grokbot.svg",
        "opencode" => "marks/opencode.svg",
        _ => return None,
    })
}

/// The ink a vector mark draws in. `None` means the element's own text colour,
/// which is what every monochrome mark wants.
pub fn svg_ink(id: &str) -> Option<u32> {
    match id {
        "claude" => Some(CLAUDE_ORANGE),
        _ => None,
    }
}

/// The rasterised mark ids, all five shipped as 256x256 PNGs.
pub const RASTER_IDS: [&str; 5] = ["kiro", "antigravity", "opendesign", "commandcode", "qoder"];

/// One decoded raster, cached for the life of the process.
type RasterCache = HashMap<(&'static str, u32), Arc<Image>>;

fn image_cache() -> &'static Mutex<RasterCache> {
    static CACHE: OnceLock<Mutex<RasterCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Recolours a monochrome PNG to `ink`, keeping the artwork's own alpha. The
/// tinted file is re-encoded once and cached, so the paint path only ever
/// hands GPUI a finished image.
pub fn raster_image(id: &str, ink: u32) -> Option<Arc<Image>> {
    let spec = spec(id)?;
    let id: &'static str = RASTER_IDS.iter().find(|known| **known == id).copied()?;
    let key = (id, if spec.mono { ink } else { 0 });
    if let Ok(cache) = image_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Some(Arc::clone(hit));
        }
    }

    let bytes = crate::ui::assets::raster_bytes(id)?;
    let image = if spec.mono {
        let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
        let mut rgba = decoded.into_rgba8();
        let red = ((ink >> 16) & 0xff) as u8;
        let green = ((ink >> 8) & 0xff) as u8;
        let blue = (ink & 0xff) as u8;
        for pixel in rgba.pixels_mut() {
            // A monochrome mark's colour is irrelevant; its alpha is the
            // glyph. Recolouring keeps antialiased edges smooth.
            *pixel = image::Rgba([red, green, blue, pixel.0[3]]);
        }
        let mut encoded = Vec::new();
        rgba.write_to(
            &mut std::io::Cursor::new(&mut encoded),
            image::ImageFormat::Png,
        )
        .ok()?;
        Image::from_bytes(ImageFormat::Png, encoded)
    } else {
        Image::from_bytes(ImageFormat::Png, bytes.to_vec())
    };

    let image = Arc::new(image);
    if let Ok(mut cache) = image_cache().lock() {
        cache.insert(key, Arc::clone(&image));
    }
    Some(image)
}

/// The bare agent mark: no tile, no plate, no border. It is `size` pixels
/// square and scales to whatever box its parent gives it. `ink` is the glyph's
/// colour on a monochrome mark; Claude keeps its published orange and the
/// colour mats keep their own pixels.
pub fn agent_mark(id: &str, size: f32, ink: u32) -> AnyElement {
    let Some(spec) = spec(id) else {
        return div().size(px(size)).flex_shrink_0().into_any_element();
    };
    let box_size = spec.box_for(size);

    if spec.raster {
        let ink = if spec.mono { ink } else { 0 };
        let mark: AnyElement = match raster_image(id, ink) {
            Some(image) => gpui::img(image)
                .size(px(box_size))
                .flex_shrink_0()
                .into_any_element(),
            None => div().size(px(box_size)).flex_shrink_0().into_any_element(),
        };
        // The raster sits in the same centred box as a vector mark, so marks
        // from both sources share one horizontal centre column in a row.
        return div()
            .size(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(mark)
            .into_any_element();
    }

    let Some(path) = svg_path(id) else {
        return div().size(px(size)).flex_shrink_0().into_any_element();
    };
    // OpenCode's file carries both tones: the muted inner square as its own
    // path at 45% opacity, and the ink frame on top. GPUI paints an SVG with
    // the element's own `text_color`, so the ink must be set here; a colour on
    // an ancestor never reaches it.
    let ink = svg_ink(id).unwrap_or(ink);
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(SharedString::from(path))
                .size(px(box_size))
                .flex_shrink_0()
                .text_color(rgb(ink)),
        )
        .into_any_element()
}

/// A bare SVG icon from `assets/icons`, tinted by the element's text colour.
///
/// GPUI paints an SVG with the *element's own* `text_color`; a colour set on an
/// ancestor never reaches it. Every call therefore states its ink, which is also
/// why an icon can sit in a dark card without inheriting the card's light text.
pub fn icon(name: &str, size: f32, ink: u32) -> AnyElement {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_shrink_0()
        .text_color(rgb(ink))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_roster_agent_has_exactly_one_artwork_source() {
        for id in crate::model::quota::QUOTA_AGENT_IDS {
            let spec = spec(id).unwrap_or_else(|| panic!("{id} has no mark spec"));
            let vector = svg_path(id).is_some();
            let raster = crate::ui::assets::raster_bytes(id).is_some();
            assert!(
                vector != raster,
                "{id} must resolve to exactly one of a vector or a raster mark"
            );
            assert_eq!(spec.raster, raster, "{id} spec disagrees with its artwork");
            assert!(spec.pad > 0.0 && spec.pad < 0.2, "{id} pad is out of range");
        }
        assert!(spec("nope").is_none());
        assert!(svg_path("nope").is_none());
    }

    #[test]
    fn the_pad_fractions_match_the_reference_mark_table() {
        // Ported verbatim from `tidemark/src/quota/marks/index.tsx`.
        let expected = [
            ("claude", 0.10),
            ("kiro", 0.11),
            ("codex", 0.09),
            ("opendesign", 0.13),
            ("copilot", 0.11),
            ("devin", 0.12),
            ("antigravity", 0.12),
            ("grokbot", 0.13),
            ("commandcode", 0.12),
            ("qoder", 0.12),
            ("opencode", 0.14),
        ];
        for (id, pad) in expected {
            assert_eq!(spec(id).expect(id).pad, pad, "{id}");
        }
        // The rendered box is the padded share of the 24-unit mark.
        let claude = spec("claude").expect("claude");
        assert!((claude.box_for(24.0) - 24.0 * 0.8).abs() < 1e-4);
    }

    #[test]
    fn only_claude_overrides_the_default_vector_ink() {
        assert_eq!(svg_ink("claude"), Some(CLAUDE_ORANGE));
        for id in ["codex", "copilot", "devin", "grokbot", "opencode"] {
            assert_eq!(svg_ink(id), None, "{id}");
        }
    }

    #[test]
    fn the_monochrome_raster_set_is_exactly_the_three_tinted_marks() {
        let mono: Vec<&str> = RASTER_IDS
            .into_iter()
            .filter(|id| spec(id).is_some_and(|spec| spec.mono))
            .collect();
        assert_eq!(mono, vec!["opendesign", "commandcode", "qoder"]);
        let colour: Vec<&str> = RASTER_IDS
            .into_iter()
            .filter(|id| spec(id).is_some_and(|spec| !spec.mono))
            .collect();
        assert_eq!(colour, vec!["kiro", "antigravity"]);
    }

    #[test]
    fn a_tinted_raster_is_built_once_and_reused() {
        let first = raster_image("commandcode", INK).expect("commandcode");
        let second = raster_image("commandcode", INK).expect("commandcode");
        assert!(
            Arc::ptr_eq(&first, &second),
            "the tinted PNG must be cached"
        );
        // The same glyph at a different ink is a different entry.
        let other = raster_image("commandcode", 0xf5f5f6).expect("light ink");
        assert!(!Arc::ptr_eq(&first, &other));
        // A colour mark ignores ink entirely.
        let kiro = raster_image("kiro", INK).expect("kiro");
        let kiro_plain = raster_image("kiro", 0).expect("kiro");
        assert!(Arc::ptr_eq(&kiro, &kiro_plain));
        assert!(raster_image("claude", INK).is_none());
    }

    #[test]
    fn an_unknown_mark_draws_nothing_instead_of_a_wrong_logo() {
        // The fallback is an empty box of the requested size, never a letter
        // badge: a wrong logo is worse than a quiet gap.
        let element = agent_mark("nope", 18.0, INK);
        drop(element);
    }
}
