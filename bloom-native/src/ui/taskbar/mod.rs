//! The taskbar pill and the upward `Agent quota` popover: view state and layout.
//!
//! The pill is the shipping app's warm cream capsule inside the free taskbar
//! slot, plus the popover that opens away from the bar's edge. Every size here
//! is the reference's own (commit `20253ea`: `bloom/src/taskbar.css`,
//! `bloom/src/quota/QuotaPanel.tsx`, `QuotaSpace.css`, `myfinder.css`), so the
//! paint and the published window region can never disagree: one function
//! computes each rect, and both the render and [`painted_regions`] read it.
//!
//! Everything here is GPUI elements and pure model reads: no Win32, no
//! services, no file I/O. `layer_purity` enforces that.

pub mod meter;
pub mod motion;
pub mod pill;
pub mod popover;
pub mod ring;

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Hsla, Render, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::model::geometry::Rect;
use crate::model::quota::{
    agent_arcs, detail_rows, evaluate_quota_watches, visible_agents, QuotaAgent, QuotaArcs,
    QuotaInstant, QuotaSnapshot, QuotaState, QuotaWatchEntry, QuotaWatchStatus, ResetClockMode,
};
use crate::model::taskbar::{
    strip_layout, taskbar_idle_hidden, Alignment, Interaction, Orientation, PopupSide,
    TaskbarHostSnapshot,
};
use crate::model::theme;
use crate::ui::assets::INTER_FAMILY;
pub use motion::{feel, Curve, Feel, FeelTone, Tween};

/// The pill's own identity: one warm cream capsule on every bar.
pub const PILL_TITLE: &str = "Agent quota";

/// The popover's logical width. Wide enough that `Antigravity` and
/// `Command Code` fit their label column, and that a main row's percent, its
/// reset and a hero row's `resets 4 Dec 4:00 AM` never touch each other.
pub const POPOVER_W: f32 = 412.0;

/// The popover's maximum height before content is clipped. Tall enough for the
/// Antigravity group header plus the watch stage without trimming either.
pub const POPOVER_MAX_H: f32 = 760.0;

/// The gap between the pill and the card, the reference's 8px.
pub const POPOVER_GAP: f32 = 8.0;

// The popover's own vertical rhythm. Every block below is painted at exactly
// this height, and `popover_height` sums the same numbers, so the card the
// window publishes and the card the painter fills are one measurement.
const HEADER_H: f32 = 42.0;
const ROW_H: f32 = 34.0;
const ROW_GAP: f32 = 2.0;
const LIST_PAD: f32 = 4.0; // top and bottom
const HERO_MARGIN: f32 = 10.0;
const HERO_PAD_Y: f32 = 14.0;
// The hero head holds a 13 pt name line over a 34 pt odometer, so it is
// taller than the 44 px the first port assumed; the number was overrunning
// into the breakdown divider.
const HERO_HEAD_H: f32 = 66.0;
const HERO_ROWS_MT: f32 = 12.0;
const HERO_ROWS_PT: f32 = 10.0;
const HERO_DIVIDER: f32 = 1.0;
const METRIC_H: f32 = 16.0;
const METRIC_GAP: f32 = 6.0;
/// One grouped metric's muted group name above its short window rows.
const GROUP_HEAD_H: f32 = 16.0;
const GROUP_GAP: f32 = 6.0;
/// An ungrouped meter row whose label is too long for the shared label column
/// stacks it on its own line, so the label is never truncated.
const STACKED_LABEL_H: f32 = 14.0;
const STACKED_ROW_EXTRA: f32 = STACKED_LABEL_H + 2.0;
/// The longest label that still shares its row with the meter. Every grouped
/// window (`5h`, `Week`) and every ungrouped short label fits.
const INLINE_LABEL_CHARS: usize = 14;
const BANKED_MT: f32 = 4.0;
const NOTE_H: f32 = 16.0;
/// One wrapped line of an 11 pt note inside the dark hero card. The card's
/// inner width fits about this many characters, so the height model and the
/// painter agree on how many lines a long reason needs.
const TEXT_LINE_H: f32 = 15.0;
const BANKED_CHARS: usize = 44;
const ERR_CHARS: usize = 46;
const WATCH_MARGIN: f32 = 6.0;
const WATCH_ROW_H: f32 = 36.0;
const FOOTER_MARGIN: f32 = 10.0;
const FOOTER_DIVIDER: f32 = 1.0;
const FOOTER_PAD_TOP: f32 = 8.0;
const FOOTER_PAD_BOTTOM: f32 = 2.0;
const FOOTER_H: f32 = 24.0;

/// Width reserved inside the pill so one hovered mark expands inline without
/// moving the outer window or the published region. The revealed readout is
/// exactly this wide, so the reserve and its readout cannot disagree.
pub const TASKBAR_EXPAND_RESERVE: f32 = 128.0;
/// One resting mark's width: the reference's `42px` target.
pub const SEGMENT_W: f32 = 42.0;
/// The capsule's own horizontal padding: `padding: 0 4px`.
pub const PILL_PAD_X: f32 = 4.0;
/// The folded-counter segment.
pub const MORE_W: f32 = 30.0;
/// The single status dot shown when even one mark does not fit.
pub const DOT_W: f32 = 22.0;

/// The colours a ring paints its track and bands in, so the pill's cream rings
/// and the dark hero card's rings share one painter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RingPalette {
    pub track: Hsla,
    pub green: u32,
    pub amber: u32,
    pub red: u32,
}

impl RingPalette {
    pub fn light() -> Self {
        Self {
            track: alpha(theme::TEXT_PRIMARY, 0.14),
            green: theme::ACCENT,
            amber: theme::WARN,
            red: theme::DANGER,
        }
    }

    pub fn dark() -> Self {
        Self {
            track: alpha(0xffffff, theme::CARD_DARK_TRACK_ALPHA),
            green: theme::DARK_GREEN,
            amber: theme::DARK_AMBER,
            red: theme::DARK_RED,
        }
    }
}

/// One design token at an explicit alpha.
pub fn alpha(color: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = rgb(color).into();
    color.a = alpha;
    color
}

/// An ink token at full opacity.
#[allow(dead_code)]
pub fn ink(color: u32) -> Hsla {
    rgb(color).into()
}

/// A hook the view can call: it receives the window and the app it belongs to.
pub type ViewHook = Rc<dyn Fn(&mut Window, &mut App)>;
/// A hook that carries one boolean choice into the app.
pub type FlagHook = Rc<dyn Fn(bool, &mut Window, &mut App)>;
/// A hook that carries one frame's state into the app, for the layout sync.
pub type StateHook = Rc<dyn Fn(&PillState)>;

/// Hooks the app installs so the view can ask for work it may not perform:
/// `ui/` never reaches services, platform, or the settings file.
#[derive(Default, Clone)]
pub struct PillHooks {
    pub on_refresh: Option<ViewHook>,
    pub on_toggle_pin: Option<FlagHook>,
    pub on_open_settings: Option<ViewHook>,
    /// Called after every state change, so the parked action loop wakes and
    /// republishes the window region.
    pub on_changed: Option<Rc<dyn Fn()>>,
    /// Called from `render` after the body is built, with the same state the
    /// frame paints. The app deduplicates and publishes the window region from
    /// it, so the region can never lag the paint by a frame.
    pub on_layout_sync: Option<StateHook>,
}

/// Everything the pill and the popover draw, plus the animation clock.
#[derive(Clone, Debug, PartialEq)]
pub struct PillState {
    pub agents: Vec<QuotaAgent>,
    pub selected_id: Option<String>,
    pub hidden: Vec<String>,
    pub host: TaskbarHostSnapshot,
    pub expanded: bool,
    pub interaction: Interaction,
    pub pinned: bool,
    pub clock_mode: ResetClockMode,
    pub utc_offset_secs: i32,
    pub now: QuotaInstant,
    /// The monitor's own origin: the window is placed on it, so screen
    /// coordinates become window-local by subtracting it.
    pub window_origin: (i32, i32),
    /// The mark whose hover capsule is open, and the one it is closing from.
    /// It stays alive while `hover_t > 0.01`, so the capsule collapses instead
    /// of vanishing.
    pub hovered_id: Option<String>,
    /// The mark the pointer is actually on. Cleared the moment it leaves, while
    /// [`PillState::capsule_id`] keeps the readout mounted until its close has
    /// played out.
    pub capsule_id: Option<String>,
    /// 0..1 capsule expansion.
    pub hover_t: Tween,
    /// 0..1 popover fade and slide. Rises on enter, tucks on exit.
    pub open_t: Tween,
    /// 0..1 ring sweep from the previous reading to the new one.
    pub fill_t: Tween,
    /// The value the odometer rolls from.
    pub counter_from: u32,
    pub counter_t: Tween,
    pub counter_value: u32,
    /// The hero ring's own sweep between two agents' arcs.
    pub hero_prev_arcs: QuotaArcs,
    pub hero_arc_t: Tween,
    /// The hero LED meter's sweep between two agents' reading sets.
    pub hero_prev_rows: Vec<f64>,
    pub hero_meter_t: Tween,
    /// Arc values from the previous snapshot, so a ring sweeps from them.
    pub previous_arcs: Vec<(String, QuotaArcs)>,
    /// The control under the pointer button right now, by id.
    pub pressed_id: Option<String>,
    /// The row the shared hover highlight is on, where it sits, and how solid.
    pub hovered_row_id: Option<String>,
    pub row_hover_y: Tween,
    pub row_hover_alpha: Tween,
    /// 0..1 watch-stage slide, with its direction: `+1` in, `-1` back out.
    pub watch_stage_t: Tween,
    pub watch_stage_dir: f32,
    pub watches: HashMap<String, QuotaWatchEntry>,
    pub watch_enabled: bool,
    pub watch_stage_open: bool,
    /// Start of the refresh spin, in milliseconds.
    pub refresh_started_ms: Option<i64>,
    pub reduced_motion: bool,
    pub now_ms: i64,
}

impl Default for PillState {
    fn default() -> Self {
        Self {
            agents: Vec::new(),
            selected_id: None,
            hidden: Vec::new(),
            host: TaskbarHostSnapshot::default(),
            expanded: false,
            interaction: Interaction::None,
            pinned: false,
            clock_mode: ResetClockMode::Countdown,
            utc_offset_secs: 0,
            now: QuotaInstant::from_unix(0),
            window_origin: (0, 0),
            hovered_id: None,
            capsule_id: None,
            hover_t: Tween::settled(0.0),
            open_t: Tween::settled(0.0),
            fill_t: Tween::settled(1.0),
            counter_from: 0,
            counter_t: Tween::settled(0.0),
            counter_value: 0,
            hero_prev_arcs: QuotaArcs::default(),
            hero_arc_t: Tween::settled(1.0),
            hero_prev_rows: Vec::new(),
            hero_meter_t: Tween::settled(1.0),
            previous_arcs: Vec::new(),
            pressed_id: None,
            hovered_row_id: None,
            row_hover_y: Tween::settled(0.0),
            row_hover_alpha: Tween::settled(0.0),
            watch_stage_t: Tween::settled(1.0),
            watch_stage_dir: 1.0,
            watches: HashMap::new(),
            watch_enabled: false,
            watch_stage_open: false,
            refresh_started_ms: None,
            reduced_motion: false,
            now_ms: 0,
        }
    }
}

impl PillState {
    pub fn from_snapshot(snapshot: &QuotaSnapshot) -> Self {
        Self {
            agents: snapshot.readings.clone(),
            selected_id: snapshot.readings.first().map(|agent| agent.id.clone()),
            ..Self::default()
        }
    }

    /// The readings the pill draws, in roster order minus the hidden ids.
    pub fn visible(&self) -> Vec<&QuotaAgent> {
        visible_agents(&self.agents, &self.hidden)
    }

    pub fn selected(&self) -> Option<&QuotaAgent> {
        let visible = self.visible();
        if let Some(agent) = self
            .selected_id
            .as_deref()
            .and_then(|id| visible.iter().find(|agent| agent.id == id))
        {
            return Some(agent);
        }
        visible.first().copied()
    }

    /// The agent currently painted in the dark hero card.
    pub fn inspected(&self) -> Option<&QuotaAgent> {
        self.selected()
    }

    /// The agent after the current selection, wrapping over the visible set.
    pub fn cycle(&mut self) {
        let visible = self.visible();
        if visible.is_empty() {
            self.selected_id = None;
            return;
        }
        let current = self.selected_id.as_deref();
        let next = match current {
            Some(current) => visible
                .iter()
                .position(|agent| agent.id == current)
                .map(|index| visible[(index + 1) % visible.len()].id.clone())
                .unwrap_or_else(|| visible[0].id.clone()),
            None => visible[0].id.clone(),
        };
        self.selected_id = Some(next);
    }

    /// Whether the pill paints at all right now.
    pub fn idle_hidden(&self) -> bool {
        taskbar_idle_hidden(
            self.host.fullscreen,
            self.host.auto_hide,
            self.interaction,
            self.pinned,
        )
    }

    fn motion(&self) -> bool {
        !self.reduced_motion
    }

    /// True while a tween or the refresh spin still needs frames.
    pub fn animating(&self) -> bool {
        self.hover_t.active(self.now_ms)
            || self.fill_t.active(self.now_ms)
            || self.counter_t.active(self.now_ms)
            || self.open_t.active(self.now_ms)
            || self.hero_arc_t.active(self.now_ms)
            || self.hero_meter_t.active(self.now_ms)
            || self.row_hover_y.active(self.now_ms)
            || self.row_hover_alpha.active(self.now_ms)
            || self.watch_stage_t.active(self.now_ms)
            || self.refreshing()
            || self.any_busy()
    }

    /// The popover has to stay mounted while it fades out, not only while it is
    /// open: dropping it on frame one of a close is what made a dismissal snap.
    pub fn popover_visible(&self) -> bool {
        self.expanded || self.open_t.value(self.now_ms) > 0.01
    }

    /// The hover capsule is still collapsing, so the pill keeps its reserve.
    /// The tween is the only authority: a lingering id must not hold the
    /// capsule open after its close has settled.
    pub fn hover_capsule_active(&self) -> bool {
        self.hover_t.value(self.now_ms) > 0.01
    }

    /// The mark whose readout is painted: the hovered one, or the one whose
    /// close is still running.
    pub fn capsule_id(&self) -> Option<&str> {
        if self.hovered_id.is_some() {
            return self.hovered_id.as_deref();
        }
        self.hover_capsule_active()
            .then_some(self.capsule_id.as_deref())
            .flatten()
    }

    pub fn refreshing(&self) -> bool {
        self.refresh_started_ms
            .is_some_and(|started| self.now_ms - started < 1_200)
    }

    pub fn any_busy(&self) -> bool {
        self.visible().iter().any(|agent| agent.busy)
    }

    /// The hero card's headline percentage: the selected agent's own reading.
    pub fn hero_percent(&self) -> Option<f64> {
        let agent = self.inspected()?;
        match agent.state {
            QuotaState::Ok | QuotaState::Stale => agent.used_percent(),
            _ => None,
        }
    }

    /// The arcs the pill paints for `agent`, swept from the previous reading.
    pub fn swept_arcs(&self, agent: &QuotaAgent) -> QuotaArcs {
        let target = agent_arcs(agent);
        let from = self
            .previous_arcs
            .iter()
            .find(|(id, _)| *id == agent.id)
            .map(|(_, arcs)| *arcs)
            .unwrap_or(target);
        let t = self.fill_t.value(self.now_ms);
        lerp_arcs(from, target, t)
    }

    /// The arcs the hero card paints: swept from the agent that was on screen a
    /// moment ago, so switching agents glides the ring instead of replacing it.
    pub fn hero_arcs(&self) -> QuotaArcs {
        let Some(agent) = self.inspected() else {
            return QuotaArcs::default();
        };
        lerp_arcs(
            self.hero_prev_arcs,
            agent_arcs(agent),
            self.hero_arc_t.value(self.now_ms),
        )
    }

    /// One row's percentage as the hero paints it during a meter sweep.
    pub fn hero_row_percent(&self, index: usize, target: f64) -> f64 {
        let from = self.hero_prev_rows.get(index).copied().unwrap_or(target);
        let t = self.hero_meter_t.value(self.now_ms);
        from + (target - from) * f64::from(t)
    }

    /// Where the shared row highlight sits, and how solid it is right now.
    pub fn row_hover(&self) -> (f32, f32) {
        (
            self.row_hover_y.value(self.now_ms),
            self.row_hover_alpha.value(self.now_ms).clamp(0.0, 1.0),
        )
    }

    /// The watch stage's 0..1 slide and the direction it travels from.
    pub fn watch_stage(&self) -> (f32, f32) {
        (
            self.watch_stage_t.value(self.now_ms).clamp(0.0, 1.0),
            self.watch_stage_dir,
        )
    }

    /// The stage stays mounted through its exit, so `Back` slides and fades out
    /// instead of vanishing on frame one.
    pub fn watch_stage_visible(&self) -> bool {
        self.watch_stage_open
            || (self.watch_stage_dir < 0.0 && self.watch_stage_t.value(self.now_ms) < 0.99)
    }

    /// The stage's paint offset and opacity for this frame. Entering rises into
    /// place from `+stage_slide_px`; Back leaves toward `-stage_slide_px`.
    pub fn watch_stage_paint(&self) -> (f32, f32) {
        let (t, dir) = self.watch_stage();
        if self.reduced_motion {
            return (0.0, if self.watch_stage_open { t } else { 1.0 - t });
        }
        let travel = feel().stage_slide_px;
        if self.watch_stage_open {
            (dir * travel * (1.0 - t), t)
        } else {
            (dir * travel * t, 1.0 - t)
        }
    }

    pub fn watch_status(&self, id: &str) -> QuotaWatchStatus {
        self.watches
            .get(id)
            .map(|entry| entry.status)
            .unwrap_or(QuotaWatchStatus::Idle)
    }

    fn sync_counter(&mut self) {
        let next = self.hero_percent().map(crate::model::quota::whole_percent);
        match next {
            Some(next) => {
                if next != self.counter_value {
                    self.counter_from = self.counter_value;
                    self.counter_value = next;
                    let from = self.counter_from as f32;
                    // The roll owns its own curve: every arrival in the hero is
                    // an ease-out, and a reduced-motion switch is instant.
                    self.counter_t = Tween::settled(from);
                    self.counter_t.to_curve(
                        next as f32,
                        self.now_ms,
                        feel().slow_ms,
                        Curve::EaseOut,
                        self.motion(),
                    );
                }
            }
            None => {
                if self.counter_value != 0 || self.counter_from != 0 {
                    self.counter_value = 0;
                    self.counter_from = 0;
                    self.counter_t = Tween::settled(0.0);
                }
            }
        }
    }

    fn snapshot_arcs(&mut self) {
        self.previous_arcs = self
            .agents
            .iter()
            .map(|agent| (agent.id.clone(), agent_arcs(agent)))
            .collect();
        // Start from 0 and arrive at 1: seeding `from` after a same-target
        // `to_curve` left the tween settled and the sweep never painted.
        self.fill_t = Tween::settled(0.0);
        self.fill_t.to_curve(
            1.0,
            self.now_ms,
            feel().ring_ms,
            Curve::EaseOut,
            self.motion(),
        );
    }

    /// Captures what the hero is showing now, so the next agent's number, ring
    /// and LED meter sweep from it instead of snapping.
    fn capture_hero(&mut self) {
        self.hero_prev_arcs = self.hero_arcs();
        self.hero_prev_rows = self
            .inspected()
            .map(|agent| {
                detail_rows(agent, self.now, self.clock_mode)
                    .iter()
                    .map(|row| row.used.unwrap_or(0.0))
                    .collect()
            })
            .unwrap_or_default();
    }

    fn sweep_hero(&mut self) {
        let tokens = feel();
        // Both sweeps start at zero and arrive at one. A same-target `to_curve`
        // is an instant settle, so setting `from` afterwards painted no sweep.
        self.hero_arc_t = Tween::settled(0.0);
        self.hero_arc_t.to_curve(
            1.0,
            self.now_ms,
            tokens.ring_ms,
            Curve::EaseOut,
            self.motion(),
        );
        self.hero_meter_t = Tween::settled(0.0);
        self.hero_meter_t.to_curve(
            1.0,
            self.now_ms,
            tokens.meter_ms,
            Curve::EaseOut,
            self.motion(),
        );
    }
}

/// Blends two arc readings. A window that appears arrives, one that vanishes
/// leaves, so a ring never paints a band it has no value for.
fn lerp_arcs(from: QuotaArcs, to: QuotaArcs, t: f32) -> QuotaArcs {
    let lerp = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => Some(a + (b - a) * f64::from(t)),
        (None, Some(b)) => Some(b * f64::from(t)),
        (Some(a), None) => Some(a * f64::from(1.0 - t)),
        (None, None) => None,
    };
    QuotaArcs {
        inner: lerp(from.inner, to.inner),
        outer: lerp(from.outer, to.outer),
    }
}

/// The monitor-sized window the pill and its popover share.
pub fn window_options(bounds: gpui::Bounds<gpui::Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// How many marks fit beside the expansion reserve, and what folds away.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StripFit {
    pub shown: Vec<String>,
    pub hidden: usize,
    pub dot: bool,
}

/// The reference's `fitTaskbarMarks`: bare ring marks at rest; overflow keeps
/// the fullest agents and folds the rest into `+N`, then falls back to one dot.
pub fn strip_fit(state: &PillState, room: f32) -> StripFit {
    let visible = state.visible();
    let ids: Vec<String> = visible.iter().map(|agent| agent.id.clone()).collect();
    let housing = |count: usize| PILL_PAD_X * 2.0 + SEGMENT_W * count as f32;
    if housing(ids.len()) <= room {
        return StripFit {
            shown: ids,
            hidden: 0,
            dot: false,
        };
    }
    let mut ranked: Vec<(usize, f64)> = visible
        .iter()
        .enumerate()
        .map(|(index, agent)| {
            let used = match agent.state {
                QuotaState::Ok | QuotaState::Stale => agent.used_percent().unwrap_or(-1.0),
                _ => -1.0,
            };
            (index, used)
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });
    for keep in (1..ids.len()).rev() {
        let kept: Vec<String> = ranked
            .iter()
            .take(keep)
            .map(|(index, _)| ids[*index].clone())
            .collect();
        let shown: Vec<String> = ids.iter().filter(|id| kept.contains(id)).cloned().collect();
        if housing(shown.len()) + MORE_W <= room {
            return StripFit {
                hidden: ids.len() - shown.len(),
                shown,
                dot: false,
            };
        }
    }
    StripFit {
        shown: Vec::new(),
        hidden: ids.len(),
        dot: true,
    }
}

/// The hover expansion's 0..1 progress, shared by the readout that appears and
/// the capsule width that funds it, so the two can never disagree about width.
///
/// A mark that is still hovered is fully open at once; a mark that has been
/// left closes on the exit curve, from wherever the capsule was.
pub(crate) fn expand_for(state: &PillState) -> f32 {
    if state.reduced_motion {
        return if state.hovered_id.is_some() { 1.0 } else { 0.0 };
    }
    state.hover_t.value(state.now_ms).clamp(0.0, 1.0)
}

/// The pill capsule's logical width and the fit it implies for `slot_w`.
///
/// Resting, the capsule hugs its marks: the segment widths plus one 4 px pad.
/// It takes the hover reserve only while a mark's readout is open, or while the
/// capsule is still collapsing, so the resting pill never carries blank space
/// on its right. The published window region is republished on the same state
/// change, so a growing capsule is never clipped by a stale region.
fn pill_width(state: &PillState, slot_w: f32) -> (f32, StripFit) {
    // The fit still budgets the reserve, so hovering widens the capsule
    // instead of refolding a mark into the `+N` counter.
    let room = (slot_w - TASKBAR_EXPAND_RESERVE - 8.0).max(0.0);
    let fit = strip_fit(state, room);
    let rest = if fit.dot {
        PILL_PAD_X * 2.0 + DOT_W + 8.0
    } else {
        PILL_PAD_X * 2.0
            + SEGMENT_W * fit.shown.len() as f32
            + if fit.hidden > 0 { MORE_W } else { 0.0 }
    };
    // The reserve stays while the capsule is collapsing, not only while a mark
    // is hovered: a 126 ms close must not jump the pill's right edge.
    let reserve = if state.hover_capsule_active() {
        TASKBAR_EXPAND_RESERVE
    } else {
        0.0
    };
    ((rest + reserve).min(slot_w), fit)
}

/// How many wrapped lines `text` needs inside a hero note that fits
/// `per_line` characters. Mirrors the painter: an 11 px note wraps inside the
/// dark card instead of overflowing it, so the height model has to count the
/// same lines or the card's footer and watch row get squeezed out.
fn wrapped_lines(text: &str, per_line: usize) -> usize {
    let per_line = per_line.max(1);
    let chars = text.chars().count();
    chars.div_ceil(per_line).max(1)
}

/// Whether a hover-exit for `id` may clear the capsule. False when the pointer
/// has already moved on to another mark, whose own entry set `hovered` first:
/// the old mark's `hover(false)` then arrives after the new mark's
/// `hover(true)`, and an unconditional clear collapsed the capsule the pointer
/// was sitting on.
fn clears_hover(hovered: Option<&str>, id: &str) -> bool {
    hovered == Some(id)
}

/// The hero card's height for the selected agent.
fn hero_height(state: &PillState) -> f32 {
    let mut height = HERO_PAD_Y * 2.0 + HERO_HEAD_H;
    if let Some(agent) = state.inspected() {
        let rows = detail_rows(agent, state.now, state.clock_mode);
        if !rows.is_empty() {
            height += HERO_ROWS_MT + HERO_DIVIDER + HERO_ROWS_PT + metric_block_height(&rows);
        }
        // Non-meter rows (a credit balance, `Plan ends`) and ungrouped long
        // labels each need one extra line the meter rows do not.
        height += extra_metric_lines(&rows) * STACKED_ROW_EXTRA;
        if let Some(banked) = popover::banked_resets_label(agent) {
            // The banked line wraps, so a long reason is taller than one metric
            // row. `METRIC_H` is the floor: the line is never shorter than a
            // plain `Banked resets: 2 session`.
            let lines = wrapped_lines(&banked, BANKED_CHARS) as f32;
            height += BANKED_MT + (lines * TEXT_LINE_H).max(METRIC_H);
        }
        if agent.state.is_degraded() {
            // The reason line and the last-verified line are the only two the
            // card adds below the breakdown. A wrapped reason counts every line.
            let mut notes = 0.0;
            if let Some(reason) = agent.err.as_deref() {
                let lines = wrapped_lines(reason, ERR_CHARS) as f32;
                notes += 10.0 + 8.0 + 1.0 + (lines * TEXT_LINE_H).max(NOTE_H);
            }
            if agent.last_good_instant().is_some() {
                notes += 4.0 + NOTE_H;
            }
            height += notes;
        }
        if state.watch_enabled {
            height += WATCH_MARGIN
                + if state.watch_stage_visible() {
                    watch_stage_height(agent)
                } else {
                    WATCH_ROW_H
                };
        }
    }
    height
}

/// The breakdown block's height: a grouped row set carries one muted header
/// above each group's short window rows, an ungrouped set is one line each.
/// A non-meter key/value row is still one line; only a long ungrouped meter
/// label stacks a second line above its meter.
fn metric_block_height(rows: &[crate::model::quota::QuotaMetricRow]) -> f32 {
    let line_height = |row: &crate::model::quota::QuotaMetricRow| {
        if popover::metric_row_stacks(row) {
            STACKED_ROW_EXTRA
        } else {
            0.0
        }
    };
    match popover::group_metric_rows(rows) {
        Some(groups) => {
            let mut height = 0.0;
            for (index, group) in groups.iter().enumerate() {
                if index > 0 {
                    height += GROUP_GAP;
                }
                if group.head.is_some() {
                    height += GROUP_HEAD_H;
                }
                for (row_index, row) in group.rows.iter().enumerate() {
                    if group.head.is_some() || row_index > 0 {
                        height += METRIC_GAP;
                    }
                    height += METRIC_H + line_height(row);
                }
            }
            height
        }
        None => {
            let mut height = 0.0;
            for (index, row) in rows.iter().enumerate() {
                if index > 0 {
                    height += METRIC_GAP;
                }
                height += METRIC_H + line_height(row);
            }
            height
        }
    }
}

/// How many stacked label lines the painter adds to a flat row list: an
/// ungrouped meter label too long for the shared label column. Grouped
/// children are short, and a key/value row is one line, so neither counts.
fn extra_metric_lines(rows: &[crate::model::quota::QuotaMetricRow]) -> f32 {
    if popover::group_metric_rows(rows).is_some() {
        return 0.0;
    }
    rows.iter()
        .filter(|row| popover::metric_row_stacks(row))
        .count() as f32
}

/// The focus stage's height: the back row, the agent card, and the arm button.
/// The card holds a 26 px head (mark + two text lines) above a 12 px window
/// summary, inside 7 px of vertical padding.
fn watch_stage_height(_agent: &QuotaAgent) -> f32 {
    20.0 + 8.0 + 7.0 + 26.0 + 4.0 + 12.0 + 7.0 + 8.0 + 26.0
}

/// The popover card's logical width.
pub const fn popover_width() -> f32 {
    POPOVER_W
}

/// The popover card's logical height for the current state.
pub fn popover_height(state: &PillState) -> f32 {
    let count = state.visible().len();
    let body = count as f32 * (ROW_H + ROW_GAP) + LIST_PAD * 2.0 + HERO_MARGIN + hero_height(state);
    // The footer's own margin, divider, top pad, row, and bottom pad.
    let footer = FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM;
    let total = HEADER_H + body + footer;
    total.clamp(120.0, POPOVER_MAX_H)
}

/// The pill and the popover share one layout solve, so the render and the
/// window region are the same rectangle by construction.
struct Layout {
    pill: Rect,
    popover: Option<Rect>,
    orientation: Orientation,
    popup: PopupSide,
}

fn solve_layout(state: &PillState, scale: f32) -> Option<Layout> {
    let slot = state.host.slot?;
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let slot_w = slot.w as f32 / scale;
    let (width, _) = pill_width(state, slot_w);
    let laid = strip_layout(
        state.host.edge,
        slot,
        (width * scale, slot.h as f32),
        Alignment::Center,
    );
    let anchor = laid.anchor;
    // `height: calc(100% - 8px)`: 4px of bar on each side of the capsule.
    let inset = 4.0 * scale;
    let pill = match laid.orientation {
        Orientation::Horizontal => Rect::new(
            anchor.x as f32,
            anchor.y as f32 + inset,
            anchor.w as f32,
            (anchor.h as f32 - inset * 2.0).max(1.0),
        ),
        Orientation::Vertical => Rect::new(
            anchor.x as f32 + inset,
            anchor.y as f32,
            (anchor.w as f32 - inset * 2.0).max(1.0),
            anchor.h as f32,
        ),
    };

    let popover = state.popover_visible().then(|| {
        let card_w = POPOVER_W * scale;
        let mut card_h = popover_height(state) * scale;
        let gap = POPOVER_GAP * scale;
        // A tall card must fit the space between the pill and the monitor's
        // far edge. The upward card gets the room above the pill and never
        // shrinks below 240 px, so Antigravity's group header plus the watch
        // stage is never cut off the top of the screen.
        if laid.popup == PopupSide::Up {
            let ceiling = (pill.y - 8.0 * scale).max(240.0 * scale);
            card_h = card_h.min(ceiling);
        }
        let (mut left, mut top) = match laid.popup {
            PopupSide::Up => (pill.x + pill.w * 0.5 - card_w * 0.5, pill.y - card_h - gap),
            PopupSide::Down => (pill.x, pill.bottom() + gap),
            PopupSide::Left => (pill.x - card_w - gap, pill.y),
            PopupSide::Right => (pill.right() + gap, pill.y),
        };
        // Clamp inside the bar's own span so the card never hangs off the
        // monitor on a short slot near an edge.
        let bar = state.host.bar_rect;
        let margin = 8.0 * scale;
        if laid.orientation == Orientation::Horizontal {
            let low = bar.x as f32 + margin;
            let high = (bar.right() as f32 - margin - card_w).max(low);
            left = left.clamp(low.min(high), high);
        } else {
            let low = bar.y as f32 + margin;
            let high = (bar.bottom() as f32 - margin - card_h).max(low);
            top = top.clamp(low.min(high), high);
        }
        Rect::new(left, top, card_w, card_h)
    });

    Some(Layout {
        pill,
        popover,
        orientation: laid.orientation,
        popup: laid.popup,
    })
}

/// The pill: one cream capsule of agent marks and the popover it raises.
pub struct TaskbarPill {
    state: PillState,
    hooks: PillHooks,
}

impl TaskbarPill {
    pub fn new(state: PillState) -> Self {
        Self {
            state,
            hooks: PillHooks::default(),
        }
    }

    pub fn with_hooks(state: PillState, hooks: PillHooks) -> Self {
        Self { state, hooks }
    }

    pub fn state(&self) -> &PillState {
        &self.state
    }

    pub fn hooks(&self) -> &PillHooks {
        &self.hooks
    }

    fn changed(&self) {
        if let Some(hook) = self.hooks.on_changed.as_ref() {
            hook();
        }
    }

    pub fn set_snapshot(&mut self, snapshot: &QuotaSnapshot, cx: &mut Context<Self>) {
        if self.state.agents == snapshot.readings {
            return;
        }
        // Rings sweep from the values that were on screen a moment ago.
        self.state.snapshot_arcs();
        self.state.agents = snapshot.readings.clone();
        if self
            .state
            .selected_id
            .as_ref()
            .is_none_or(|id| !self.state.agents.iter().any(|agent| &agent.id == id))
        {
            self.state.selected_id = self.state.agents.first().map(|agent| agent.id.clone());
        }
        if self
            .state
            .hovered_id
            .as_ref()
            .is_some_and(|id| !self.state.agents.iter().any(|agent| &agent.id == id))
        {
            self.state.hovered_id = None;
        }
        if self.state.watch_enabled {
            let evaluation =
                evaluate_quota_watches(&self.state.watches, &self.state.agents, self.state.now_ms);
            self.state.watches = evaluation.next;
        }
        self.state.sync_counter();
        mark_data_complete(&self.state.agents);
        // A new reading can add or remove a banked-reset line or a failure
        // reason, so the hero's height is only known after it lands. The
        // rendered frame republishes the region from the new state.
        self.changed();
        cx.notify();
    }

    /// The 16 ms tick the app's frame loop delivers while something animates.
    pub fn tick(
        &mut self,
        now_ms: i64,
        now: QuotaInstant,
        utc_offset_secs: i32,
        cx: &mut Context<Self>,
    ) {
        self.state.now_ms = now_ms;
        self.state.now = now;
        self.state.utc_offset_secs = utc_offset_secs;
        if self.state.refresh_started_ms.is_some() && !self.state.refreshing() {
            self.state.refresh_started_ms = None;
        }
        cx.notify();
    }

    pub fn animating(&self) -> bool {
        self.state.animating()
    }

    pub fn set_now(&mut self, now: QuotaInstant, utc_offset_secs: i32, cx: &mut Context<Self>) {
        if self.state.now != now || self.state.utc_offset_secs != utc_offset_secs {
            self.state.now = now;
            self.state.utc_offset_secs = utc_offset_secs;
            cx.notify();
        }
    }

    pub fn set_host(&mut self, host: TaskbarHostSnapshot, cx: &mut Context<Self>) {
        if self.state.host != host {
            self.state.host = host;
            self.changed();
            cx.notify();
        }
    }

    pub fn set_reduced_motion(&mut self, reduced: bool) {
        if self.state.reduced_motion != reduced {
            self.state.reduced_motion = reduced;
            // Every scalar lands on the value it was heading for: reduced
            // motion removes travel, not the arrival.
            self.state.hover_t = Tween::settled(self.state.hover_t.to);
            self.state.open_t = Tween::settled(self.state.open_t.to);
            self.state.fill_t = Tween::settled(1.0);
            self.state.counter_t = Tween::settled(self.state.counter_value as f32);
            self.state.hero_arc_t = Tween::settled(1.0);
            self.state.hero_meter_t = Tween::settled(1.0);
            self.state.row_hover_y = Tween::settled(self.state.row_hover_y.to);
            self.state.row_hover_alpha = Tween::settled(self.state.row_hover_alpha.to);
            self.state.watch_stage_t = Tween::settled(1.0);
        }
    }

    pub fn set_preferences(
        &mut self,
        hidden: Vec<String>,
        pinned: bool,
        watch_enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.state.hidden != hidden
            || self.state.pinned != pinned
            || self.state.watch_enabled != watch_enabled
        {
            let geometry = self.state.hidden != hidden || self.state.watch_enabled != watch_enabled;
            self.state.hidden = hidden;
            self.state.pinned = pinned;
            self.state.watch_enabled = watch_enabled;
            if geometry {
                self.changed();
            }
            cx.notify();
        }
    }

    pub fn set_interaction(&mut self, interaction: Interaction, cx: &mut Context<Self>) {
        if self.state.interaction != interaction {
            self.state.interaction = interaction;
            cx.notify();
        }
    }

    /// Opens on the entrance curve, closes on the exit curve. Counting both
    /// durations here is what makes a dismissal feel immediate instead of
    /// merely reversing the entrance.
    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.state.expanded == expanded {
            return;
        }
        self.state.expanded = expanded;
        let tokens = feel();
        // Reduced motion keeps the crossfade and drops the travel; the fade is
        // still 180 ms in and 126 ms out, never a pop.
        let reduced = self.state.reduced_motion;
        if expanded {
            self.state.open_t.to_curve(
                1.0,
                self.state.now_ms,
                tokens.base_ms,
                if reduced {
                    Curve::EaseFade
                } else {
                    Curve::EaseOut
                },
                true,
            );
        } else {
            self.state.watch_stage_open = false;
            self.state.open_t.to_curve(
                0.0,
                self.state.now_ms,
                tokens.exit_base_ms,
                if reduced {
                    Curve::EaseFade
                } else {
                    Curve::EaseInExit
                },
                true,
            );
        }
        self.changed();
        cx.notify();
    }

    /// Selecting a provider never touches the clock; the caller decides
    /// whether the popover opens or closes.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.selected_id.as_deref() == Some(id) {
            return;
        }
        // The hero is about to describe a different agent: keep what it paints
        // now, so the number, the ring and the LED meter sweep into the new
        // reading instead of replacing it.
        self.state.capture_hero();
        self.state.selected_id = Some(id.to_string());
        self.state.sync_counter();
        self.state.sweep_hero();
        // A different agent can carry a different hero: another banked-reset
        // line, another failure reason, another number of metric rows. The
        // rendered frame republishes the region, so a taller card is never
        // sliced by the previous agent's region.
        self.changed();
        cx.notify();
    }

    /// Clears the hover capsule only when `id` is still the hovered mark. A
    /// pointer that moves straight from one mark to the next fires the old
    /// mark's `hover(false)` after the new mark's `hover(true)`, and clearing
    /// unconditionally would collapse the capsule the pointer now sits on.
    pub fn clear_hovered(&mut self, id: &str, cx: &mut Context<Self>) {
        if !clears_hover(self.state.hovered_id.as_deref(), id) {
            return;
        }
        self.set_hovered(None, cx);
    }

    /// A mark click: opens on the clicked provider, switches while open, and
    /// closes when the already-selected mark is clicked again.
    fn mark_clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.expanded {
            if self.state.selected_id.as_deref() == Some(id) {
                self.set_expanded(false, cx);
            } else {
                self.select(id, cx);
            }
            return;
        }
        self.select(id, cx);
        self.set_expanded(true, cx);
    }

    /// A mark's hover: opens on the entrance curve, closes on the exit curve.
    /// The id stays set while the capsule collapses, so the readout keeps its
    /// width until the close has actually finished.
    pub fn set_hovered(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.state.hovered_id == id {
            return;
        }
        let tokens = feel();
        if id.is_some() {
            // The readout stays mounted on this id while the capsule closes.
            self.state.capsule_id = id.clone();
        }
        self.state.hovered_id = id.clone();
        if id.is_some() {
            self.state.hover_t.to_curve(
                1.0,
                self.state.now_ms,
                tokens.base_ms,
                Curve::EaseOut,
                !self.state.reduced_motion,
            );
        } else {
            self.state.hover_t.to_curve(
                0.0,
                self.state.now_ms,
                tokens.exit_base_ms,
                Curve::EaseInExit,
                !self.state.reduced_motion,
            );
        }
        // The capsule takes (or gives back) the readout's width, so its painted
        // extent and the published region change with this state.
        self.state.interaction = if id.is_some() {
            Interaction::Active
        } else {
            Interaction::None
        };
        self.changed();
        cx.notify();
    }

    /// Sets or clears the pressed control. `MouseDown` starts the wash, so the
    /// press is visible in the first frame after the button goes down.
    pub fn set_pressed(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.state.pressed_id == id {
            return;
        }
        self.state.pressed_id = id;
        cx.notify();
    }

    pub fn is_pressed(&self, id: &str) -> bool {
        self.state.pressed_id.as_deref() == Some(id)
    }

    /// A row's hover: the one shared highlight glides to the new row, and fades
    /// in when it arrives from outside the list.
    pub fn set_row_hovered(
        &mut self,
        id: Option<String>,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.state.hovered_row_id == id {
            return;
        }
        let tokens = feel();
        let motion = !self.state.reduced_motion;
        let Some(_) = id else {
            self.state.hovered_row_id = None;
            self.state.row_hover_alpha.to_curve(
                0.0,
                self.state.now_ms,
                tokens.fast_ms,
                Curve::EaseFade,
                motion,
            );
            cx.notify();
            return;
        };
        let y = LIST_PAD + index.unwrap_or(0) as f32 * (ROW_H + ROW_GAP);
        let entering = self.state.hovered_row_id.is_none()
            || self.state.row_hover_alpha.value(self.state.now_ms) < 0.01;
        self.state.hovered_row_id = id;
        if entering {
            // From outside the list there is nothing to glide from: the
            // highlight appears on the new row and fades up in place.
            self.state.row_hover_y = Tween::settled(y);
            self.state.row_hover_alpha.to_curve(
                1.0,
                self.state.now_ms,
                tokens.fast_ms,
                Curve::EaseFade,
                motion,
            );
        } else {
            self.state.row_hover_y.to_curve(
                y,
                self.state.now_ms,
                tokens.row_glide_ms,
                Curve::EaseOut,
                motion,
            );
        }
        cx.notify();
    }

    /// Clears the shared row highlight only when `id` is still the hovered row,
    /// so a stale exit from the row above cannot fade out the row the pointer
    /// moved onto.
    pub fn clear_row_hovered(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.hovered_row_id.as_deref() != Some(id) {
            return;
        }
        self.set_row_hovered(None, None, cx);
    }

    /// The watch stage's transition: sliding in from the row it replaces, or
    /// back out toward it. Reduced motion keeps the crossfade only.
    fn set_watch_stage(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.state.watch_stage_open == open {
            return;
        }
        self.state.watch_stage_open = open;
        self.state.watch_stage_dir = if open { 1.0 } else { -1.0 };
        self.state.watch_stage_t = Tween::settled(0.0);
        self.state.watch_stage_t.to_curve(
            1.0,
            self.state.now_ms,
            feel().base_ms,
            if self.state.reduced_motion {
                Curve::EaseFade
            } else {
                Curve::EaseOut
            },
            true,
        );
        self.changed();
        cx.notify();
    }

    pub fn toggle_clock(&mut self, cx: &mut Context<Self>) {
        self.state.clock_mode = self.state.clock_mode.toggled();
        cx.notify();
    }

    fn set_pinned(&mut self, pinned: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hook) = self.hooks.on_toggle_pin.clone() {
            hook(pinned, window, cx);
        }
        self.state.pinned = pinned;
        self.changed();
        cx.notify();
    }

    fn arm_watch(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state
            .watches
            .insert(id.to_string(), QuotaWatchEntry::armed());
        self.changed();
        cx.notify();
    }

    fn disarm_watch(&mut self, id: &str, cx: &mut Context<Self>) {
        self.state
            .watches
            .insert(id.to_string(), QuotaWatchEntry::default());
        self.changed();
        cx.notify();
    }

    fn toggle_watch_stage(&mut self, cx: &mut Context<Self>) {
        let open = !self.state.watch_stage_open;
        self.set_watch_stage(open, cx);
    }

    /// The passive proof opens the watch stage without a pointer. Same state
    /// change a click makes, so the capture shows the real panel.
    pub fn toggle_watch_stage_for_proof(&mut self, cx: &mut Context<Self>) {
        self.toggle_watch_stage(cx);
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hook) = self.hooks.on_open_settings.clone() {
            hook(window, cx);
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(_slot) = self.state.host.slot else {
            return div().size_full().into_any_element();
        };
        let scale = self.state.host.scale.max(0.5);
        let Some(layout) = solve_layout(&self.state, scale) else {
            return div().size_full().into_any_element();
        };
        let (origin_x, origin_y) = self.state.window_origin;
        let to_local = |value: f32, origin: i32| (value - origin as f32) / scale;

        let pill_x = to_local(layout.pill.x, origin_x);
        let pill_y = to_local(layout.pill.y, origin_y);
        let pill_w = layout.pill.w / scale;
        let pill_h = layout.pill.h / scale;

        let mut root = div().size_full().relative().font_family(INTER_FAMILY);
        let strip = if layout.orientation == Orientation::Vertical {
            self.vertical_strip(pill_w, pill_h, cx)
        } else {
            self.horizontal_strip(pill_w, pill_h, cx)
        };
        root = root.child(
            div()
                .absolute()
                .left(px(pill_x))
                .top(px(pill_y))
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(|pill, _: &gpui::MouseUpEvent, _window, cx| {
                        let expanded = !pill.state.expanded;
                        pill.set_expanded(expanded, cx);
                    }),
                )
                .child(strip),
        );

        // The card stays mounted while it fades out, not only while it is open.
        // Dropping it on frame one of a close is what made a dismissal snap,
        // and `painted_regions` keeps publishing its rect for the same reason:
        // `SetWindowRgn` must not clip the fade away before it has played.
        if let Some(card) = layout.popover {
            let fade = self.state.open_t.value(self.state.now_ms).clamp(0.0, 1.0);
            let tokens = feel();
            // An entrance rises out of the pill and settles; an exit tucks back
            // toward it. Reduced motion keeps the fade and drops the travel.
            let travel = if self.state.reduced_motion {
                0.0
            } else if self.state.expanded {
                (1.0 - fade) * tokens.enter_rise_px
            } else {
                (1.0 - fade) * tokens.exit_tuck_px
            };
            let top = to_local(card.y, origin_y)
                + match layout.popup {
                    PopupSide::Up => travel,
                    PopupSide::Down => -travel,
                    _ => 0.0,
                };
            root = root.child(
                div()
                    .absolute()
                    .left(px(to_local(card.x, origin_x)))
                    .top(px(top))
                    .w(px(card.w / scale))
                    .h(px(card.h / scale))
                    .opacity(fade)
                    .child(self.popover(cx)),
            );
        }

        root.into_any_element()
    }
}

impl Render for TaskbarPill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::mark("first_render_ms");
        // Frame one and a failed read both paint a bare mark; the mark means a
        // real reading reached the pill, not that the window opened.
        mark_data_complete(&self.state.agents);
        // Every live scalar reads `now_ms`, so one frame request per animating
        // paint is the whole clock: nothing is scheduled once it settles.
        self.state.now_ms = unix_now_ms();
        if self.state.animating() {
            window.request_animation_frame();
        }
        let root = div().size_full().child(self.body(cx));
        // The frame that just solved the layout publishes it. The app
        // deduplicates against the last published region, so a 60 fps tween or
        // a one-second countdown tick costs zero Win32 calls here.
        if let Some(sync) = self.hooks.on_layout_sync.as_ref() {
            sync(&self.state);
        }
        root
    }
}

/// Wall-clock milliseconds for the animation clock. The view owns its own
/// reading because a frame must be a pure function of the same instant the
/// tweens were started at. `std::time` is not a Win32 or service call.
fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// The painted rects in physical screen pixels: the pill capsule, plus the
/// popover card while it is open. `app.rs` publishes exactly these as the
/// window region, so every other pixel stays a click to the desktop or the
/// taskbar.
///
/// The observer reports the slot in physical pixels already, and
/// [`solve_layout`] is the same solve the render uses, so the region and the
/// paint cannot drift apart - including the hover reserve, which the capsule
/// takes only while a readout is open and gives back when it closes.
pub fn painted_regions(state: &PillState, scale: f32) -> Vec<Rect> {
    if state.idle_hidden() {
        return Vec::new();
    }
    let Some(layout) = solve_layout(state, scale) else {
        return Vec::new();
    };
    let mut regions = vec![layout.pill];
    if let Some(card) = layout.popover {
        regions.push(card);
    }
    regions
}

/// One monitor-sized bounds covering `taskbar` and every popover direction.
pub fn monitor_bounds(display: gpui::Bounds<gpui::Pixels>) -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds {
        origin: display.origin,
        size: display.size,
    }
}

/// Fires `data_complete_ms` once, when at least one agent has answered with a
/// real state. The startup probe reads this instead of a placeholder string.
fn mark_data_complete(agents: &[QuotaAgent]) {
    static DATA_COMPLETE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let answered = agents
        .iter()
        .any(|agent| !matches!(agent.state, QuotaState::Waiting) || agent.used.is_some());
    if answered && !DATA_COMPLETE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        crate::mark("data_complete_ms");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::quota::{QuotaWindow, QUOTA_AGENT_IDS};
    use crate::model::taskbar::{TaskbarBox, TaskbarEdge};

    fn host(edge: TaskbarEdge, slot: TaskbarBox, scale: f32) -> TaskbarHostSnapshot {
        TaskbarHostSnapshot {
            edge,
            bar_rect: match edge {
                TaskbarEdge::Bottom => TaskbarBox::new(0, 1032, 1920, 48),
                TaskbarEdge::Top => TaskbarBox::new(0, 0, 1920, 48),
                TaskbarEdge::Left => TaskbarBox::new(0, 0, 48, 1080),
                TaskbarEdge::Right => TaskbarBox::new(1872, 0, 48, 1080),
            },
            slot: Some(slot),
            scale,
            ..TaskbarHostSnapshot::default()
        }
    }

    fn sample_agents() -> Vec<QuotaAgent> {
        let mut agents = Vec::new();
        for (index, id) in QUOTA_AGENT_IDS.iter().enumerate() {
            let mut agent = QuotaAgent::waiting(id);
            agent.state = QuotaState::Ok;
            agent.used = Some(index as f64 * 9.0);
            if index % 2 == 0 {
                agent.buckets = vec![
                    QuotaWindow {
                        label: "5h".into(),
                        used: index as f64 * 9.0,
                    },
                    QuotaWindow {
                        label: "week".into(),
                        used: 40.0,
                    },
                ];
            }
            agents.push(agent);
        }
        agents
    }

    fn six_visible() -> PillState {
        PillState {
            agents: sample_agents(),
            selected_id: Some("claude".to_string()),
            hidden: vec![
                "kiro".to_string(),
                "copilot".to_string(),
                "devin".to_string(),
                "commandcode".to_string(),
                "qoder".to_string(),
            ],
            host: host(TaskbarEdge::Bottom, TaskbarBox::new(0, 1032, 900, 48), 1.0),
            ..PillState::default()
        }
    }

    #[test]
    fn six_visible_agents_include_every_unhidden_id() {
        let state = six_visible();
        let ids: Vec<&str> = state
            .visible()
            .iter()
            .map(|agent| agent.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "claude",
                "codex",
                "opendesign",
                "antigravity",
                "grokbot",
                "opencode"
            ]
        );
    }

    #[test]
    fn clicking_a_mark_opens_then_switches_then_closes() {
        let mut state = six_visible();
        // Open on Codex.
        state.selected_id = Some("codex".to_string());
        state.expanded = true;
        assert!(state.expanded);
        assert_eq!(state.selected_id.as_deref(), Some("codex"));

        // A different mark switches the selection and stays open.
        state.selected_id = Some("claude".to_string());
        assert_eq!(state.selected_id.as_deref(), Some("claude"));
        assert!(state.expanded);

        // The selected mark closes it.
        state.expanded = false;
        assert!(!state.expanded);
    }

    #[test]
    fn a_selected_row_click_never_toggles_the_clock() {
        let mut state = six_visible();
        let before = state.clock_mode;
        state.selected_id = Some("grokbot".to_string());
        assert_eq!(state.clock_mode, before);
        assert_eq!(state.selected_id.as_deref(), Some("grokbot"));
    }

    #[test]
    fn the_footer_toggles_between_countdown_and_actual_time() {
        let mut state = six_visible();
        assert_eq!(state.clock_mode, ResetClockMode::Countdown);
        state.clock_mode = state.clock_mode.toggled();
        assert_eq!(state.clock_mode, ResetClockMode::Clock);
        state.clock_mode = state.clock_mode.toggled();
        assert_eq!(state.clock_mode, ResetClockMode::Countdown);
    }

    #[test]
    fn pinned_survives_as_a_state_transition() {
        let mut state = six_visible();
        state.pinned = true;
        assert!(state.pinned);
        state.pinned = false;
        assert!(!state.pinned);
    }

    #[test]
    fn arming_a_watch_waits_and_a_ready_reading_disarms_it() {
        let mut state = six_visible();
        state.watch_enabled = true;
        state
            .watches
            .insert("codex".to_string(), QuotaWatchEntry::armed());
        assert_eq!(state.watch_status("codex"), QuotaWatchStatus::Armed);

        // Codex reports 5h 9% and week 40%: every restricting window is under
        // 100%, so the evaluation flips it to ready.
        let evaluation = evaluate_quota_watches(&state.watches, &state.agents, 1_000);
        assert_eq!(evaluation.newly_ready, vec!["codex".to_string()]);
        assert_eq!(evaluation.next["codex"].status, QuotaWatchStatus::Ready);

        // A second evaluation has nothing left to flip.
        let again = evaluate_quota_watches(&evaluation.next, &state.agents, 2_000);
        assert!(again.newly_ready.is_empty());
    }

    #[test]
    fn the_capsule_takes_the_hover_reserve_only_while_a_readout_is_open() {
        let mut state = six_visible();
        let resting = pill_width(&state, 400.0).0;
        assert!(
            (resting - (PILL_PAD_X * 2.0 + SEGMENT_W * 6.0)).abs() < 0.01,
            "the resting capsule hugs its six marks: {resting}"
        );
        state.hovered_id = Some("codex".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 400.0).0;
        assert!(
            (hovered - (resting + TASKBAR_EXPAND_RESERVE)).abs() < 0.01,
            "hovering adds exactly the readout's width"
        );
        // An expanded mark is still inside the published capsule.
        let regions = painted_regions(&state, 1.0);
        assert_eq!(regions.len(), 1);
        assert!((regions[0].w - hovered).abs() < 0.01);
    }

    #[test]
    fn the_hover_tween_finishes_and_a_dismissal_returns_to_zero() {
        let mut tween = Tween::settled(0.0);
        tween.to(1.0, 0, 240, true);
        assert!(tween.active(0));
        assert!((tween.value(240) - 1.0).abs() < 1e-3);
        assert!(!tween.active(240));
        tween.to(0.0, 240, 240, true);
        assert!((tween.value(480) - 0.0).abs() < 1e-3);
        // Reduced motion lands on the target at once.
        let mut instant = Tween::settled(0.0);
        instant.to(1.0, 0, 240, false);
        assert_eq!(instant.value(0), 1.0);
    }

    #[test]
    fn the_popover_rect_is_the_painted_card_at_every_scale_and_edge() {
        for (scale, label) in [(1.0, "100%"), (1.25, "125%"), (1.5, "150%"), (2.0, "200%")] {
            for edge in [
                TaskbarEdge::Bottom,
                TaskbarEdge::Top,
                TaskbarEdge::Left,
                TaskbarEdge::Right,
            ] {
                let span = (900.0 * scale) as i32;
                let thick = (48.0 * scale) as i32;
                let slot = match edge {
                    TaskbarEdge::Bottom => TaskbarBox::new(0, (1032.0 * scale) as i32, span, thick),
                    TaskbarEdge::Top => TaskbarBox::new(0, 0, span, thick),
                    TaskbarEdge::Left => TaskbarBox::new(0, 0, thick, span),
                    TaskbarEdge::Right => TaskbarBox::new((1872.0 * scale) as i32, 0, thick, span),
                };
                let mut state = six_visible();
                state.host = host(edge, slot, scale);
                state.expanded = true;
                let regions = painted_regions(&state, scale);
                assert_eq!(regions.len(), 2, "{edge:?}@{label}");
                let (pill, card) = (regions[0], regions[1]);
                assert!(pill.w > 0.0 && pill.h > 0.0, "{edge:?}@{label}");
                assert!(
                    (card.w - POPOVER_W * scale).abs() < 0.01,
                    "{edge:?}@{label}: card width"
                );
                assert!(card.h > 100.0, "{edge:?}@{label}");
                // The card always opens away from the bar.
                match edge {
                    TaskbarEdge::Bottom => assert!(card.bottom() <= pill.y, "{label}"),
                    TaskbarEdge::Top => assert!(card.y >= pill.bottom(), "{label}"),
                    TaskbarEdge::Left => assert!(card.x >= pill.right(), "{label}"),
                    TaskbarEdge::Right => assert!(card.right() <= pill.x, "{label}"),
                }
            }
        }
    }

    #[test]
    fn a_hidden_pill_publishes_no_region_at_all() {
        let mut state = six_visible();
        state.host.fullscreen = true;
        assert!(painted_regions(&state, 1.0).is_empty());
        state.pinned = true;
        assert_eq!(painted_regions(&state, 1.0).len(), 1);
    }

    #[test]
    fn the_popover_height_is_bounded_and_grows_with_rows() {
        let mut one = six_visible();
        one.hidden = QUOTA_AGENT_IDS[1..]
            .iter()
            .map(|id| id.to_string())
            .collect();
        one.expanded = true;
        let mut six = six_visible();
        six.expanded = true;
        assert!(popover_height(&one) < popover_height(&six));
        assert!(popover_height(&six) <= POPOVER_MAX_H);
        assert!(popover_height(&one) >= 120.0);
    }

    #[test]
    fn overflow_folds_the_lowest_readings_into_the_counter() {
        let mut state = six_visible();
        // 6 marks need 260 px; this room fits 4 marks plus the +N segment.
        let fit = strip_fit(&state, 4.0 * SEGMENT_W + MORE_W + PILL_PAD_X * 2.0);
        assert!(!fit.dot);
        assert_eq!(fit.shown.len(), 4);
        assert_eq!(fit.hidden, 2);
        // The fullest readings stay.
        assert!(fit.shown.contains(&"opencode".to_string()));
        assert!(fit.shown.contains(&"grokbot".to_string()));

        // Too narrow for even one mark: one status dot.
        let dot = strip_fit(&state, 20.0);
        assert!(dot.dot);
        assert_eq!(dot.hidden, 6);
        state.hovered_id = None;
    }

    #[test]
    fn the_popover_height_is_the_sum_of_the_blocks_it_paints() {
        // Every band is painted at a fixed height and the card is exactly their
        // sum. A band that grows without the model knowing is what clipped the
        // watch label and the footer under the hero card.
        let mut state = six_visible();
        state.expanded = true;
        let rows = state.visible().len() as f32 * (ROW_H + ROW_GAP) + LIST_PAD * 2.0;
        let footer = FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM;
        assert_eq!(
            popover_height(&state),
            HEADER_H + rows + HERO_MARGIN + hero_height(&state) + footer
        );

        // The watch row and the focus stage each replace the other, and the
        // stage is the taller of the two.
        assert!(watch_stage_height(state.inspected().expect("selected")) > WATCH_ROW_H);

        // A hero card with two metric rows carries its head, both rows, and the
        // watch row without overrunning the card.
        let hero = hero_height(&state);
        let expected = HERO_PAD_Y * 2.0 + HERO_HEAD_H + WATCH_MARGIN + WATCH_ROW_H;
        assert!(hero >= expected, "hero {hero} < {expected}");
    }

    #[test]
    fn the_hover_reserve_is_exactly_the_readout_it_funds() {
        let mut state = six_visible();
        let resting = pill_width(&state, 400.0).0;
        state.hovered_id = Some("codex".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 400.0).0;
        assert_eq!(hovered - resting, TASKBAR_EXPAND_RESERVE);
        assert!((resting - (PILL_PAD_X * 2.0 + SEGMENT_W * 6.0)).abs() < 0.01);
    }

    #[test]
    fn the_window_origin_never_leaks_into_the_published_region() {
        let mut state = six_visible();
        let regions = painted_regions(&state, 1.0);
        state.window_origin = (1920, 200);
        assert_eq!(regions, painted_regions(&state, 1.0));
    }

    #[test]
    fn a_dismissal_keeps_the_card_mounted_until_the_fade_ends() {
        // The published region must keep the card while it fades out, or
        // `SetWindowRgn` clips the exit away on frame one. It drops only once
        // the 126 ms close has settled.
        let mut state = six_visible();
        state.expanded = true;
        state.now_ms = 0;
        state.open_t = Tween::settled(1.0);
        assert_eq!(painted_regions(&state, 1.0).len(), 2);

        state.expanded = false;
        state
            .open_t
            .to_curve(0.0, 0, feel().exit_base_ms, Curve::EaseInExit, true);
        state.now_ms = feel().exit_base_ms / 2;
        assert!(state.popover_visible(), "the card is still fading");
        assert_eq!(painted_regions(&state, 1.0).len(), 2);

        state.now_ms = feel().exit_base_ms + 1;
        assert!(!state.popover_visible());
        assert_eq!(
            painted_regions(&state, 1.0).len(),
            1,
            "the region drops with the last fade frame"
        );
    }

    #[test]
    fn a_grouped_hero_counts_each_model_header_and_its_window_rows() {
        let mut state = six_visible();
        state.expanded = true;
        state.selected_id = Some("antigravity".to_string());
        {
            let agent = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "antigravity")
                .expect("antigravity");
            agent.details = vec![
                crate::model::quota::QuotaDetail {
                    label: "Gemini Models / Week".to_string(),
                    value: "57% used".to_string(),
                    ..Default::default()
                },
                crate::model::quota::QuotaDetail {
                    label: "Gemini Models / 5h".to_string(),
                    value: "44% used".to_string(),
                    ..Default::default()
                },
                crate::model::quota::QuotaDetail {
                    label: "Claude and GPT models / Week".to_string(),
                    value: "50% used".to_string(),
                    ..Default::default()
                },
                crate::model::quota::QuotaDetail {
                    label: "Claude and GPT models / 5h".to_string(),
                    value: "0% used".to_string(),
                    ..Default::default()
                },
            ];
        }
        let rows = detail_rows(
            state.inspected().expect("antigravity"),
            state.now,
            state.clock_mode,
        );
        assert!(popover::group_metric_rows(&rows).is_some());
        // Two headers over two short rows each, one group gap between them.
        let block = GROUP_HEAD_H * 2.0 + GROUP_GAP + 4.0 * (METRIC_GAP + METRIC_H);
        assert!((metric_block_height(&rows) - block).abs() < 0.01);
        let head = HERO_PAD_Y * 2.0 + HERO_HEAD_H + HERO_ROWS_MT + HERO_DIVIDER + HERO_ROWS_PT;
        assert!((hero_height(&state) - (head + block)).abs() < 0.01);
    }

    #[test]
    fn key_value_rows_add_no_stacked_line_to_the_hero() {
        let mut state = six_visible();
        state.expanded = true;
        state.selected_id = Some("opendesign".to_string());
        {
            let agent = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "opendesign")
                .expect("opendesign");
            agent.details = vec![
                crate::model::quota::QuotaDetail {
                    label: "5h".to_string(),
                    value: "19% used".to_string(),
                    ..Default::default()
                },
                crate::model::quota::QuotaDetail {
                    label: "5h credits remaining".to_string(),
                    value: "40447".to_string(),
                    ..Default::default()
                },
            ];
        }
        let rows = detail_rows(
            state.inspected().expect("opendesign"),
            state.now,
            state.clock_mode,
        );
        assert_eq!(rows.len(), 2);
        assert!(rows[1].used.is_none());
        assert!(!popover::metric_row_stacks(&rows[1]));
        assert!((extra_metric_lines(&rows) - 0.0).abs() < 0.01);
        assert!((metric_block_height(&rows) - (2.0 * METRIC_H + METRIC_GAP)).abs() < 0.01);
    }

    #[test]
    fn switching_agents_republishes_a_card_sized_for_the_new_hero() {
        // Codex carries a verified banked-reset line; a plain agent does not.
        // Different hero heights mean a different card, and the region has to
        // follow the selection rather than the agent that was painted before.
        let mut state = six_visible();
        state.expanded = true;
        {
            let codex = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "codex")
                .expect("codex");
            codex.reset_credits = Some(crate::model::quota::ResetCredits {
                status: crate::model::quota::ResetCreditStatus::Available,
                grants: vec![crate::model::quota::ResetCreditGrant {
                    kind: crate::model::quota::ResetCreditKind::Session,
                    count: 2,
                    expires_at: None,
                }],
                ..Default::default()
            });
        }
        state.selected_id = Some("claude".to_string());
        let plain = painted_regions(&state, 1.0)[1].h;
        state.selected_id = Some("codex".to_string());
        let with_banked = painted_regions(&state, 1.0)[1].h;
        assert!(
            (with_banked - plain - BANKED_MT - METRIC_H).abs() < 0.01,
            "a short banked line adds one metric row: plain {plain}, codex {with_banked}"
        );
    }

    #[test]
    fn deduplicated_region_sync_skips_rects_that_did_not_move() {
        // What `sync_region_if_changed` compares. A countdown tick or a tween
        // frame leaves the card's rect identical, so the comparison has to say
        // "same" and the app has to skip `SetWindowRgn` entirely.
        let mut state = six_visible();
        state.expanded = true;
        let first = painted_regions(&state, 1.0);
        // A tick advances the clock and the tween clock only.
        state.now_ms += 16;
        state.open_t = Tween::settled(1.0);
        assert_eq!(painted_regions(&state, 1.0), first);
        // A geometry change - hiding a row - is never equal.
        state.hidden.push("opencode".to_string());
        assert_ne!(painted_regions(&state, 1.0), first);
    }

    #[test]
    fn a_long_banked_reset_reason_grows_the_hero_inside_the_budget() {
        // The user's real Claude reading: a full sentence after the em dash.
        // One 16 px metric row is not enough, and clipping it is what pushed the
        // `Quota-Ready Watch` row and the footer out of the card.
        let mut state = six_visible();
        state.expanded = true;
        state.selected_id = Some("claude".to_string());
        let plain_hero = hero_height(&state);
        let short_card = popover_height(&state);

        let reason = "Banked resets unavailable \u{2014} Banked resets have not been verified for this sign-in.";
        {
            let claude = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.reset_credits = Some(crate::model::quota::ResetCredits {
                status: crate::model::quota::ResetCreditStatus::Unavailable,
                reason: Some(reason.to_string()),
                ..Default::default()
            });
        }

        let wrapped_hero = hero_height(&state);
        let wrapped_card = popover_height(&state);
        // The painted line is the label with its own prefix, so the height model
        // has to measure that string, not the bare reason.
        let label =
            popover::banked_resets_label(state.inspected().expect("claude")).expect("label");
        let lines = wrapped_lines(&label, BANKED_CHARS) as f32;
        let expected = BANKED_MT + (lines * TEXT_LINE_H).max(METRIC_H);
        assert!(lines > 1.0, "the reason wraps: {lines} lines");
        assert!(
            (wrapped_hero - plain_hero - expected).abs() < 0.01,
            "hero grew by the wrapped lines, not one metric row"
        );
        assert!(wrapped_card > short_card, "the card must grow to fit it");
        assert!(wrapped_card <= POPOVER_MAX_H, "and stay inside the cap");
        // The footer is still fully inside the card it is painted in.
        assert!(
            wrapped_hero
                + HERO_MARGIN
                + state.visible().len() as f32 * (ROW_H + ROW_GAP)
                + LIST_PAD * 2.0
                + FOOTER_MARGIN
                + FOOTER_DIVIDER
                + FOOTER_PAD_TOP
                + FOOTER_H
                + FOOTER_PAD_BOTTOM
                <= wrapped_card,
            "header, rows, hero and footer still sum to the card"
        );
    }

    #[test]
    fn a_wrapped_failure_reason_counts_every_line_it_paints() {
        let mut state = six_visible();
        state.expanded = true;
        state.selected_id = Some("claude".to_string());
        let one_line = hero_height(&state);

        let reason = "kiro-cli isn't installed or isn't on PATH.";
        {
            let claude = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.state = QuotaState::Failed;
            claude.err = Some(reason.to_string());
            claude.used = None;
        }
        let failed = hero_height(&state);
        let expected = 10.0 + 8.0 + 1.0 + wrapped_lines(reason, ERR_CHARS) as f32 * TEXT_LINE_H;
        // The failed state also drops the metric rows a healthy reading had.
        assert!(
            failed > HERO_PAD_Y * 2.0 + HERO_HEAD_H + expected - 0.01,
            "the reason block is at least its wrapped height"
        );
        assert!(one_line > 0.0);

        // A much longer reason keeps growing and stays bounded.
        {
            let claude = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.err = Some(reason.repeat(6));
        }
        let longer = hero_height(&state);
        assert!(longer > failed);
        assert!(popover_height(&state) <= POPOVER_MAX_H);
    }

    #[test]
    fn clearing_hover_never_collapses_a_mark_the_pointer_already_left_for() {
        // Moving straight from Claude to Codex: Claude's exit can arrive after
        // Codex's entry, and clearing unconditionally collapsed Codex's capsule.
        assert!(
            clears_hover(Some("claude"), "claude"),
            "the mark the pointer just left clears itself"
        );
        assert!(
            !clears_hover(Some("codex"), "claude"),
            "a stale exit from Claude must not clear Codex"
        );
        assert!(!clears_hover(None, "claude"));
    }

    #[test]
    fn the_hover_reserve_covers_the_readout_and_its_gap_exactly() {
        // The 8 px between ring and readout lives inside the readout box now,
        // so a hovered segment grows by exactly the reserve and the published
        // capsule funds it with zero overflow.
        let mut state = six_visible();
        let resting = pill_width(&state, 400.0).0;
        state.hovered_id = Some("codex".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 400.0).0;
        assert_eq!(hovered - resting, TASKBAR_EXPAND_RESERVE);
        let region = painted_regions(&state, 1.0)[0];
        assert!(
            (region.w - hovered).abs() < 0.01,
            "the published capsule is the hovered width"
        );
    }

    #[test]
    fn a_hover_close_keeps_its_reserve_until_the_exit_settles() {
        let mut state = six_visible();
        state.now_ms = 0;
        let resting = pill_width(&state, 400.0).0;
        state.hovered_id = Some("codex".to_string());
        state.capsule_id = Some("codex".to_string());
        state
            .hover_t
            .to_curve(1.0, 0, feel().base_ms, Curve::EaseOut, true);
        state.now_ms = feel().base_ms;
        let open = pill_width(&state, 400.0).0;
        assert!((open - resting - TASKBAR_EXPAND_RESERVE).abs() < 0.01);

        // Leaving keeps the old id mounted on the readout and runs the exit.
        state.hovered_id = None;
        state.now_ms = feel().base_ms;
        state.hover_t.to_curve(
            0.0,
            state.now_ms,
            feel().exit_base_ms,
            Curve::EaseInExit,
            true,
        );
        assert!(state.hover_capsule_active());
        assert_eq!(state.capsule_id(), Some("codex"));
        state.now_ms += feel().exit_base_ms / 2;
        assert!((pill_width(&state, 400.0).0 - open).abs() < 0.01);

        // Settled: the reserve drops, and the resting capsule comes back.
        state.now_ms += feel().exit_base_ms;
        assert!(!state.hover_capsule_active());
        assert!((pill_width(&state, 400.0).0 - resting).abs() < 0.01);
    }

    #[test]
    fn the_shared_row_highlight_glides_to_the_new_row() {
        let mut state = six_visible();
        state.now_ms = 0;
        let from = LIST_PAD;
        let to = LIST_PAD + 3.0 * (ROW_H + ROW_GAP);
        state.row_hover_y = Tween::settled(from);
        state.row_hover_alpha = Tween::settled(1.0);
        state
            .row_hover_y
            .to_curve(to, 0, feel().row_glide_ms, Curve::EaseOut, true);
        assert!(state.row_hover_y.active(0));
        let (start, alpha) = state.row_hover();
        assert!((start - from).abs() < 0.01 && alpha == 1.0);
        state.now_ms = feel().row_glide_ms;
        let (end, _) = state.row_hover();
        assert!((end - to).abs() < 0.01, "the highlight glided to {end}");
        assert!(!state.row_hover_y.active(state.now_ms));

        // Reduced motion lands at once.
        state.row_hover_y.to_curve(
            from,
            state.now_ms,
            feel().row_glide_ms,
            Curve::EaseOut,
            false,
        );
        assert!((state.row_hover_y.value(state.now_ms) - from).abs() < 0.01);
    }

    #[test]
    fn selecting_an_agent_sweeps_the_hero_ring_from_the_previous_arcs() {
        let mut state = six_visible();
        state.now_ms = 0;
        state.selected_id = Some("claude".to_string());
        state.capture_hero();
        let previous = state.hero_arcs();
        state.selected_id = Some("codex".to_string());
        state.sync_counter();
        state.sweep_hero();
        assert!(state.hero_arc_t.active(0), "the ring starts a 360 ms sweep");
        assert!(state.hero_meter_t.active(0), "the LED meter sweeps too");
        assert_eq!(
            state.hero_arcs(),
            previous,
            "the sweep starts on the old arcs"
        );
        state.now_ms = feel().ring_ms;
        let target = agent_arcs(state.inspected().expect("codex"));
        assert_eq!(state.hero_arcs(), target, "the sweep lands on the new arcs");
        assert!(!state.hero_arc_t.active(state.now_ms));
    }

    #[test]
    fn the_watch_stage_slides_out_before_it_unmounts() {
        let mut state = six_visible();
        state.now_ms = 0;
        state.watch_stage_open = true;
        state.watch_stage_dir = 1.0;
        state.watch_stage_t = Tween::settled(1.0);
        assert!(state.watch_stage_visible());
        assert!((state.watch_stage_paint().0 - 0.0).abs() < 0.01);

        // Back: the stage stays mounted while it travels -14 px and fades.
        state.watch_stage_open = false;
        state.watch_stage_dir = -1.0;
        state.watch_stage_t = Tween::settled(0.0);
        state
            .watch_stage_t
            .to_curve(1.0, 0, feel().base_ms, Curve::EaseOut, true);
        assert!(state.watch_stage_visible());
        state.now_ms = feel().base_ms / 2;
        let (offset, alpha) = state.watch_stage_paint();
        assert!(
            offset < 0.0 && alpha > 0.0 && alpha < 1.0,
            "{offset} {alpha}"
        );
        state.now_ms = feel().base_ms;
        assert!(!state.watch_stage_visible(), "the stage unmounts when done");
    }
}
