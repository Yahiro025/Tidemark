//! The app's embedded assets and fonts.
//!
//! Every mark and icon ships inside the binary: the pill must paint on its
//! first frame, and a missing file beside the executable would leave a hole in
//! the strip. GPUI renders an SVG into an alpha mask and tints it with the
//! element's text colour, so one monochrome SVG serves every surface; the
//! raster marks keep their own colour and are read from [`raster_bytes`].
//!
//! Inter is registered from the three weights the shipping UI uses, so the
//! pill and the popover share the reference typography instead of whatever the
//! system picks for `sans-serif`.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// Where an embedded asset lives, as the `AssetSource` names it.
pub const MARKS_DIR: &str = "marks";
pub const ICONS_DIR: &str = "icons";

/// Every embedded SVG, in one table so `list` and `load` cannot drift.
pub const SVG_ASSETS: [(&str, &[u8]); 19] = [
    (
        "marks/claude.svg",
        include_bytes!("../../assets/marks/claude.svg"),
    ),
    (
        "marks/chatgpt.svg",
        include_bytes!("../../assets/marks/chatgpt.svg"),
    ),
    (
        "marks/copilot.svg",
        include_bytes!("../../assets/marks/copilot.svg"),
    ),
    (
        "marks/devin.svg",
        include_bytes!("../../assets/marks/devin.svg"),
    ),
    (
        "marks/grokbot.svg",
        include_bytes!("../../assets/marks/grokbot.svg"),
    ),
    (
        "marks/opencode.svg",
        include_bytes!("../../assets/marks/opencode.svg"),
    ),
    (
        "icons/wrench.svg",
        include_bytes!("../../assets/icons/wrench.svg"),
    ),
    (
        "icons/minimize-2.svg",
        include_bytes!("../../assets/icons/minimize-2.svg"),
    ),
    (
        "icons/maximize-2.svg",
        include_bytes!("../../assets/icons/maximize-2.svg"),
    ),
    (
        "icons/pin.svg",
        include_bytes!("../../assets/icons/pin.svg"),
    ),
    ("icons/x.svg", include_bytes!("../../assets/icons/x.svg")),
    (
        "icons/clock.svg",
        include_bytes!("../../assets/icons/clock.svg"),
    ),
    (
        "icons/refresh-cw.svg",
        include_bytes!("../../assets/icons/refresh-cw.svg"),
    ),
    (
        "icons/bell.svg",
        include_bytes!("../../assets/icons/bell.svg"),
    ),
    (
        "icons/check.svg",
        include_bytes!("../../assets/icons/check.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../../assets/icons/chevron-right.svg"),
    ),
    (
        "icons/layers.svg",
        include_bytes!("../../assets/icons/layers.svg"),
    ),
    (
        "icons/info.svg",
        include_bytes!("../../assets/icons/info.svg"),
    ),
    (
        "icons/arrow-left.svg",
        include_bytes!("../../assets/icons/arrow-left.svg"),
    ),
];

/// The five rasterised marks, all 256x256 PNGs.
pub fn raster_bytes(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "kiro" => include_bytes!("../../assets/marks/kiro.png"),
        "antigravity" => include_bytes!("../../assets/marks/antigravity.png"),
        "opendesign" => include_bytes!("../../assets/marks/opendesign.png"),
        "commandcode" => include_bytes!("../../assets/marks/commandcode.png"),
        "qoder" => include_bytes!("../../assets/marks/qoder.png"),
        _ => return None,
    })
}

/// Inter's three weights, in the order the text system wants them.
pub const INTER_FONTS: [&[u8]; 3] = [
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
];

/// The family name Inter's own name table reports, so `font_family` and the
/// registered fonts cannot disagree.
pub const INTER_FAMILY: &str = "Inter";

/// Adds Inter to the text system. Called once, before the first window opens.
pub fn register_inter_fonts(cx: &gpui::App) {
    let fonts: Vec<Cow<'static, [u8]>> = INTER_FONTS
        .iter()
        .map(|bytes| Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        eprintln!("Inter could not be registered: {err}");
    }
}

/// The `AssetSource` the application installs at startup.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(SVG_ASSETS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        Ok(SVG_ASSETS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| {
                prefix.is_empty()
                    || *name == prefix
                    || name
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'))
            })
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_svg_asset_loads_under_its_own_name() {
        assert_eq!(SVG_ASSETS.len(), 19);
        for (name, bytes) in SVG_ASSETS {
            assert!(!bytes.is_empty(), "{name} is empty");
            let loaded = Assets.load(name).expect("asset source").expect("present");
            assert_eq!(loaded.as_ref(), bytes, "{name} changed between reads");
            assert!(
                bytes.starts_with(b"<svg"),
                "{name} is not a bare SVG document"
            );
        }
        assert!(Assets.load("marks/missing.svg").expect("source").is_none());
    }

    #[test]
    fn listing_a_directory_names_only_its_own_assets() {
        let marks = Assets.list(MARKS_DIR).expect("marks list");
        assert_eq!(marks.len(), 6);
        assert!(marks.iter().all(|name| name.starts_with("marks/")));

        let icons = Assets.list(ICONS_DIR).expect("icons list");
        assert_eq!(icons.len(), 13, "the taskbar icon set is complete");

        assert_eq!(Assets.list("").expect("root list").len(), SVG_ASSETS.len());
    }

    #[test]
    fn every_raster_mark_is_a_png() {
        for id in ["kiro", "antigravity", "opendesign", "commandcode", "qoder"] {
            let bytes = raster_bytes(id).unwrap_or_else(|| panic!("{id} missing"));
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "{id} is not a PNG");
        }
        assert!(raster_bytes("claude").is_none());
    }

    #[test]
    fn inter_fonts_are_present_in_three_weights() {
        assert_eq!(INTER_FONTS.len(), 3);
        for bytes in INTER_FONTS {
            assert!(bytes.len() > 100_000, "a real TTF, not a stub");
            // sfnt version 1.0: 0x00010000, or 'true' for older builds.
            let tag = &bytes[..4];
            assert!(
                tag == [0x00, 0x01, 0x00, 0x00] || tag == b"true" || tag == b"OTTO",
                "unexpected sfnt tag {tag:?}"
            );
        }
    }
}
