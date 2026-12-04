//! Screen geometry shared by the model, the platform layer, and the views.
//!
//! All coordinates are physical pixels in screen space. `scale` (owned by the
//! caller) converts logical design metrics to pixels. Nothing here touches the
//! OS, a clock, or a file.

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

    /// Shrinks `self` until it sits fully inside `outer`. A rect larger than
    /// the outer one is clipped to it rather than allowed to hang off an edge.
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

    /// The screen-space rect as a physical-pixel box, rounded outwards so a
    /// fractional edge never clips a painted pixel.
    pub fn to_box(&self) -> crate::model::taskbar::TaskbarBox {
        crate::model::taskbar::TaskbarBox::new(
            self.x.floor() as i32,
            self.y.floor() as i32,
            (self.right().ceil() - self.x.floor()) as i32,
            (self.bottom().ceil() - self.y.floor()) as i32,
        )
    }
}

/// Hover hysteresis may reach at most 32 px outside a painted surface.
pub const MAX_HOVER_SEAM_PX: f32 = 32.0;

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

/// What the window treats as its own surface. Clicks outside it fall through
/// to whatever is behind; hover keeps a small seam so a pointer crossing a
/// gap does not dismiss a card.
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
            "{label}: {inner:?} escapes {outer:?}"
        );
    }

    #[test]
    fn hit_map_paints_and_hover_disagree_only_in_the_seam() {
        let painted = Rect::new(100.0, 100.0, 200.0, 40.0);
        let hit = HitMap::new(vec![painted], 32.0);

        for offset in [0.5_f32, 10.0, 39.5] {
            assert!(hit.paints(Point::new(100.0 + offset, 120.0)));
            assert!(hit.owns_hover(Point::new(100.0 + offset, 120.0)));
        }
        assert!(!hit.paints(Point::new(50.0, 120.0)));
        assert!(!hit.paints(Point::new(100.0, 90.0)));

        assert!(hit.owns_hover(Point::new(90.0, 120.0)));
        assert!(hit.owns_hover(Point::new(100.0, 100.0 - 32.0)));
        assert!(!hit.owns_hover(Point::new(100.0, 100.0 - 32.5)));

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
    fn hit_map_clamps_an_oversized_seam() {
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

    #[test]
    fn a_rect_converts_to_a_whole_pixel_box() {
        let root = Rect::new(608.25, 4.5, 340.0, 40.0);
        assert_eq!(
            root.to_box(),
            crate::model::taskbar::TaskbarBox::new(608, 4, 341, 41)
        );
    }
}
