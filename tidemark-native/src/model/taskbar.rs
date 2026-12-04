//! Pure layout helpers for the taskbar pill. The host observer names the
//! edge and the free slot in physical pixels; these helpers turn that payload
//! into geometry.
//!
//! Ported verbatim from the shipping app's `tidemark/src/taskbar.ts`, with whole
//! pixels instead of CSS numbers: every box here is already rounded, so the
//! caller can hand it straight to a window region. Nothing here may touch
//! GPUI, Win32, or I/O; `layer_purity` enforces that.

/// The screen edge the primary bar is docked to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarEdge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl TaskbarEdge {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskbarEdge::Bottom => "bottom",
            TaskbarEdge::Top => "top",
            TaskbarEdge::Left => "left",
            TaskbarEdge::Right => "right",
        }
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, TaskbarEdge::Bottom | TaskbarEdge::Top)
    }
}

/// A box in whole physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskbarBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl TaskbarBox {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// Minimum target for one stacked mark or control.
pub const TASKBAR_ROW_HEIGHT: f32 = 44.0;
/// The "+N more agents" row, and the single-dot fallback.
pub const TASKBAR_MORE_HEIGHT: f32 = 28.0;
/// The compact expand control a vertical strip reserves at its end.
pub const TASKBAR_CTL_HEIGHT: f32 = 22.0;

/// The direction popups open away from the bar's edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupSide {
    Up,
    Down,
    Left,
    Right,
}

/// The direction popups open away from the bar's edge.
pub fn popup_side(edge: TaskbarEdge) -> PopupSide {
    match edge {
        TaskbarEdge::Bottom => PopupSide::Up,
        TaskbarEdge::Top => PopupSide::Down,
        TaskbarEdge::Left => PopupSide::Right,
        TaskbarEdge::Right => PopupSide::Left,
    }
}

/// Horizontal edges lay the marks in a row; vertical edges stack them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

/// Where content sits inside its slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Center,
    Start,
}

impl Alignment {
    pub fn is_start(self) -> bool {
        self == Alignment::Start
    }
}

/// The anchored pill inside the slot, plus how its popups open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StripLayout {
    pub anchor: TaskbarBox,
    pub orientation: Orientation,
    pub popup: PopupSide,
}

/// Places the pill inside the bar's slot. Horizontal edges fill the slot's
/// height and lay the pill along its long axis; vertical edges wrap it in the
/// slot's thickness. Content larger than the slot clamps inside it, so the
/// pill never paints over the tray or the Start button.
pub fn strip_layout(
    edge: TaskbarEdge,
    slot: TaskbarBox,
    content: (f32, f32),
    align: Alignment,
) -> StripLayout {
    let popup = popup_side(edge);
    if edge.is_horizontal() {
        let w = content.0.max(0.0).min(slot.w as f32);
        let x = if align.is_start() {
            slot.x as f32
        } else {
            slot.x as f32 + (slot.w as f32 - w) / 2.0
        };
        return StripLayout {
            anchor: TaskbarBox::new(round_px(x), slot.y, round_px(w), slot.h),
            orientation: Orientation::Horizontal,
            popup,
        };
    }
    let h = content.1.max(0.0).min(slot.h as f32);
    let y = if align.is_start() {
        slot.y as f32
    } else {
        slot.y as f32 + (slot.h as f32 - h) / 2.0
    };
    StripLayout {
        anchor: TaskbarBox::new(slot.x, round_px(y), slot.w, round_px(h)),
        orientation: Orientation::Vertical,
        popup,
    }
}

/// JS `Math.round`: halves go up, so the shipping layout and this one agree
/// on every fractional slot the shell reports at 125% and 150%.
fn round_px(value: f32) -> i32 {
    (value + 0.5).floor() as i32
}

/// Which collapsed shape a vertical strip shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackStage {
    /// Every agent gets a row.
    Rows,
    /// Rows plus one "+N" row.
    Count,
    /// The slot is too short for even one row and its counter.
    Dot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackFit {
    pub stage: StackStage,
    /// Agents drawn as stacked rows, in snapshot order.
    pub shown: usize,
    /// Agents folded into the "+N" row.
    pub hidden: usize,
}

/// How many 44 px rows fit `room` pixels of slot height. The remainder folds
/// into one "+N" row; a slot too short for a row plus that row shows a single
/// dot instead, so a crowded strip never overflows its slot.
pub fn fit_taskbar_stack(count: usize, room: f32) -> StackFit {
    if count == 0 {
        return StackFit {
            stage: StackStage::Rows,
            shown: 0,
            hidden: 0,
        };
    }
    let rows = (room / TASKBAR_ROW_HEIGHT).floor().max(0.0) as usize;
    if rows >= count {
        return StackFit {
            stage: StackStage::Rows,
            shown: count,
            hidden: 0,
        };
    }
    let with_more = ((room - TASKBAR_MORE_HEIGHT) / TASKBAR_ROW_HEIGHT)
        .floor()
        .max(0.0) as usize;
    if with_more >= 1 {
        return StackFit {
            stage: StackStage::Count,
            shown: with_more,
            hidden: count - with_more,
        };
    }
    StackFit {
        stage: StackStage::Dot,
        shown: 0,
        hidden: count,
    }
}

/// `rect` clamped inside `bounds`, whole pixels, or `None` when nothing of it
/// remains. Any side may cross a bound.
pub fn clamp_to_box(rect: TaskbarBox, bounds: TaskbarBox) -> Option<TaskbarBox> {
    let x = rect.x.max(bounds.x);
    let y = rect.y.max(bounds.y);
    let right = rect.right().min(bounds.right());
    let bottom = rect.bottom().min(bounds.bottom());
    (right > x && bottom > y).then(|| TaskbarBox::new(x, y, right - x, bottom - y))
}

/// How the pointer is currently related to the pill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Interaction {
    Active,
    Grace,
    #[default]
    None,
}

/// Fullscreen or auto-hide bars hide the pill while idle. An active or grace
/// interaction keeps it on screen, and so does the quota pin.
pub fn taskbar_idle_hidden(
    fullscreen: bool,
    auto_hide: bool,
    interaction: Interaction,
    pinned: bool,
) -> bool {
    if pinned {
        return false;
    }
    if interaction != Interaction::None {
        return false;
    }
    fullscreen || auto_hide
}

/// One observation of the primary bar, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskbarHostSnapshot {
    pub edge: TaskbarEdge,
    /// The bar's whole rectangle.
    pub bar_rect: TaskbarBox,
    /// The free span the pill may occupy, or `None` while the Start menu is
    /// open or the bar hides its buttons.
    pub slot: Option<TaskbarBox>,
    /// The primary monitor's full rectangle, in physical pixels. The popover
    /// clamps inside it on every edge, so negative origins and high DPI never
    /// push the card off screen.
    pub monitor: TaskbarBox,
    pub scale: f32,
    pub auto_hide: bool,
    /// True when the bar draws its dark material, so the pill picks light ink.
    pub dark_taskbar: bool,
    pub fullscreen: bool,
}

impl Default for TaskbarHostSnapshot {
    fn default() -> Self {
        Self {
            edge: TaskbarEdge::Bottom,
            bar_rect: TaskbarBox::default(),
            slot: None,
            monitor: TaskbarBox::default(),
            scale: 1.0,
            auto_hide: false,
            dark_taskbar: false,
            fullscreen: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_edge_opens_its_popups_away_from_itself() {
        assert_eq!(popup_side(TaskbarEdge::Bottom), PopupSide::Up);
        assert_eq!(popup_side(TaskbarEdge::Top), PopupSide::Down);
        assert_eq!(popup_side(TaskbarEdge::Left), PopupSide::Right);
        assert_eq!(popup_side(TaskbarEdge::Right), PopupSide::Left);
    }

    #[test]
    fn a_bottom_edge_centers_the_pill_inside_the_slot() {
        let slot = TaskbarBox::new(560, 1032, 800, 48);
        let laid = strip_layout(TaskbarEdge::Bottom, slot, (300.0, 48.0), Alignment::Center);
        assert_eq!(laid.orientation, Orientation::Horizontal);
        assert_eq!(laid.popup, PopupSide::Up);
        assert_eq!(laid.anchor, TaskbarBox::new(810, 1032, 300, 48));
    }

    #[test]
    fn a_start_aligned_slot_keeps_the_pill_at_its_left_edge() {
        let slot = TaskbarBox::new(560, 1032, 800, 48);
        let laid = strip_layout(TaskbarEdge::Top, slot, (300.0, 48.0), Alignment::Start);
        assert_eq!(laid.popup, PopupSide::Down);
        assert_eq!(laid.anchor.x, slot.x);
        assert_eq!(laid.anchor.w, 300);
    }

    #[test]
    fn left_and_right_edges_stack_vertically_and_open_sideways() {
        let left = strip_layout(
            TaskbarEdge::Left,
            TaskbarBox::new(0, 200, 48, 400),
            (48.0, 176.0),
            Alignment::Center,
        );
        assert_eq!(left.orientation, Orientation::Vertical);
        assert_eq!(left.popup, PopupSide::Right);
        assert_eq!(left.anchor, TaskbarBox::new(0, 312, 48, 176));

        let right = strip_layout(
            TaskbarEdge::Right,
            TaskbarBox::new(1872, 200, 48, 400),
            (48.0, 176.0),
            Alignment::Center,
        );
        assert_eq!(right.popup, PopupSide::Left);
        assert_eq!(right.anchor, TaskbarBox::new(1872, 312, 48, 176));
    }

    #[test]
    fn content_larger_than_the_slot_clamps_inside_it() {
        let laid = strip_layout(
            TaskbarEdge::Bottom,
            TaskbarBox::new(101, 1000, 320, 48),
            (900.0, 60.0),
            Alignment::Center,
        );
        assert_eq!(laid.anchor, TaskbarBox::new(101, 1000, 320, 48));

        let stacked = strip_layout(
            TaskbarEdge::Left,
            TaskbarBox::new(0, 101, 48, 220),
            (48.0, 400.0),
            Alignment::Center,
        );
        assert_eq!(stacked.anchor, TaskbarBox::new(0, 101, 48, 220));
    }

    #[test]
    fn fractional_slots_round_like_the_shipping_layout() {
        let laid = strip_layout(
            TaskbarEdge::Bottom,
            TaskbarBox::new(100, 1000, 320, 48),
            (301.0, 47.6),
            Alignment::Center,
        );
        // (320 - 301) / 2 = 9.5, and half pixels round up.
        assert_eq!(laid.anchor, TaskbarBox::new(110, 1000, 301, 48));
    }

    #[test]
    fn room_for_every_row_keeps_all_agents() {
        let fit = fit_taskbar_stack(3, 3.0 * TASKBAR_ROW_HEIGHT);
        assert_eq!(
            fit,
            StackFit {
                stage: StackStage::Rows,
                shown: 3,
                hidden: 0
            }
        );
    }

    #[test]
    fn short_room_truncates_into_one_plus_n_row() {
        let fit = fit_taskbar_stack(3, 2.0 * TASKBAR_ROW_HEIGHT + TASKBAR_MORE_HEIGHT);
        assert_eq!(
            fit,
            StackFit {
                stage: StackStage::Count,
                shown: 2,
                hidden: 1
            }
        );
    }

    #[test]
    fn room_without_space_for_a_row_plus_its_counter_falls_back_to_the_dot() {
        let fit = fit_taskbar_stack(2, TASKBAR_ROW_HEIGHT);
        assert_eq!(fit.stage, StackStage::Dot);
        assert_eq!(fit.hidden, 2);
        assert_eq!(fit_taskbar_stack(1, 0.0).stage, StackStage::Dot);
    }

    #[test]
    fn no_agents_or_an_exact_fit_never_invents_hidden_rows() {
        assert_eq!(
            fit_taskbar_stack(0, 500.0),
            StackFit {
                stage: StackStage::Rows,
                shown: 0,
                hidden: 0
            }
        );
        assert_eq!(
            fit_taskbar_stack(1, TASKBAR_ROW_HEIGHT),
            StackFit {
                stage: StackStage::Rows,
                shown: 1,
                hidden: 0
            }
        );
    }

    #[test]
    fn clamp_keeps_every_side_that_crosses_the_bounds() {
        let bounds = TaskbarBox::new(0, 0, 1920, 1080);
        assert_eq!(
            clamp_to_box(TaskbarBox::new(-20, 1040, 100, 80), bounds),
            Some(TaskbarBox::new(0, 1040, 80, 40))
        );
        assert_eq!(
            clamp_to_box(TaskbarBox::new(1880, -10, 100, 60), bounds),
            Some(TaskbarBox::new(1880, 0, 40, 50))
        );
    }

    #[test]
    fn a_rect_outside_the_bounds_disappears() {
        let bounds = TaskbarBox::new(0, 0, 1920, 1080);
        assert_eq!(clamp_to_box(TaskbarBox::new(2000, 0, 50, 50), bounds), None);
    }

    #[test]
    fn a_slot_partly_off_monitor_keeps_only_its_painted_part() {
        let bounds = TaskbarBox::new(0, 0, 1920, 1080);
        assert_eq!(
            clamp_to_box(TaskbarBox::new(1900, 1032, 48, 60), bounds),
            Some(TaskbarBox::new(1900, 1032, 20, 48))
        );
    }

    #[test]
    fn fullscreen_or_auto_hide_hides_an_idle_pill() {
        assert!(taskbar_idle_hidden(true, false, Interaction::None, false));
        assert!(taskbar_idle_hidden(false, true, Interaction::None, false));
        assert!(!taskbar_idle_hidden(false, false, Interaction::None, false));
    }

    #[test]
    fn active_or_grace_interaction_keeps_the_pill_reachable() {
        assert!(!taskbar_idle_hidden(
            true,
            false,
            Interaction::Active,
            false
        ));
        assert!(!taskbar_idle_hidden(false, true, Interaction::Grace, false));
    }

    #[test]
    fn the_quota_pin_overrides_both_hide_rules() {
        assert!(!taskbar_idle_hidden(true, true, Interaction::None, true));
    }

    #[test]
    fn every_edge_reports_a_known_name() {
        let names: Vec<&str> = [
            TaskbarEdge::Bottom,
            TaskbarEdge::Top,
            TaskbarEdge::Left,
            TaskbarEdge::Right,
        ]
        .into_iter()
        .map(TaskbarEdge::as_str)
        .collect();
        assert_eq!(names, vec!["bottom", "top", "left", "right"]);
    }
}
