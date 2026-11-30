//! Pure geometry for the notch. No OS calls, no clock reads, no I/O.
//!
//! All coordinates are physical pixels in screen space. `scale` converts the
//! logical design metrics (340x40 pill inside a 360x48 frame) to pixels.

use super::host::HostSurface;
use super::notch::{pill_radius, NotchMode};

pub use super::notch::ContentExtent;

pub const PILL_WIDTH: f32 = 340.0;
pub const PILL_HEIGHT: f32 = 40.0;
pub const FRAME_PAD_X: f32 = 10.0;
pub const FRAME_PAD_Y: f32 = 4.0;

/// Hover hysteresis may reach at most 32 px outside a painted surface.
pub const MAX_HOVER_SEAM_PX: f32 = 32.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Shrinks `self` until it sits fully inside `outer`. A rect larger than the
    /// work area is clipped to it rather than allowed to hang off an edge.
    pub fn clamp_within(&self, outer: &Rect) -> Rect {
        let w = self.w.min(outer.w.max(0.0));
        let h = self.h.min(outer.h.max(0.0));
        let x = self.x.max(outer.x).min(outer.right() - w);
        let y = self.y.max(outer.y).min(outer.bottom() - h);
        Rect { x, y, w, h }
    }

    /// Distance from `p` to the nearest point of the rect. Zero when inside.
    pub fn distance_to(&self, p: Point) -> f32 {
        let dx = (self.x - p.x).max(0.0).max(p.x - self.right());
        let dy = (self.y - p.y).max(0.0).max(p.y - self.bottom());
        (dx * dx + dy * dy).sqrt()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutInput {
    pub work_area: Rect,
    pub mode: NotchMode,
    pub content: ContentExtent,
    pub scale: f32,
    pub host: HostSurface,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RegionPlan {
    pub rects: Vec<Rect>,
    pub seam_px: f32,
}

impl RegionPlan {
    pub fn new(rects: Vec<Rect>) -> Self {
        Self {
            rects,
            seam_px: MAX_HOVER_SEAM_PX,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HitMap {
    painted: Vec<Rect>,
    seam_px: f32,
}

impl HitMap {
    pub fn new(painted: Vec<Rect>, seam_px: f32) -> Self {
        Self {
            painted,
            seam_px: seam_px.clamp(0.0, MAX_HOVER_SEAM_PX),
        }
    }

    pub fn from_regions(plan: RegionPlan) -> Self {
        Self::new(plan.rects, plan.seam_px)
    }

    pub fn painted(&self) -> &[Rect] {
        &self.painted
    }

    pub fn seam_px(&self) -> f32 {
        self.seam_px
    }

    /// Exact painted surface. Drives `HTCLIENT` versus `HTTRANSPARENT`.
    pub fn paints(&self, p: Point) -> bool {
        self.painted.iter().any(|rect| rect.contains(p))
    }

    /// Painted surface plus the hover seam. Drives hover hysteresis only; a
    /// click on the seam still follows [`HitMap::paints`].
    pub fn owns_hover(&self, p: Point) -> bool {
        self.paints(p) || self.distance_to_painted(p) <= self.seam_px
    }

    /// Distance to the nearest painted rect, or infinity with no painted rects.
    pub fn distance_to_painted(&self, p: Point) -> f32 {
        self.painted
            .iter()
            .map(|rect| rect.distance_to(p))
            .fold(f32::INFINITY, f32::min)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotchLayout {
    /// Window frame the HWND occupies.
    pub frame: Rect,
    /// Visible pill inside the frame.
    pub pill: Rect,
    pub radius: f32,
    pub hit: HitMap,
    pub regions: RegionPlan,
}

impl NotchLayout {
    pub fn solve(input: LayoutInput) -> Self {
        let scale = if input.scale.is_finite() {
            input.scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let work = input.work_area;
        let pad_x = FRAME_PAD_X * scale;
        let pad_y = FRAME_PAD_Y * scale;
        let pill_h_target = input.mode.pill_height(input.content) * scale;
        let pill_w_target = PILL_WIDTH * scale;

        let frame_w = (pill_w_target + 2.0 * pad_x).min(work.w.max(0.0));
        let frame_h = (pill_h_target + 2.0 * pad_y).min(work.h.max(0.0));
        let frame = Rect::new(
            work.x + (work.w - frame_w) * 0.5,
            work.y + input.host.top_gap(scale),
            frame_w,
            frame_h,
        )
        .clamp_within(&work);

        let pill_h = pill_h_target.min((frame.h - 2.0 * pad_y).max(0.0));
        let pill_w = pill_w_target.min(frame.w);
        let pill = Rect::new(
            frame.x + (frame.w - pill_w) * 0.5,
            frame.y + (frame.h - pill_h) * 0.5,
            pill_w,
            pill_h,
        )
        .clamp_within(&frame);

        let regions = RegionPlan::new(vec![pill]);
        let hit = HitMap::from_regions(regions.clone());
        Self {
            radius: pill_radius(pill.h, scale),
            hit,
            frame,
            pill,
            regions,
        }
    }

    /// The open drawer: the resting pill with `content` hanging directly below
    /// it, centred in the work area and clipped to it.
    ///
    /// The frame is exactly `content`, with no frame padding: GPUI sizes the
    /// window's logical surface from this rect, and the drawer body already
    /// carries its own inner padding. Padding here would paint a transparent
    /// band the operator would read as a broken drawer.
    pub fn solve_drawer(
        work_area: Rect,
        content: ContentExtent,
        scale: f32,
        host: HostSurface,
    ) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let work = work_area;
        let frame_w = (content.w * scale).min(work.w.max(0.0));
        let frame_h = (content.h * scale).min(work.h.max(0.0));
        let frame = Rect::new(
            work.x + (work.w - frame_w) * 0.5,
            work.y + host.top_gap(scale),
            frame_w,
            frame_h,
        )
        .clamp_within(&work);

        let pill_w = (PILL_WIDTH * scale).min(frame.w);
        let pill_h = (PILL_HEIGHT * scale).min(frame.h);
        let pill = Rect::new(frame.x + (frame.w - pill_w) * 0.5, frame.y, pill_w, pill_h)
            .clamp_within(&frame);
        let drawer = Rect::new(
            frame.x,
            pill.y + pill.h,
            frame.w,
            (frame.h - pill.h).max(0.0),
        )
        .clamp_within(&frame);

        let regions = RegionPlan::new(vec![pill, drawer]);
        let hit = HitMap::from_regions(regions.clone());
        Self {
            radius: pill_radius(pill.h, scale),
            hit,
            frame,
            pill,
            regions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work_area(w: f32, h: f32, taskbar: f32) -> Rect {
        Rect::new(0.0, 0.0, w, h - taskbar)
    }

    fn input(work: Rect, scale: f32) -> LayoutInput {
        LayoutInput {
            work_area: work,
            mode: NotchMode::Fixed,
            content: ContentExtent { w: 340.0, h: 40.0 },
            scale,
            host: HostSurface::MyFinder,
        }
    }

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
    fn layout_solve_stays_in_work_area() {
        // A 48 px taskbar at 100% becomes 60, 72, and 96 px at 125/150/200%.
        let cases = [
            (1920.0, 1080.0, 48.0, 1.0),
            (2560.0, 1440.0, 60.0, 1.25),
            (2560.0, 1440.0, 72.0, 1.5),
            (3840.0, 2160.0, 96.0, 2.0),
        ];
        for (w, h, taskbar, scale) in cases {
            let work = work_area(w, h, taskbar);
            for mode in [NotchMode::Fixed, NotchMode::Smart, NotchMode::Peek] {
                for host in [
                    HostSurface::MyFinder,
                    HostSurface::Taskbar,
                    HostSurface::Standalone,
                ] {
                    let mut layout_input = input(work, scale);
                    layout_input.mode = mode;
                    layout_input.host = host;
                    let layout = NotchLayout::solve(layout_input);
                    assert_inside(layout.frame, work, "frame");
                    assert_inside(layout.pill, layout.frame, "pill");
                    assert!(layout.pill.w > 0.0 && layout.pill.h > 0.0, "{layout:?}");
                    assert!(layout.radius > 0.0, "{layout:?}");
                    assert!(layout.hit.paints(Point::new(
                        layout.pill.x + layout.pill.w * 0.5,
                        layout.pill.y + layout.pill.h * 0.5
                    )));
                }
            }
        }
    }

    #[test]
    fn drawer_layout_covers_the_pill_and_the_body_inside_the_work_area() {
        let work = work_area(1920.0, 1080.0, 48.0);
        let content = ContentExtent { w: 460.0, h: 520.0 };
        let layout = NotchLayout::solve_drawer(work, content, 1.0, HostSurface::MyFinder);

        assert_inside(layout.frame, work, "drawer frame");
        assert_inside(layout.pill, layout.frame, "drawer pill");
        assert_eq!(layout.frame.w, content.w);
        assert_eq!(layout.frame.h, content.h);

        // Both surfaces take clicks; nothing outside the frame does.
        assert!(layout.hit.paints(Point::new(
            layout.pill.x + layout.pill.w * 0.5,
            layout.pill.y + layout.pill.h * 0.5
        )));
        let body = &layout.regions.rects[1];
        assert!(layout
            .hit
            .paints(Point::new(body.x + body.w * 0.5, body.y + body.h * 0.5)));
        assert!(!layout.hit.paints(Point::new(
            layout.frame.x - 1.0,
            layout.frame.y + layout.frame.h * 0.5
        )));
    }

    #[test]
    fn drawer_layout_scales_and_shrinks_into_a_short_work_area() {
        let work = Rect::new(0.0, 0.0, 400.0, 200.0);
        let content = ContentExtent { w: 460.0, h: 520.0 };
        let layout = NotchLayout::solve_drawer(work, content, 2.0, HostSurface::Taskbar);
        assert_inside(layout.frame, work, "frame");
        assert_inside(layout.pill, layout.frame, "pill");
        let body = &layout.regions.rects[1];
        assert_inside(*body, layout.frame, "drawer body");

        let full = NotchLayout::solve_drawer(
            work_area(2560.0, 1440.0, 60.0),
            content,
            1.25,
            HostSurface::MyFinder,
        );
        assert_eq!(full.frame.w, content.w * 1.25);
        assert_eq!(full.frame.h, content.h * 1.25);
    }

    #[test]
    fn layout_solve_shrinks_into_a_tiny_work_area() {
        let work = Rect::new(0.0, 0.0, 120.0, 20.0);
        let layout = NotchLayout::solve(input(work, 2.0));
        assert_inside(layout.frame, work, "frame");
        assert_inside(layout.pill, layout.frame, "pill");
    }

    #[test]
    fn hit_map_paints_and_hover_disagree_only_in_seam() {
        let painted = Rect::new(100.0, 100.0, 200.0, 40.0);
        let hit = HitMap::new(vec![painted], 32.0);

        // Every painted pixel paints; paints never returns true outside.
        for offset in [0.5_f32, 10.0, 39.5] {
            assert!(hit.paints(Point::new(100.0 + offset, 120.0)));
            assert!(hit.owns_hover(Point::new(100.0 + offset, 120.0)));
        }
        assert!(!hit.paints(Point::new(50.0, 120.0)));
        assert!(!hit.paints(Point::new(100.0, 90.0)));

        // Hover seam: true up to 32 px out, false beyond.
        assert!(hit.owns_hover(Point::new(90.0, 120.0)));
        assert!(hit.owns_hover(Point::new(100.0, 100.0 - 32.0)));
        assert!(!hit.owns_hover(Point::new(100.0, 100.0 - 32.5)));

        // Disagreement is exactly the seam band: any hover-only point is within
        // 32 px of a painted pixel, and any paint-only point does not exist.
        for x in (0..400).step_by(3) {
            for y in (0..300).step_by(3) {
                let p = Point::new(x as f32 + 0.5, y as f32 + 0.5);
                let paints = hit.paints(p);
                let hovers = hit.owns_hover(p);
                if hovers && !paints {
                    assert!(hit.distance_to_painted(p) <= 32.0, "seam leak at {p:?}");
                }
                if paints {
                    assert!(hovers, "painted pixels must own hover: {p:?}");
                }
            }
        }
        assert_eq!(hit.seam_px(), 32.0);
    }

    #[test]
    fn hit_map_clamps_oversized_seam() {
        let hit = HitMap::new(vec![Rect::new(0.0, 0.0, 10.0, 10.0)], 400.0);
        assert_eq!(hit.seam_px(), MAX_HOVER_SEAM_PX);
    }

    #[test]
    fn rect_clamp_within_never_leaves_the_outer_rect() {
        let outer = Rect::new(10.0, 20.0, 100.0, 50.0);
        let huge = Rect::new(-50.0, -50.0, 900.0, 900.0).clamp_within(&outer);
        assert_inside(huge, outer, "huge");
        assert_eq!(huge.w, 100.0);
        assert_eq!(huge.h, 50.0);
    }
}
