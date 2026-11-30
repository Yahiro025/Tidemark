//! Which shell surface the notch is anchored to. Detection is OS work
//! (`platform/hooks.rs`); the priority and anchor math here is pure.

use serde_json::Value;

use super::layout::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostSurface {
    /// A real Windows taskbar, either the stock one or a replacement shell.
    Taskbar,
    /// MyDockFinder's menu bar, which bloom/AGENTS.md names as the live shell.
    MyFinder,
    /// No recognised shell: float over the bare work area.
    Standalone,
}

impl HostSurface {
    /// Higher wins when more than one surface reports itself.
    pub fn priority(&self) -> u8 {
        match self {
            HostSurface::MyFinder => 3,
            HostSurface::Taskbar => 2,
            HostSurface::Standalone => 1,
        }
    }

    /// Gap between the top of the work area and the notch frame, in physical
    /// pixels. Standalone needs a small gap so the pill does not touch the
    /// screen edge; a shell bar already provides its own separation.
    pub fn top_gap(&self, scale: f32) -> f32 {
        match self {
            HostSurface::Standalone => 8.0 * scale,
            HostSurface::MyFinder | HostSurface::Taskbar => 0.0,
        }
    }

    /// Pure mapping from a detected marker string to a host surface.
    pub fn from_marker(marker: &str) -> Self {
        let lower = marker.to_ascii_lowercase();
        if lower.contains("mydock") || lower.contains("myfinder") {
            HostSurface::MyFinder
        } else if lower.contains("taskbar") || lower.contains("tray") || lower.contains("explorer")
        {
            HostSurface::Taskbar
        } else {
            HostSurface::Standalone
        }
    }

    /// The surface to anchor to when several are present.
    pub fn prefer(candidates: &[HostSurface]) -> HostSurface {
        candidates
            .iter()
            .copied()
            .max_by_key(HostSurface::priority)
            .unwrap_or(HostSurface::Standalone)
    }

    /// Stable lowercase name, the same spelling `host_layouts.json` uses.
    pub fn as_str(&self) -> &'static str {
        match self {
            HostSurface::MyFinder => "myfinder",
            HostSurface::Taskbar => "taskbar",
            HostSurface::Standalone => "standalone",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarEdge {
    Top,
    Bottom,
    Left,
    Right,
}

impl BarEdge {
    /// True for a bar along the top or bottom screen edge. Its free slot runs
    /// along x; a left or right bar's free slot runs along y.
    pub fn is_horizontal(self) -> bool {
        matches!(self, BarEdge::Top | BarEdge::Bottom)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BarEdge::Top => "top",
            BarEdge::Bottom => "bottom",
            BarEdge::Left => "left",
            BarEdge::Right => "right",
        }
    }

    pub fn from_str_name(name: &str) -> Option<Self> {
        match name {
            "top" => Some(BarEdge::Top),
            "bottom" => Some(BarEdge::Bottom),
            "left" => Some(BarEdge::Left),
            "right" => Some(BarEdge::Right),
            _ => None,
        }
    }
}

/// One shell bar's free slot, in physical pixels in screen space.
///
/// `start..end` is the room the shell leaves free along the bar's long axis
/// (`x` for a top or bottom bar, `y` for a left or right one). `thickness` is
/// the bar's short axis. Both come from the shell's own window geometry, so the
/// notch never has to guess where the clock or the tray starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarSlot {
    pub edge: BarEdge,
    pub start: f32,
    pub end: f32,
    pub thickness: f32,
}

impl BarSlot {
    pub const fn new(edge: BarEdge, start: f32, end: f32, thickness: f32) -> Self {
        Self {
            edge,
            start,
            end,
            thickness,
        }
    }

    fn low(&self) -> f32 {
        self.start.min(self.end)
    }

    fn span(&self) -> f32 {
        (self.end - self.start).abs()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostAnchorInput {
    /// The monitor's full rectangle in physical pixels. A shell bar sits inside
    /// it; the frame is always clamped back into it.
    pub work_area: Rect,
    pub scale: f32,
    /// Logical notch size, scaled by `scale` inside the solver.
    pub width: f32,
    pub height: f32,
    pub myfinder: Option<BarSlot>,
    pub taskbar: Option<BarSlot>,
}

impl HostAnchorInput {
    pub fn new(work_area: Rect, scale: f32, width: f32, height: f32) -> Self {
        Self {
            work_area,
            scale,
            width,
            height,
            myfinder: None,
            taskbar: None,
        }
    }

    /// MyFinder owns the bar whenever it reports a slot. A taskbar slot is used
    /// only when MyFinder is absent; with neither, the notch floats.
    pub fn surface(&self) -> HostSurface {
        if self.myfinder.is_some() {
            HostSurface::MyFinder
        } else if self.taskbar.is_some() {
            HostSurface::Taskbar
        } else {
            HostSurface::Standalone
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostAnchor {
    pub surface: HostSurface,
    pub frame: Rect,
}

/// Solves the notch frame against the detected shell bar. Priority is strict:
/// MyFinder, then the native taskbar, then standalone. Every result is clamped
/// into `work_area`, so a bar thinner than the notch, a bar wider than the
/// monitor, or a 200% display cannot push the frame off screen.
pub fn resolve_host_anchor(input: HostAnchorInput) -> HostAnchor {
    let scale = if input.scale.is_finite() {
        input.scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let work = input.work_area;
    let surface = input.surface();
    let slot = match surface {
        HostSurface::MyFinder => input.myfinder,
        HostSurface::Taskbar => input.taskbar,
        HostSurface::Standalone => None,
    };

    let frame = match slot {
        Some(slot) => anchor_in_bar(work, scale, input.width, input.height, slot),
        None => anchor_standalone(work, scale, input.width, input.height),
    };

    HostAnchor {
        surface,
        frame: frame.clamp_within(&work),
    }
}

fn anchor_standalone(work: Rect, scale: f32, width: f32, height: f32) -> Rect {
    let w = (width * scale).min(work.w.max(0.0));
    let h = (height * scale).min(work.h.max(0.0));
    Rect::new(
        work.x + (work.w - w) * 0.5,
        work.y + HostSurface::Standalone.top_gap(scale),
        w,
        h,
    )
}

fn anchor_in_bar(work: Rect, scale: f32, width: f32, height: f32, slot: BarSlot) -> Rect {
    let w = (width * scale).min(work.w.max(0.0));
    let h = (height * scale).min(work.h.max(0.0));
    let thickness = slot.thickness.max(0.0);
    let low = slot.low();
    let span = slot.span();

    match slot.edge {
        BarEdge::Top | BarEdge::Bottom => {
            let band_y = if slot.edge == BarEdge::Top {
                work.y
            } else {
                work.bottom() - thickness
            };
            Rect::new(low + (span - w) * 0.5, band_y + (thickness - h) * 0.5, w, h)
        }
        BarEdge::Left | BarEdge::Right => {
            let band_x = if slot.edge == BarEdge::Left {
                work.x
            } else {
                work.right() - thickness
            };
            Rect::new(band_x + (thickness - w) * 0.5, low + (span - h) * 0.5, w, h)
        }
    }
}

/// Reads one fixture case. Kept in the model so the JSON stays the single
/// source for the four-scale matrix and never drifts from the solver.
pub fn anchor_input_from_json(case: &Value) -> Option<HostAnchorInput> {
    let work = case.get("workArea")?;
    let work_area = Rect::new(
        work.get("x")?.as_f64()? as f32,
        work.get("y")?.as_f64()? as f32,
        work.get("w")?.as_f64()? as f32,
        work.get("h")?.as_f64()? as f32,
    );
    let notch = case.get("notch")?;
    let mut input = HostAnchorInput::new(
        work_area,
        case.get("scale")?.as_f64()? as f32,
        notch.get("width")?.as_f64()? as f32,
        notch.get("height")?.as_f64()? as f32,
    );
    input.myfinder = case.get("myfinder").and_then(bar_slot_from_json);
    input.taskbar = case.get("taskbar").and_then(bar_slot_from_json);
    Some(input)
}

fn bar_slot_from_json(value: &Value) -> Option<BarSlot> {
    Some(BarSlot::new(
        BarEdge::from_str_name(value.get("edge")?.as_str()?)?,
        value.get("start")?.as_f64()? as f32,
        value.get("end")?.as_f64()? as f32,
        value.get("thickness")?.as_f64()? as f32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_inside(inner: Rect, outer: Rect, label: &str) {
        let eps = 0.01;
        assert!(
            inner.x >= outer.x - eps
                && inner.y >= outer.y - eps
                && inner.right() <= outer.right() + eps
                && inner.bottom() <= outer.bottom() + eps,
            "{label}: {inner:?} escapes work area {outer:?}"
        );
    }

    #[test]
    fn prefer_keeps_myfinder_over_a_plain_taskbar() {
        assert_eq!(
            HostSurface::prefer(&[HostSurface::Taskbar, HostSurface::MyFinder]),
            HostSurface::MyFinder
        );
        assert_eq!(HostSurface::prefer(&[]), HostSurface::Standalone);
    }

    #[test]
    fn marker_mapping_is_case_insensitive() {
        assert_eq!(
            HostSurface::from_marker("MyDockFinder"),
            HostSurface::MyFinder
        );
        assert_eq!(
            HostSurface::from_marker("shell_traywnd"),
            HostSurface::Taskbar
        );
        assert_eq!(HostSurface::from_marker(""), HostSurface::Standalone);
    }

    #[test]
    fn host_priority_is_myfinder_then_taskbar_then_standalone() {
        let work = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let myfinder = BarSlot::new(BarEdge::Top, 0.0, 1920.0, 30.0);
        let taskbar = BarSlot::new(BarEdge::Bottom, 0.0, 1920.0, 48.0);

        let none = HostAnchorInput::new(work, 1.0, 340.0, 40.0);
        assert_eq!(none.surface(), HostSurface::Standalone);
        assert_eq!(resolve_host_anchor(none).surface, HostSurface::Standalone);

        let taskbar_only = HostAnchorInput {
            taskbar: Some(taskbar),
            ..none
        };
        assert_eq!(taskbar_only.surface(), HostSurface::Taskbar);
        assert_eq!(
            resolve_host_anchor(taskbar_only).surface,
            HostSurface::Taskbar
        );

        // Both present: MyFinder wins even though the taskbar is also usable.
        let both = HostAnchorInput {
            myfinder: Some(myfinder),
            taskbar: Some(taskbar),
            ..none
        };
        assert_eq!(both.surface(), HostSurface::MyFinder);
        let anchor = resolve_host_anchor(both);
        assert_eq!(anchor.surface, HostSurface::MyFinder);
        // The MyFinder slot is the top band, so the frame sits at the top.
        assert!(anchor.frame.y.abs() < 0.01, "{anchor:?}");

        // The priority order matches `HostSurface::prefer` exactly.
        assert_eq!(
            HostSurface::prefer(&[
                HostSurface::Standalone,
                HostSurface::Taskbar,
                HostSurface::MyFinder
            ]),
            both.surface()
        );
    }

    #[test]
    fn host_anchor_never_leaves_work_area() {
        // 100%, 125%, 150%, and 200% displays, with the matching bar thickness.
        let scales = [
            (1920.0, 1080.0, 48.0, 1.0),
            (2560.0, 1440.0, 60.0, 1.25),
            (2560.0, 1440.0, 72.0, 1.5),
            (3840.0, 2160.0, 96.0, 2.0),
        ];
        // A second monitor keeps the origin off zero, so an expression that
        // assumes 0 fails here.
        let origins = [(0.0, 0.0), (-1920.0, 0.0), (0.0, -1080.0)];

        for (w, h, thickness, scale) in scales {
            for (ox, oy) in origins {
                let work = Rect::new(ox, oy, w, h);
                for edge in [BarEdge::Top, BarEdge::Bottom, BarEdge::Left, BarEdge::Right] {
                    let (start, end) = if edge.is_horizontal() {
                        (ox, ox + w)
                    } else {
                        (oy, oy + h)
                    };
                    // Leave a realistic tray gap rather than the full span.
                    let slot = BarSlot::new(edge, start + w * 0.1, end - w * 0.1, thickness);

                    for surface in [HostSurface::MyFinder, HostSurface::Taskbar] {
                        let mut input = HostAnchorInput::new(work, scale, 340.0, 40.0);
                        if surface == HostSurface::MyFinder {
                            input.myfinder = Some(slot);
                        } else {
                            input.taskbar = Some(slot);
                        }
                        let anchor = resolve_host_anchor(input);
                        assert_eq!(anchor.surface, surface);
                        assert_inside(anchor.frame, work, "frame");
                        assert!(
                            anchor.frame.w > 0.0 && anchor.frame.h > 0.0,
                            "{scale}x {edge:?}: {anchor:?}"
                        );
                        assert!(
                            anchor.frame.w <= 340.0 * scale && anchor.frame.h <= 40.0 * scale,
                            "{scale}x {edge:?}: frame grew past its design size"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn host_anchor_clamps_a_notch_wider_than_its_bar() {
        // A 200% display with a bar thinner than the notch, plus a free slot
        // narrower than the notch: the frame must still be wholly on screen.
        let work = Rect::new(0.0, 0.0, 3840.0, 2160.0);
        let narrow = BarSlot::new(BarEdge::Bottom, 1000.0, 1040.0, 12.0);
        let anchor = resolve_host_anchor(HostAnchorInput {
            taskbar: Some(narrow),
            ..HostAnchorInput::new(work, 2.0, 340.0, 40.0)
        });
        assert_inside(anchor.frame, work, "frame");
    }

    #[test]
    fn fixture_layouts_anchor_inside_their_work_areas() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/host/host_layouts.json"))
                .expect("host_layouts.json parses");
        let cases = fixture["cases"].as_array().expect("cases array");
        assert_eq!(cases.len(), 12, "four scales times three surfaces");

        let mut seen = Vec::new();
        for case in cases {
            let input = anchor_input_from_json(case).expect("case parses");
            let expected = case["expect"]["surface"]
                .as_str()
                .expect("expected surface");
            let anchor = resolve_host_anchor(input);
            assert_eq!(anchor.surface.as_str(), expected, "{case:?}");
            assert_inside(anchor.frame, input.work_area, expected);
            seen.push(expected.to_string());
        }
        for expected in ["myfinder", "taskbar", "standalone"] {
            assert!(
                seen.iter().any(|name| name == expected),
                "fixture never covers {expected}"
            );
        }
    }
}
