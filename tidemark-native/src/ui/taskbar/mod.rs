//! The taskbar pill and the upward `Agent quota` popover: view state and layout.
//!
//! The pill is the shipping app's warm cream capsule inside the free taskbar
//! slot, plus the popover that opens away from the bar's edge. Every size here
//! is the reference's own (commit `20253ea`: `tidemark/src/taskbar.css`,
//! `tidemark/src/quota/QuotaPanel.tsx`, `QuotaSpace.css`, `myfinder.css`), so the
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

use std::rc::Rc;

use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Hsla, Render, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::model::geometry::Rect;
use crate::model::quota::{
    agent_arcs, detail_rows, left_percent, pace_line, taskbar_inline_limits, visible_agents,
    QuotaAgent, QuotaArcs, QuotaInstant, QuotaSnapshot, QuotaState, ResetClockMode,
};
use crate::model::taskbar::{
    fit_taskbar_stack, strip_layout, taskbar_idle_hidden, Alignment, Interaction, Orientation,
    PopupSide, StackFit, StackStage, TaskbarHostSnapshot, TASKBAR_MORE_HEIGHT, TASKBAR_ROW_HEIGHT,
};
use crate::model::theme;
use crate::ui::assets::INTER_FAMILY;
pub use motion::{feel, Curve, Feel, FeelTone, Tween};

/// The pill's own identity: one warm cream capsule on every bar.
pub const PILL_TITLE: &str = "Agent quota";

/// The popover's logical width. Wide enough that `Antigravity` and
/// `Command Code` fit their label column, and that a main row's percent, its
/// reset and a hero row's `resets 5 Dec 10:46 AM` never touch each other or
/// clip.
pub const POPOVER_W: f32 = 428.0;

/// The popover's maximum height before content is clipped.
pub const POPOVER_MAX_H: f32 = 760.0;

/// The gap between the pill and the card, the reference's 8px.
pub const POPOVER_GAP: f32 = 8.0;

// The popover's own vertical rhythm. Every block below is painted at exactly
// this height, and `popover_height` sums the same numbers, so the card the
// window publishes and the card the painter fills are one measurement.
const HEADER_H: f32 = 46.0;
const ROW_H: f32 = 36.0;
const ROW_GAP: f32 = 2.0;
/// The collapsed list's `+N more` affordance: one muted line under the
/// selected row. The height model counts exactly this, so the painter and
/// the published region agree on the collapsed card.
pub(crate) const MORE_H: f32 = 22.0;
const LIST_PAD: f32 = 4.0; // top and bottom
const HERO_MARGIN: f32 = 8.0;
const HERO_PAD_Y: f32 = 14.0;
const HERO_HEAD_H: f32 = 52.0;
/// The pace verdict's own air and line: one 11.5 px verdict between the head
/// and the breakdown, counted by `hero_height` exactly when painted.
pub(crate) const PACE_MT: f32 = 8.0;
pub(crate) const PACE_H: f32 = 16.0;
const HERO_ROWS_MT: f32 = 12.0;
const HERO_ROWS_PT: f32 = 10.0;
const HERO_DIVIDER: f32 = 1.0;
const METRIC_H: f32 = 18.0;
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
const FOOTER_MARGIN: f32 = 4.0;
const FOOTER_DIVIDER: f32 = 1.0;
const FOOTER_PAD_TOP: f32 = 8.0;
const FOOTER_PAD_BOTTOM: f32 = 6.0;
const FOOTER_H: f32 = 28.0;

/// Width reserved inside the pill so one hovered mark expands inline without
/// moving the outer window or the published region. This is the widest a
/// readout gets (two columns); narrower readouts reserve only their own
/// width, so the capsule hugs the numbers.
pub const TASKBAR_EXPAND_RESERVE: f32 = 128.0;
/// One readout column plus divider, gap and pad, with room to spare: "100%"
/// at 18 px semibold under its longest label ("5 hours" at 10 px medium).
/// A fixed full reserve left a one-column readout swimming in blank space.
pub const READOUT_SINGLE_COLUMN_RESERVE: f32 = 76.0;
/// One resting mark's width: the reference's `36px` target.
pub const SEGMENT_W: f32 = theme::SEGMENT_MIN_W;
/// The capsule's own horizontal padding: `padding: 0 4px`.
pub const PILL_PAD_X: f32 = 4.0;
/// The folded-counter segment.
pub const MORE_W: f32 = 30.0;
/// The single status dot shown when even one mark does not fit.
pub const DOT_W: f32 = 22.0;
pub const CALLOUT_PAD_X: f32 = 10.0;
pub const CALLOUT_H: f32 = 40.0;
pub const CALLOUT_GAP: f32 = 6.0;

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

    /// A failed mark's quiet track: dim stone, never a usage band. A failed
    /// agent paints no fills, so a red full track read as high consumption;
    /// the stone track plus the pill's small error dot cannot.
    pub fn failed() -> Self {
        Self {
            track: alpha(theme::BRAND_STONE, 0.85),
            ..Self::light()
        }
    }

    pub fn dark() -> Self {
        Self {
            track: alpha(0xffffff, theme::CARD_DARK_TRACK_ALPHA),
            green: theme::DARK_OK,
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
    /// Fired when the popover opens, so the app can re-read stale providers.
    /// Floor-guarded by the poller: opening the popover never forces a read.
    pub on_popover_open: Option<Rc<dyn Fn()>>,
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
    /// The agent list's own disclosure: collapsed to the selected row plus a
    /// `+N more` strip until the pointer hovers the list, expanded to the
    /// full flat roster after. The card height glides between the two; rows
    /// swap instantly, never staggered.
    pub list_expanded: bool,
    /// The `+N` pin: set when the counter unfolds the list, so the rows stay
    /// unfolded while the pointer crosses the 8 px `POPOVER_GAP` hole (whose
    /// `WM_MOUSELEAVE` would otherwise refold them mid-crossing). Cleared
    /// only on a fresh open, never on close, so the exit keeps its height.
    pub list_pinned: bool,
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
    /// Readouts folding away because the pointer moved on to another mark.
    /// Each one closes on the same spring, over the same run, that opens the
    /// new readout, so the two hand the width over instead of swapping it in
    /// one frame. Restarted together, they never sum past one reserve.
    pub leaving: Vec<(String, Tween)>,
    /// 0..1 popover fade and slide. Rises on enter, tucks on exit.
    pub open_t: Tween,
    /// The selected mark's visible index, gliding between taskbar icons.
    pub selected_bar_t: Tween,
    /// The popover card's animated height, so a taller or shorter agent glides
    /// instead of teleporting while the card is bottom-anchored.
    pub card_h_t: Tween,
    /// 0..1 ring sweep from the previous reading to the new one.
    pub fill_t: Tween,
    /// The hero's remaining percentage, rolled one digit at a time. It runs on
    /// the ticker's own clock, outlasting the ring sweep so the digits settle
    /// after the ring lands.
    pub ticker_t: Tween,
    /// Arc values from the previous snapshot, so a ring sweeps from them.
    pub previous_arcs: Vec<(String, QuotaArcs)>,
    /// The control under the pointer button right now, by id.
    pub pressed_id: Option<String>,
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
            list_expanded: false,
            list_pinned: false,
            interaction: Interaction::None,
            pinned: false,
            clock_mode: ResetClockMode::Countdown,
            utc_offset_secs: 0,
            now: QuotaInstant::from_unix(0),
            window_origin: (0, 0),
            hovered_id: None,
            capsule_id: None,
            hover_t: Tween::settled(0.0),
            leaving: Vec::new(),
            open_t: Tween::settled(0.0),
            selected_bar_t: Tween::settled(0.0),
            card_h_t: Tween::settled(0.0),
            fill_t: Tween::settled(1.0),
            ticker_t: Tween::settled(0.0),
            previous_arcs: Vec::new(),
            pressed_id: None,
            refresh_started_ms: None,
            reduced_motion: false,
            now_ms: 0,
        }
    }
}

impl PillState {
    pub fn from_snapshot(snapshot: &QuotaSnapshot) -> Self {
        let mut state = Self {
            agents: snapshot.readings.clone(),
            selected_id: snapshot.readings.first().map(|agent| agent.id.clone()),
            ..Self::default()
        };
        // The first frame shows the reading itself: a popover opened later must
        // never roll up from zero.
        state.sync_ticker(false);
        state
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

    /// The used percentage behind the hero's number, which prints what is
    /// left; `None` while the reading is waiting or failed and the card shows
    /// its caption instead.
    pub fn hero_percent(&self) -> Option<f64> {
        let agent = self.inspected()?;
        matches!(agent.state, QuotaState::Ok | QuotaState::Stale)
            .then(|| agent.used_percent())
            .flatten()
    }

    /// Points the hero odometer at the selected agent's reading. `animate`
    /// starts a roll from the painted value; a fresh open and the first frame
    /// land on the number instead, so an entrance never counts up from zero.
    fn sync_ticker(&mut self, animate: bool) {
        match self.hero_percent().map(left_percent) {
            Some(target) => self.ticker_t.to_curve(
                target as f32,
                self.now_ms,
                feel().ticker_ms,
                Curve::EaseOut,
                animate && self.motion(),
            ),
            // Waiting, failed, or no agent: the card prints its own caption,
            // so the reel rests at zero until a reading arrives.
            None => self.ticker_t = Tween::settled(0.0),
        }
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

    /// True while a tween or a visible refresh indicator needs frames.
    pub fn animating(&self) -> bool {
        self.hover_t.active(self.now_ms)
            || self.leaving.iter().any(|(_, t)| t.active(self.now_ms))
            || self.fill_t.active(self.now_ms)
            || self.ticker_t.active(self.now_ms)
            || self.open_t.active(self.now_ms)
            || self.selected_bar_t.active(self.now_ms)
            || self.card_h_t.active(self.now_ms)
            || (self.popover_visible() && self.motion() && (self.refreshing() || self.any_busy()))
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

    /// Any readout still painted: the open one, or one handing its width to
    /// the next mark. The pill keeps its reserve for as long as this holds.
    pub fn readout_active(&self) -> bool {
        self.hover_capsule_active()
            || self
                .leaving
                .iter()
                .any(|(_, t)| t.value(self.now_ms) > 0.01)
    }

    /// How far `id`'s own readout is open: the entering mark follows
    /// `hover_t`, a mark that was just left follows its folding tween.
    pub fn expand_of(&self, id: &str) -> f32 {
        if self.capsule_id() == Some(id) {
            return expand_for(self);
        }
        if self.reduced_motion {
            return 0.0;
        }
        self.leaving
            .iter()
            .find(|(leaving, _)| leaving == id)
            .map_or(0.0, |(_, t)| t.value(self.now_ms).clamp(0.0, 1.0))
    }

    /// Moving from one mark to another: the open readout folds while the new
    /// one unfolds, both on the reveal spring over the same run. Every folding
    /// readout restarts from its painted value at this instant, so with one
    /// shared curve the shares always sum to at most one reserve and the
    /// published region never has to grow mid-handoff.
    pub fn hand_over_readout(&mut self, next: Option<&str>, run_ms: i64) {
        let now = self.now_ms;
        let fold = |value: f32| {
            let mut tween = Tween::settled(value);
            tween.to_curve(0.0, now, run_ms, Curve::Spring, true);
            tween
        };
        self.leaving.retain(|(_, t)| t.value(now) > 0.01);
        let Some(next) = next else {
            return;
        };
        let previous = self.capsule_id().map(str::to_string);
        if previous.as_deref() == Some(next) {
            // Back onto the mark that is already open or closing: its own
            // tween simply turns around.
            return;
        }
        // A mark the pointer just left and came back to resumes from where
        // its fold had reached instead of starting from shut.
        let incoming = match self.leaving.iter().position(|(id, _)| id == next) {
            Some(index) => self.leaving.remove(index).1.value(now),
            None => 0.0,
        };
        for (_, tween) in &mut self.leaving {
            *tween = fold(tween.value(now));
        }
        let outgoing = self.hover_t.value(now).clamp(0.0, 1.0);
        if let Some(previous) = previous {
            if outgoing > 0.01 {
                self.leaving.push((previous, fold(outgoing)));
            }
        }
        self.hover_t = Tween::settled(incoming.clamp(0.0, 1.0));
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

    /// The selected mark's visible index, which `selected_bar_t` animates.
    pub fn selected_mark_index(&self) -> f32 {
        let visible = self.visible();
        let index = self
            .selected_id
            .as_deref()
            .and_then(|id| visible.iter().position(|agent| agent.id == id))
            .unwrap_or(0);
        index as f32
    }

    /// Re-anchors the underline at the selection without travel. A refolded or
    /// reordered mark set has no meaningful previous index to glide from.
    fn snap_selected_bar(&mut self) {
        let index = self.selected_mark_index();
        self.selected_bar_t = Tween::settled(index);
    }

    /// Glides the underline from the mark it is under now to the new one.
    fn glide_selected_bar(&mut self) {
        let target = self.selected_mark_index();
        self.selected_bar_t.to_curve(
            target,
            self.now_ms,
            feel().row_glide_ms,
            Curve::EaseOut,
            self.motion(),
        );
    }

    /// The card height the painter draws this frame: the animated height while
    /// a glide runs, else the exact height of the current state.
    pub fn displayed_popover_height(&self) -> f32 {
        if self.card_h_t.active(self.now_ms) {
            self.card_h_t.value(self.now_ms)
        } else {
            popover_height(self)
        }
    }

    /// The card height the window region reserves. The region takes the taller
    /// end of the glide, so `SetWindowRgn` changes at most twice per transition
    /// (start and end) and can never clip a card that is still growing.
    pub fn region_popover_height(&self) -> f32 {
        if self.card_h_t.active(self.now_ms) {
            self.card_h_t
                .from
                .max(self.card_h_t.to)
                .max(popover_height(self))
        } else {
            popover_height(self)
        }
    }

    /// Opening plays the rise and fade only: the card starts at its true height
    /// instead of stretching out of nothing.
    fn snap_card_height(&mut self) {
        self.card_h_t = Tween::settled(popover_height(self));
    }

    /// Starts a height glide from the height painted before the action.
    ///
    /// Reversals start at the height currently painted.
    fn glide_card_height(&mut self, previous_h: f32) {
        self.glide_card_height_in(previous_h, feel().base_ms, Curve::EaseOut);
    }

    /// The list disclosure's own glide: the card travels on the fast token so
    /// a hover expand and its collapse both land inside 200 ms, on the
    /// ease-out family, retargeted from the painted height like every other
    /// reversal. No stagger, no per-row motion: the rows swap together at the
    /// glide's start and the card carries the travel.
    fn glide_list_height(&mut self, previous_h: f32) {
        self.glide_card_height_in(previous_h, feel().fast_ms, Curve::EaseOut);
    }

    fn glide_card_height_in(&mut self, previous_h: f32, duration_ms: i64, curve: Curve) {
        if !self.expanded {
            return;
        }
        let target = popover_height(self);
        if self.card_h_t.active(self.now_ms) && self.card_h_t.to == target {
            return;
        }
        self.card_h_t = Tween::settled(previous_h);
        self.card_h_t
            .to_curve(target, self.now_ms, duration_ms, curve, self.motion());
    }

    fn snapshot_arcs(&mut self) {
        self.previous_arcs = self
            .agents
            .iter()
            .map(|agent| (agent.id.clone(), self.swept_arcs(agent)))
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
        // The Win32 placement GPUI uses can activate a visible window. The
        // app shows it after adopting the no-activate style and hit region.
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// How many marks fit in the budgeted room, and what folds away.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StripFit {
    pub shown: Vec<String>,
    pub hidden: usize,
    pub dot: bool,
}

pub fn strip_fit(state: &PillState, room: f32) -> StripFit {
    let visible = state.visible();
    if visible.is_empty() {
        return StripFit {
            dot: true,
            ..Default::default()
        };
    }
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
    if PILL_PAD_X * 2.0 + MORE_W <= room {
        return StripFit {
            shown: Vec::new(),
            hidden: ids.len(),
            dot: false,
        };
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

/// Every readout's width share together: the opening one plus any still
/// folding away. The capsule's painted width follows this, so a handoff from
/// one mark to the next neither jumps nor double-counts the reserve.
pub(crate) fn total_expand(state: &PillState) -> f32 {
    if state.reduced_motion {
        return expand_for(state);
    }
    let leaving: f32 = state
        .leaving
        .iter()
        .map(|(_, t)| t.value(state.now_ms).clamp(0.0, 1.0))
        .sum();
    (expand_for(state) + leaving).clamp(0.0, 1.0)
}

pub(crate) fn resting_width(fit: &StripFit) -> f32 {
    if fit.dot {
        PILL_PAD_X * 2.0 + DOT_W + 8.0
    } else {
        PILL_PAD_X * 2.0
            + SEGMENT_W * fit.shown.len() as f32
            + if fit.hidden > 0 { MORE_W } else { 0.0 }
    }
}

/// The readout's own width for one agent: divider, gap, pad, and the widest
/// column. Two columns keep the full reserve, which already fits them; text
/// readouts keep it too, since their glyph widths are not measured here.
pub(crate) fn readout_reserve_for(agent: &QuotaAgent) -> f32 {
    let summary = taskbar_inline_limits(agent);
    if summary.items.len() == 1 {
        READOUT_SINGLE_COLUMN_RESERVE
    } else {
        TASKBAR_EXPAND_RESERVE
    }
}

/// The capsule's readout width right now: the widest of the open readout
/// and any still folding away, so a handoff never clips. Falls back to the
/// full reserve when no involved agent is still visible.
pub(crate) fn readout_reserve(state: &PillState) -> f32 {
    let visible = state.visible();
    let mut ids: Vec<&str> = state.leaving.iter().map(|(id, _)| id.as_str()).collect();
    if let Some(id) = state.capsule_id() {
        ids.push(id);
    }
    let widest = ids
        .iter()
        .filter_map(|id| visible.iter().find(|agent| agent.id.as_str() == *id))
        .map(|agent| readout_reserve_for(agent))
        .fold(0.0, f32::max);
    if widest > 0.0 {
        widest
    } else {
        TASKBAR_EXPAND_RESERVE
    }
}

pub(crate) fn widest_visible_reserve(state: &PillState) -> f32 {
    state
        .visible()
        .iter()
        .map(|agent| readout_reserve_for(agent))
        .fold(0.0, f32::max)
}

pub(crate) fn visual_capsule_width(rest: f32, width: f32, expand: f32, reserve: f32) -> f32 {
    (rest + reserve * expand.clamp(0.0, 1.0)).min(width)
}

fn vertical_fit(count: usize, height: f32) -> StackFit {
    fit_taskbar_stack(count, (height - PILL_PAD_X * 2.0).max(0.0))
}

/// The stacked rows and the shell region use the same capsule height.
fn vertical_capsule_height(fit: StackFit) -> f32 {
    if fit.stage == StackStage::Dot {
        return PILL_PAD_X * 2.0 + 8.0;
    }
    PILL_PAD_X * 2.0
        + fit.shown as f32 * TASKBAR_ROW_HEIGHT
        + if fit.hidden > 0 {
            TASKBAR_MORE_HEIGHT
        } else {
            0.0
        }
}

fn pill_hugs_right(state: &PillState) -> bool {
    let Some(slot) = state.host.slot else {
        return false;
    };
    let bar = state.host.bar_rect;
    if bar.w <= 0 {
        return false;
    }
    let slot_center = slot.x as f32 + slot.w as f32 * 0.5;
    let bar_center = bar.x as f32 + bar.w as f32 * 0.5;
    slot_center < bar_center
}

fn pill_width(state: &PillState, slot_w: f32, scale: f32, force: bool) -> (f32, StripFit, bool) {
    let fit = strip_fit(state, slot_w.max(0.0));
    let rest = resting_width(&fit);
    let inline = readout_fits(state, &fit, slot_w, scale);
    let reserve = if inline {
        if force {
            widest_visible_reserve(state)
        } else if state.readout_active() {
            readout_reserve(state)
        } else {
            0.0
        }
    } else {
        0.0
    };
    ((rest + reserve).min(slot_w.max(0.0)), fit, inline)
}

pub(crate) fn readout_fits(state: &PillState, fit: &StripFit, slot_w: f32, scale: f32) -> bool {
    if fit.dot || fit.shown.is_empty() {
        return false;
    }
    let widest = widest_visible_reserve(state);
    if widest <= 0.0 {
        return false;
    }
    if pill_hugs_right(state) {
        return false;
    }
    let px = layout_scale(scale);
    let gap = (theme::PILL_VERTICAL_INSET * 0.5 * px).round();
    let trailing = (slot_w * px).round() - gap - (resting_width(fit) * px).round();
    trailing.floor() >= (widest * px).ceil()
}

pub(crate) fn callout_wants(state: &PillState, fit: &StripFit, inline: bool) -> bool {
    if state.popover_visible() || fit.dot || fit.shown.is_empty() {
        return false;
    }
    if !state.readout_active() || inline {
        return false;
    }
    state
        .capsule_id()
        .is_some_and(|id| fit.shown.iter().any(|shown| shown == id))
}

pub(crate) fn callout_outer_width(state: &PillState) -> f32 {
    readout_reserve(state) + CALLOUT_PAD_X * 2.0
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
    if state.inspected().is_none() {
        return 0.0;
    }
    let mut height = HERO_PAD_Y * 2.0 + HERO_HEAD_H + 2.0;
    if let Some(agent) = state.inspected() {
        // The offset is taken at paint time, so a reset across a DST change can be an hour off.
        let rows = detail_rows(agent, state.now, state.clock_mode, state.utc_offset_secs);
        if pace_line(agent, &rows, state.now).is_some() {
            height += PACE_MT + PACE_H;
        }
        if !rows.is_empty() {
            height += HERO_ROWS_MT + HERO_DIVIDER + HERO_ROWS_PT + metric_block_height(&rows);
        }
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
            if let Some(help) = agent.help.as_deref() {
                // The fix-it line under the reason, painted only when it says
                // something the reason does not. Same wrap math as the reason.
                if Some(help) != agent.err.as_deref() {
                    let lines = wrapped_lines(help, ERR_CHARS) as f32;
                    notes += 4.0 + (lines * TEXT_LINE_H).max(NOTE_H);
                }
            }
            if agent.last_good_instant().is_some() {
                notes += 4.0 + NOTE_H;
            }
            height += notes;
        }
        height += WATCH_MARGIN + WATCH_ROW_H;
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

/// The popover card's logical width.
pub const fn popover_width() -> f32 {
    POPOVER_W
}

/// The popover card's logical height for the current state.
pub fn popover_height(state: &PillState) -> f32 {
    let body = list_height(state) + HERO_MARGIN + hero_height(state);
    // The footer's own margin, divider, top pad, row, and bottom pad.
    let total = 2.0 + HEADER_H + body + footer_height();
    total.clamp(120.0, POPOVER_MAX_H)
}

/// Rows this popover hides while collapsed: every visible agent but the
/// selected one. Zero means one row and no `+N more`, so a single-agent
/// roster never collapses.
pub fn hidden_list_count(state: &PillState) -> usize {
    state.visible().len().saturating_sub(1)
}

/// The list block's height: the full flat roster expanded, or the selected
/// row plus the `+N more` affordance collapsed. A stale selected row keeps
/// its subline either way, so the collapsed row and the painter agree.
fn list_height(state: &PillState) -> f32 {
    let visible = state.visible();
    let count = visible.len();
    if count == 0 {
        return 48.0;
    }
    if state.list_expanded || count == 1 {
        // A stale row paints its state subline under the main
        // line, so the list sums per-row heights instead of a fixed count.
        let rows_h: f32 = visible
            .iter()
            .map(|agent| ROW_H + popover::row_extra_height(agent, state.now, state.utc_offset_secs))
            .sum();
        return rows_h + count.saturating_sub(1) as f32 * ROW_GAP + LIST_PAD * 2.0;
    }
    let selected_h = state.selected().map_or(ROW_H, |agent| {
        ROW_H + popover::row_extra_height(agent, state.now, state.utc_offset_secs)
    });
    selected_h + ROW_GAP + MORE_H + LIST_PAD * 2.0
}

fn footer_height() -> f32 {
    FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM
}

struct Layout {
    pill: Rect,
    popover: Option<Rect>,
    callout: Option<Rect>,
    fit: StripFit,
    inline: bool,
    orientation: Orientation,
    popup: PopupSide,
    strip_room: f32,
}
fn layout_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

struct PillSolve {
    pill: Rect,
    rest_px: f32,
    fit: StripFit,
    inline: bool,
    orientation: Orientation,
    popup: PopupSide,
    strip_room: f32,
}

fn solve_pill_rect(state: &PillState, scale: f32, force_hover_reserve: bool) -> Option<PillSolve> {
    let slot = state.host.slot?;
    let scale = layout_scale(scale);
    let slot_w = slot.w as f32 / scale;
    let slot_h = slot.h as f32 / scale;
    let (width, fit, inline) = pill_width(state, slot_w, scale, force_hover_reserve);
    // Vertical bars stack marks: the capsule is the stacked content, centred
    // in the slot, never the whole free span. Horizontal bars fill the slot
    // height and lay the capsule along it.
    let pill_w_px = (width * scale).round().min(slot.w as f32);
    let laid = if state.host.edge.is_horizontal() {
        strip_layout(
            state.host.edge,
            slot,
            (pill_w_px, slot.h as f32),
            Alignment::Center,
        )
    } else {
        let stack = vertical_fit(state.visible().len(), slot_h);
        let capsule_h = vertical_capsule_height(stack).min(slot_h.max(0.0));
        strip_layout(
            state.host.edge,
            slot,
            (slot.w as f32, capsule_h * scale),
            Alignment::Center,
        )
    };
    let mut anchor = laid.anchor;
    let rest = resting_width(&fit);
    let rest_px = (rest * scale).round().min(slot.w as f32);
    if laid.orientation == Orientation::Horizontal {
        let gap = (theme::PILL_VERTICAL_INSET * 0.5 * scale).round() as i32;
        let pill_w = pill_w_px.round() as i32;
        let max_left = slot.right() - pill_w;
        let target = if pill_hugs_right(state) {
            slot.right() - gap - pill_w
        } else {
            slot.x + gap
        };
        anchor.x = target.clamp(slot.x, max_left.max(slot.x));
    }
    // `height: calc(100% - 10px)`: 5px of bar on each side of the capsule.
    let inset = (theme::PILL_VERTICAL_INSET * 0.5) * scale;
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
    Some(PillSolve {
        pill,
        rest_px,
        fit,
        inline,
        orientation: laid.orientation,
        popup: laid.popup,
        strip_room: if laid.orientation == Orientation::Horizontal {
            slot_w
        } else {
            slot_h
        },
    })
}

fn solve_popover_rect(
    state: &PillState,
    scale: f32,
    pill: Rect,
    rest_px: f32,
    orientation: Orientation,
    popup: PopupSide,
    logical_height: f32,
) -> Rect {
    let margin = 8.0 * scale;
    let gap = POPOVER_GAP * scale;
    let monitor = state.host.monitor;
    let bar = state.host.bar_rect;
    let mut card_w = POPOVER_W * scale;
    let mut card_h = logical_height * scale;
    let have_monitor = monitor.w > 0 && monitor.h > 0;
    if have_monitor {
        card_w = card_w.min((monitor.w as f32 - margin * 2.0).max(1.0));
        card_h = card_h.min((monitor.h as f32 - margin * 2.0).max(1.0));
        match popup {
            PopupSide::Up => {
                card_h = card_h.min((pill.y - monitor.y as f32 - margin - gap).max(1.0))
            }
            PopupSide::Down => {
                card_h =
                    card_h.min((monitor.bottom() as f32 - margin - pill.bottom() - gap).max(1.0))
            }
            PopupSide::Left => {
                card_w = card_w.min((pill.x - monitor.x as f32 - margin - gap).max(1.0))
            }
            PopupSide::Right => {
                card_w = card_w.min((monitor.right() as f32 - margin - pill.right() - gap).max(1.0))
            }
        }
    }
    let (mut left, mut top) = match popup {
        PopupSide::Up => (pill.x + rest_px * 0.5 - card_w * 0.5, pill.y - card_h - gap),
        PopupSide::Down => (pill.x, pill.bottom() + gap),
        PopupSide::Left => (pill.x - card_w - gap, pill.y),
        PopupSide::Right => (pill.right() + gap, pill.y),
    };
    // Without monitor data the bar can bound its long axis only. Its
    // thickness says nothing about the available popup space.
    let bounds = if have_monitor { monitor } else { bar };
    if have_monitor || orientation == Orientation::Horizontal {
        let low = bounds.x as f32 + margin;
        left = left.clamp(low, (bounds.right() as f32 - margin - card_w).max(low));
    }
    if have_monitor || orientation == Orientation::Vertical {
        let low = bounds.y as f32 + margin;
        top = top.clamp(low, (bounds.bottom() as f32 - margin - card_h).max(low));
    }
    Rect::new(left, top, card_w, card_h)
}

fn solve_callout_rect(
    state: &PillState,
    scale: f32,
    pill: Rect,
    fit: &StripFit,
    orientation: Orientation,
    popup: PopupSide,
) -> Option<Rect> {
    if orientation != Orientation::Horizontal {
        return None;
    }
    if popup != PopupSide::Up && popup != PopupSide::Down {
        return None;
    }
    let id = state.capsule_id()?;
    let pos = fit.shown.iter().position(|shown| shown == id)?;
    let offset = (PILL_PAD_X - 1.0) + pos as f32 * SEGMENT_W + 5.0 + theme::RING_SIZE * 0.5;
    let center = pill.x + offset * scale;
    let w = (callout_outer_width(state) * scale).ceil().max(1.0);
    let h = (CALLOUT_H * scale).ceil().max(1.0);
    let x = (center - w * 0.5).round();
    let gap = CALLOUT_GAP * scale;
    let y = match popup {
        PopupSide::Up => pill.y - gap - h,
        PopupSide::Down => pill.bottom() + gap,
        _ => return None,
    };
    let mut rect = Rect::new(x, y, w, h);
    let monitor = state.host.monitor;
    if monitor.w > 0 && monitor.h > 0 {
        let margin = 8.0 * scale;
        rect.x = rect.x.clamp(
            monitor.x as f32 + margin,
            (monitor.right() as f32 - margin - w).max(monitor.x as f32 + margin),
        );
        rect.y = rect.y.clamp(
            monitor.y as f32 + margin,
            (monitor.bottom() as f32 - margin - h).max(monitor.y as f32 + margin),
        );
    }
    Some(rect)
}

fn solve_layout(state: &PillState, scale: f32) -> Option<Layout> {
    let scale = layout_scale(scale);
    let solved = solve_pill_rect(state, scale, false)?;
    // The region reserves the taller end of a height glide, so the card's
    // published rect stays put while the paint inside it grows or shrinks.
    let popover = state.popover_visible().then(|| {
        solve_popover_rect(
            state,
            scale,
            solved.pill,
            solved.rest_px,
            solved.orientation,
            solved.popup,
            state.region_popover_height(),
        )
    });
    let callout = if popover.is_some() {
        None
    } else if callout_wants(state, &solved.fit, solved.inline) {
        solve_callout_rect(
            state,
            scale,
            solved.pill,
            &solved.fit,
            solved.orientation,
            solved.popup,
        )
    } else {
        None
    };

    Some(Layout {
        pill: solved.pill,
        popover,
        callout,
        fit: solved.fit,
        inline: solved.inline,
        orientation: solved.orientation,
        popup: solved.popup,
        strip_room: solved.strip_room,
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
        // Capture the card the painter is showing before the readings land, so
        // a new banked-reset line or failure reason glides instead of jumping.
        self.state.now_ms = unix_now_ms();
        let previous_h = self.state.displayed_popover_height();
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
        self.state.selected_id = self.state.selected().map(|agent| agent.id.clone());
        mark_data_complete(&self.state.agents);
        // A new reading rolls from the number on screen to the new one.
        self.state.sync_ticker(true);
        // A refolded mark set has no meaningful previous underline index, and
        // the card may have grown or shrunk under the new reading.
        self.state.snap_selected_bar();
        self.state.glide_card_height(previous_h);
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

    pub fn set_window_origin(&mut self, origin: (i32, i32), cx: &mut Context<Self>) {
        if self.state.window_origin != origin {
            self.state.window_origin = origin;
            cx.notify();
        }
    }

    pub fn set_reduced_motion(&mut self, reduced: bool) {
        if self.state.reduced_motion != reduced {
            self.state.reduced_motion = reduced;
            // Every scalar lands on the value it was heading for: reduced
            // motion removes travel, not the arrival.
            self.state.hover_t = Tween::settled(self.state.hover_t.to);
            self.state.leaving.clear();
            self.state.open_t = Tween::settled(self.state.open_t.to);
            self.state.fill_t = Tween::settled(1.0);
            self.state.selected_bar_t = Tween::settled(self.state.selected_bar_t.to);
            self.state.card_h_t = Tween::settled(self.state.card_h_t.to);
            self.state.ticker_t = Tween::settled(self.state.ticker_t.to);
        }
    }

    pub fn set_preferences(&mut self, hidden: Vec<String>, pinned: bool, cx: &mut Context<Self>) {
        if self.state.hidden != hidden || self.state.pinned != pinned {
            self.state.now_ms = unix_now_ms();
            let previous_h = self.state.displayed_popover_height();
            let geometry = self.state.hidden != hidden;
            self.state.hidden = hidden;
            self.state.selected_id = self.state.selected().map(|agent| agent.id.clone());
            self.state.pinned = pinned;
            if geometry {
                // Hiding an agent refolds the marks, moving geometry without a
                // select.
                self.state.snap_selected_bar();
                self.state.glide_card_height(previous_h);
                self.changed();
            }
            cx.notify();
        }
    }

    /// The pointer left the pill's window. GPUI only flips its window-level
    /// hover on `WM_MOUSELEAVE`; an element's `on_hover(false)` needs a mouse
    /// move outside it, and the window region sends none once the pointer is
    /// off the pill. Without this the hover readout stayed open forever, and
    /// the next hover had nothing left to animate.
    pub fn pointer_left(&mut self, cx: &mut Context<Self>) {
        self.set_hovered(None, cx);
        self.set_pressed(None, cx);
        self.set_interaction(Interaction::None, cx);
        // The pointer is off the window, so no element hover can fire after
        // this: the list folds without waiting for a mouse move that never
        // comes, the same reason the hover readout needs this path.
        self.set_list_expanded(false, cx);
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
        self.set_expanded_with(expanded, false, cx);
    }

    /// The `+N` counter opens through here with `unfold` set: the list lands
    /// unfolded and pinned before the height snap, so the card opens at its
    /// final unfolded height with only the rise and fade playing.
    fn set_expanded_with(&mut self, expanded: bool, unfold: bool, cx: &mut Context<Self>) {
        if self.state.expanded == expanded {
            return;
        }
        self.state.now_ms = unix_now_ms();
        if expanded && !self.state.popover_visible() {
            // Every open starts collapsed: the hover target is the selected
            // row plus `+N more`, and the snap below measures that card.
            // A `+N` open instead lands unfolded and pinned, so the snap
            // below already measures the full roster.
            self.state.list_expanded = unfold;
            self.state.list_pinned = unfold;
            // Roll the hero odometer in from zero whenever the popover first
            // appears; reduced motion still lands straight on the reading.
            self.state.ticker_t = Tween::settled(0.0);
            self.state.sync_ticker(true);
        } else if expanded && unfold {
            // Reopening mid-close: the fresh branch above did not run, so pin
            // the unfolded list here, still ahead of the snap below.
            self.state.list_expanded = true;
            self.state.list_pinned = true;
        }
        self.state.expanded = expanded;
        let tokens = feel();
        // Reduced motion uses only a short fade.
        let reduced = self.state.reduced_motion;
        if expanded {
            // A fresh open starts at its true height: the rise and fade are the
            // only motion, not a stretch out of nothing.
            self.state.snap_card_height();
            self.state.open_t.to_curve(
                1.0,
                self.state.now_ms,
                if reduced {
                    tokens.fast_ms
                } else {
                    tokens.base_ms
                },
                if reduced {
                    Curve::EaseFade
                } else {
                    Curve::EaseOut
                },
                true,
            );
        } else {
            self.state.open_t.to_curve(
                0.0,
                self.state.now_ms,
                if reduced {
                    tokens.fast_ms
                } else {
                    tokens.exit_base_ms
                },
                if reduced {
                    Curve::EaseFade
                } else {
                    Curve::EaseInExit
                },
                true,
            );
        }
        if expanded {
            // A guarded re-read of stale providers: the poller skips every
            // reading fresher than its floor, so opening the popover can never
            // force a read or trip a 429.
            if let Some(hook) = self.hooks.on_popover_open.clone() {
                hook();
            }
        }
        self.changed();
        cx.notify();
    }

    /// Folds or unfolds the agent list. The rows swap at once on the click
    /// frame — no stagger — and the card glides to its new height, retargeted
    /// from whatever height is painted when the pointer reverses mid-flight.
    /// A single visible agent has nothing to disclose, so the flag lands
    /// without a glide. Reduced motion snaps the card to the new height.
    pub fn set_list_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        // A `+N`-pinned list never folds: the pointer crosses the 8 px gap
        // hole on its way to the folded rows, and that `WM_MOUSELEAVE` fold
        // would collapse the list under the pointer mid-crossing.
        if !expanded && self.state.list_pinned {
            return;
        }
        if self.state.list_expanded == expanded {
            return;
        }
        self.state.now_ms = unix_now_ms();
        let previous_h = self.state.displayed_popover_height();
        self.state.list_expanded = expanded;
        self.state.glide_list_height(previous_h);
        self.changed();
        cx.notify();
    }

    /// Selecting a provider never touches the clock; the caller decides
    /// whether the popover opens or closes.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.selected_id.as_deref() == Some(id) {
            return;
        }
        self.state.now_ms = unix_now_ms();
        let previous_h = self.state.displayed_popover_height();
        self.state.selected_id = Some(id.to_string());
        self.state.glide_selected_bar();
        // Another agent's reading rolls the hero's number from the one that
        // was painted, so the card never swaps digits between frames.
        self.state.sync_ticker(true);
        // A different agent can carry a different hero: another banked-reset
        // line, another failure reason, another number of metric rows. The
        // rendered frame republishes the region, so a taller card is never
        // sliced by the previous agent's region.
        self.state.glide_card_height(previous_h);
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

    /// Clicking an agent mark (or its inline hover readout) on the taskbar pill:
    /// - Popover closed: selects that agent and opens the popover showing it.
    /// - Popover open on another agent: switches directly to that agent (rolling
    ///   the hero number and gliding the underline and card height).
    /// - Popover open on the same agent: closes the popover.
    pub fn agent_clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.state.expanded && self.state.selected_id.as_deref() == Some(id) {
            self.set_expanded(false, cx);
            return;
        }
        let was_visible = self.state.popover_visible();
        if self.state.selected_id.as_deref() != Some(id) {
            self.state.now_ms = unix_now_ms();
            let previous_h = self.state.displayed_popover_height();
            self.state.selected_id = Some(id.to_string());
            self.state.glide_selected_bar();
            self.state.sync_ticker(was_visible);
            if was_visible {
                self.state.glide_card_height(previous_h);
            }
        }
        if !self.state.expanded {
            self.set_expanded(true, cx);
        } else {
            self.changed();
            cx.notify();
        }
    }

    /// Clicking the folded `+N` counter: `+N` means "show me the rest".
    /// - Popover open and pinned: the list already shows the rest, so close.
    /// - Popover open, not pinned: unfold the list and pin it; stays open.
    /// - Popover closed or still closing: open with the list already unfolded
    ///   and pinned, so the card opens at its final height.
    pub fn more_clicked(&mut self, cx: &mut Context<Self>) {
        if self.state.expanded && self.state.list_pinned {
            self.set_expanded(false, cx);
            return;
        }
        if self.state.expanded {
            // Open but folded or hover-unfolded: pin first, then unfold. The
            // pin only blocks folds, so unfolding through it always glides.
            self.state.list_pinned = true;
            if !self.state.list_expanded {
                self.set_list_expanded(true, cx);
            } else {
                self.changed();
                cx.notify();
            }
            return;
        }
        self.set_expanded_with(true, true, cx);
    }

    /// A mark's hover: opens on the entrance curve, closes on the exit curve.
    /// The id stays set while the capsule collapses, so the readout keeps its
    /// width until the close has actually finished.
    pub fn set_hovered(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.state.hovered_id == id {
            return;
        }
        let tokens = feel();
        self.state.now_ms = unix_now_ms();
        if !self.state.reduced_motion {
            self.state
                .hand_over_readout(id.as_deref(), tokens.reveal_ms);
        }
        if id.is_some() {
            // The readout stays mounted on this id while the capsule closes.
            self.state.capsule_id = id.clone();
        }
        self.state.hovered_id = id.clone();
        if id.is_some() {
            self.state.hover_t.to_curve(
                1.0,
                self.state.now_ms,
                tokens.reveal_ms,
                Curve::Spring,
                !self.state.reduced_motion,
            );
        } else {
            self.state.hover_t.to_curve(
                0.0,
                self.state.now_ms,
                tokens.reveal_exit_ms,
                Curve::Spring,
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

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hook) = self.hooks.on_open_settings.clone() {
            hook(window, cx);
        }
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(_slot) = self.state.host.slot else {
            return div().size_full().into_any_element();
        };
        let scale = layout_scale(self.state.host.scale);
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
            self.vertical_strip(pill_w, pill_h, layout.strip_room, cx)
        } else {
            self.horizontal_strip(pill_w, pill_h, &layout.fit, layout.inline, cx)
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
            // The region keeps the taller end of a height glide. The card is
            // bottom-anchored inside it for an upward popover, so its bottom
            // edge stays welded to the pill gap while its top edge travels.
            let box_h = card.h / scale;
            let displayed_h = self
                .state
                .displayed_popover_height()
                .clamp(1.0, box_h.max(1.0));
            let mut holder = div()
                .absolute()
                .left(px(to_local(card.x, origin_x)))
                .top(px(top))
                .w(px(card.w / scale))
                .h(px(box_h))
                .flex()
                .flex_col()
                .opacity(fade);
            holder = match layout.popup {
                PopupSide::Up => holder.justify_end(),
                PopupSide::Down => holder.justify_start(),
                _ => holder.justify_start(),
            };
            root = root.child(holder.child(self.popover(card.w / scale, displayed_h, cx)));
        } else if let Some(callout) = layout.callout {
            if let Some(id) = self.state.capsule_id().map(str::to_string) {
                if let Some(agent) = self.state.visible().iter().find(|agent| agent.id == id) {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(to_local(callout.x, origin_x)))
                            .top(px(to_local(callout.y, origin_y)))
                            .child(self.callout(agent)),
                    );
                }
            }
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
    } else if let Some(callout) = layout.callout {
        regions.push(callout);
    }
    regions
}

pub fn window_envelope(state: &PillState, scale: f32) -> Option<Rect> {
    let scale = layout_scale(scale);
    // On a cold start before the first snapshot arrives, budget for the full
    // non-hidden roster so the first snapshot does not force a resize.
    let roster_budget = crate::model::quota::QUOTA_AGENT_IDS
        .len()
        .saturating_sub(state.hidden.len());
    let mut budget_state;
    let effective = if state.agents.is_empty() && roster_budget > 0 {
        budget_state = state.clone();
        budget_state.agents = crate::model::quota::QUOTA_AGENT_IDS
            .iter()
            .map(|id| QuotaAgent::waiting(id))
            .collect();
        &budget_state
    } else {
        state
    };

    let solved = solve_pill_rect(effective, scale, true)?;
    let card = solve_popover_rect(
        effective,
        scale,
        solved.pill,
        solved.rest_px,
        solved.orientation,
        solved.popup,
        POPOVER_MAX_H,
    );

    let pad = (4.0 * scale).ceil();
    let mut min_x = solved.pill.x.min(card.x).floor() - pad;
    let mut min_y = solved.pill.y.min(card.y).floor() - pad;
    let mut max_x = solved.pill.right().max(card.right()).ceil() + pad;
    let mut max_y = solved.pill.bottom().max(card.bottom()).ceil() + pad;
    if solved.orientation == Orientation::Horizontal
        && (solved.popup == PopupSide::Up || solved.popup == PopupSide::Down)
    {
        let slot_w = match effective.host.slot {
            Some(slot) => slot.w as f32 / scale,
            None => 0.0,
        };
        let fit = strip_fit(effective, slot_w);
        if !fit.dot && !fit.shown.is_empty() && !readout_fits(effective, &fit, slot_w, scale) {
            let outer = widest_visible_reserve(effective) + CALLOUT_PAD_X * 2.0;
            let w = (outer * scale).ceil();
            let h = (CALLOUT_H * scale).ceil();
            let gap = CALLOUT_GAP * scale;
            for pos in [0, fit.shown.len().saturating_sub(1)] {
                let offset =
                    (PILL_PAD_X - 1.0) + pos as f32 * SEGMENT_W + 5.0 + theme::RING_SIZE * 0.5;
                let center = solved.pill.x + offset * scale;
                let x = center - w * 0.5;
                let y = match solved.popup {
                    PopupSide::Up => solved.pill.y - gap - h,
                    _ => solved.pill.bottom() + gap,
                };
                min_x = min_x.min(x.floor() - pad);
                min_y = min_y.min(y.floor() - pad);
                max_x = max_x.max((x + w).ceil() + pad);
                max_y = max_y.max((y + h).ceil() + pad);
            }
        }
    }

    let monitor = state.host.monitor;
    if monitor.w > 0 && monitor.h > 0 {
        min_x = min_x.max(monitor.x as f32);
        min_y = min_y.max(monitor.y as f32);
        max_x = max_x.min(monitor.right() as f32);
        max_y = max_y.min(monitor.bottom() as f32);
    }

    Some(Rect::new(
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    ))
}

/// True when `outer` contains `inner` within half a physical pixel on every edge.
pub fn rect_contains(outer: Rect, inner: Rect) -> bool {
    const EPS: f32 = 0.5;
    inner.x >= outer.x - EPS
        && inner.y >= outer.y - EPS
        && inner.right() <= outer.right() + EPS
        && inner.bottom() <= outer.bottom() + EPS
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
    use gpui::{Entity, TestAppContext};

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
            // Generous bounds so legacy layout tests read the unclamped solve;
            // dedicated matrix tests below pin tight and offset monitors.
            monitor: TaskbarBox::new(-3840, -2160, 7680, 4320),
            scale,
            ..TaskbarHostSnapshot::default()
        }
    }

    fn host_in(
        edge: TaskbarEdge,
        slot: TaskbarBox,
        bar: TaskbarBox,
        monitor: TaskbarBox,
        scale: f32,
    ) -> TaskbarHostSnapshot {
        TaskbarHostSnapshot {
            edge,
            bar_rect: bar,
            slot: Some(slot),
            monitor,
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
    fn cycling_marks_includes_failed_agents_and_stays_in_the_current_view() {
        let mut state = six_visible();
        let ids: Vec<_> = state.visible().iter().map(|a| a.id.clone()).collect();
        for id in ids.iter().skip(1).chain(ids.iter().take(1)) {
            state.cycle();
            assert_eq!(state.selected_id.as_ref(), Some(id));
            assert!(!state.expanded);
        }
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
    fn the_capsule_takes_the_hover_reserve_only_while_a_readout_is_open() {
        let mut state = six_visible();
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        let resting = pill_width(&state, 900.0, 1.0, false).0;
        assert!(
            (resting - (PILL_PAD_X * 2.0 + SEGMENT_W * 6.0)).abs() < 0.01,
            "the resting capsule hugs its six marks: {resting}"
        );
        // Opendesign has one short column ("Left"), so the capsule funds only it.
        state.hovered_id = Some("opendesign".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 900.0, 1.0, false).0;
        assert!(
            (hovered - (resting + READOUT_SINGLE_COLUMN_RESERVE)).abs() < 0.01,
            "hovering a one-column readout adds only its own width"
        );
        // An expanded mark is still inside the published capsule.
        let regions = painted_regions(&state, 1.0);
        assert_eq!(regions.len(), 1);
        assert!((regions[0].w - hovered).abs() < 0.01);
        // Codex has two columns, so it keeps the full reserve.
        state.hovered_id = Some("codex".to_string());
        let hovered = pill_width(&state, 900.0, 1.0, false).0;
        assert!(
            (hovered - (resting + TASKBAR_EXPAND_RESERVE)).abs() < 0.01,
            "hovering a two-column readout keeps the full reserve"
        );
    }

    #[test]
    fn one_column_readouts_reserve_only_their_own_width() {
        let mut one = QuotaAgent::waiting("one");
        one.state = QuotaState::Ok;
        one.used = Some(6.0);
        assert_eq!(readout_reserve_for(&one), READOUT_SINGLE_COLUMN_RESERVE);
        let mut two = QuotaAgent::waiting("two");
        two.state = QuotaState::Ok;
        two.buckets = vec![
            QuotaWindow {
                label: "5h".into(),
                used: 6.0,
            },
            QuotaWindow {
                label: "week".into(),
                used: 40.0,
            },
        ];
        assert_eq!(readout_reserve_for(&two), TASKBAR_EXPAND_RESERVE);
        // Text readouts keep the full reserve: glyph widths are not measured.
        assert_eq!(
            readout_reserve_for(&QuotaAgent::waiting("waiting")),
            TASKBAR_EXPAND_RESERVE
        );
    }

    #[test]
    fn moving_between_marks_hands_the_readout_over_on_one_spring() {
        let run = feel().reveal_ms;
        let mut state = PillState {
            hovered_id: Some("claude".into()),
            capsule_id: Some("claude".into()),
            hover_t: Tween::settled(1.0),
            ..PillState::default()
        };
        // What `set_hovered` does around the handoff.
        let hover = |state: &mut PillState, id: &str, now: i64| {
            state.now_ms = now;
            state.hand_over_readout(Some(id), run);
            state.capsule_id = Some(id.into());
            state.hovered_id = Some(id.into());
            state.hover_t.to_curve(1.0, now, run, Curve::Spring, true);
        };
        hover(&mut state, "codex", 0);
        // Claude folds while Codex unfolds; together they hold one reserve,
        // so the capsule's width and the published region never jump.
        let mut last_claude = 1.0;
        for step in 0..=20 {
            state.now_ms = run * step / 20;
            let claude = state.expand_of("claude");
            let codex = state.expand_of("codex");
            assert!(claude <= last_claude + 1e-4, "claude reopened at {step}");
            assert!(
                (claude + codex - 1.0).abs() < 1e-3,
                "shares {claude} + {codex}"
            );
            assert!((total_expand(&state) - 1.0).abs() < 1e-3);
            assert!(state.readout_active());
            last_claude = claude;
        }
        assert!(state.expand_of("claude") < 0.01);
        assert!((state.expand_of("codex") - 1.0).abs() < 1e-3);

        // Back to Claude halfway through a second handoff: it resumes from
        // its own fold instead of starting shut, and the sum still holds.
        hover(&mut state, "copilot", run);
        let mid = run + run / 4;
        state.now_ms = mid;
        let copilot_mid = state.expand_of("copilot");
        hover(&mut state, "copilot", mid);
        hover(&mut state, "codex", mid);
        assert!((state.expand_of("codex") - (1.0 - copilot_mid)).abs() < 0.02);
        for step in 0..=10 {
            state.now_ms = mid + run * step / 10;
            let sum = state.expand_of("codex") + state.expand_of("copilot");
            assert!(sum <= 1.0 + 1e-3, "sum {sum} at {step}");
        }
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
    fn busy_readers_only_spin_in_a_visible_popover_when_motion_is_enabled() {
        let mut state = six_visible();
        state.agents[0].busy = true;
        assert!(!state.animating());
        state.expanded = true;
        assert!(state.animating());
        state.reduced_motion = true;
        assert!(!state.animating());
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
        state.list_expanded = true;
        let rows = state.visible().len() as f32 * (ROW_H + ROW_GAP) - ROW_GAP + LIST_PAD * 2.0;
        let footer = FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM;
        assert_eq!(
            popover_height(&state),
            2.0 + HEADER_H + rows + HERO_MARGIN + hero_height(&state) + footer
        );

        // A hero card with two metric rows carries its head, both rows, and the
        // watch row without overrunning the card.
        let hero = hero_height(&state);
        let expected = HERO_PAD_Y * 2.0 + HERO_HEAD_H + WATCH_MARGIN + WATCH_ROW_H;
        assert!(hero >= expected, "hero {hero} < {expected}");
    }

    #[test]
    fn the_collapsed_list_is_the_selected_row_plus_more() {
        let mut state = six_visible();
        state.expanded = true;
        assert!(!state.list_expanded, "a fresh popover starts collapsed");
        assert_eq!(hidden_list_count(&state), 5);
        let selected_extra = popover::row_extra_height(
            state.selected().expect("selected"),
            state.now,
            state.utc_offset_secs,
        );
        let list = ROW_H + selected_extra + ROW_GAP + MORE_H + LIST_PAD * 2.0;
        let footer = FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM;
        let expected = (2.0 + HEADER_H + list + HERO_MARGIN + hero_height(&state) + footer)
            .clamp(120.0, POPOVER_MAX_H);
        assert!((popover_height(&state) - expected).abs() < 0.01);

        state.list_expanded = true;
        let expanded = popover_height(&state);
        assert!(
            expanded > expected,
            "the full roster is taller than the strip"
        );
        assert!(expanded <= POPOVER_MAX_H);
    }

    #[test]
    fn a_single_agent_has_no_more_strip_and_never_collapses() {
        let mut one = six_visible();
        one.hidden = QUOTA_AGENT_IDS[1..]
            .iter()
            .map(|id| id.to_string())
            .collect();
        one.expanded = true;
        assert_eq!(hidden_list_count(&one), 0);
        one.list_expanded = true;
        let unfolded = popover_height(&one);
        one.list_expanded = false;
        assert!(
            (popover_height(&one) - unfolded).abs() < 1e-3,
            "one row is one row either way: no `+0 more`"
        );
    }

    #[test]
    fn a_failed_selected_agent_keeps_its_flat_row_collapsed() {
        let mut state = six_visible();
        state.expanded = true;
        state.selected_id = Some("claude".to_string());
        {
            let claude = state
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.state = QuotaState::Failed;
            claude.err = Some("kiro-cli isn't installed or isn't on PATH.".to_string());
            claude.used = None;
        }
        // A failed row prints its reason on the main line and paints no
        // subline, so the collapsed strip is one flat row plus `+N more`.
        assert_eq!(
            state.selected().expect("selected").state,
            QuotaState::Failed
        );
        let list = ROW_H + ROW_GAP + MORE_H + LIST_PAD * 2.0;
        let footer = FOOTER_MARGIN + FOOTER_DIVIDER + FOOTER_PAD_TOP + FOOTER_H + FOOTER_PAD_BOTTOM;
        let expected = (2.0 + HEADER_H + list + HERO_MARGIN + hero_height(&state) + footer)
            .clamp(120.0, POPOVER_MAX_H);
        assert!((popover_height(&state) - expected).abs() < 0.01);
    }

    #[test]
    fn the_list_glide_retargets_from_the_painted_height() {
        let mut state = six_visible();
        state.expanded = true;
        state.list_expanded = true;
        state.now_ms = 0;
        state.snap_card_height();
        let expanded_h = popover_height(&state);

        // Start folding, then reverse mid-flight: the return starts where the
        // collapse had painted, never from a settled end.
        let previous_h = state.displayed_popover_height();
        state.list_expanded = false;
        state.glide_list_height(previous_h);
        let collapsed_h = popover_height(&state);
        assert!(state.card_h_t.active(0));
        assert_eq!(state.card_h_t.duration_ms, feel().fast_ms);
        assert!(feel().fast_ms < 200, "the disclosure lands inside 200 ms");
        state.now_ms = feel().fast_ms / 2;
        let mid = state.displayed_popover_height();
        assert!(
            mid < expanded_h && mid > collapsed_h,
            "mid-flight height {mid}"
        );
        let resume_from = state.displayed_popover_height();
        state.list_expanded = true;
        state.glide_list_height(resume_from);
        assert!(
            (state.card_h_t.from - mid).abs() < 1e-3,
            "resumed from {mid}, not a settled end"
        );
        state.now_ms += feel().fast_ms;
        assert!((state.displayed_popover_height() - expanded_h).abs() < 0.01);
        assert!(!state.card_h_t.active(state.now_ms));

        // Reduced motion snaps: the arrival lands, travel never starts.
        state.reduced_motion = true;
        state.now_ms += 1;
        let settled = state.displayed_popover_height();
        state.list_expanded = false;
        state.glide_list_height(settled);
        assert!(!state.card_h_t.active(state.now_ms));
        assert!((state.displayed_popover_height() - popover_height(&state)).abs() < 0.01);
    }

    #[gpui::test]
    async fn opening_starts_collapsed_and_leaving_the_panel_folds(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| {
            pill.set_list_expanded(true, cx);
            pill.set_expanded(true, cx);
        });
        assert!(
            !pill.read_with(cx, |pill, _| pill.state().list_expanded),
            "every open starts on the selected row plus `+N more`"
        );
        pill.update(cx, |pill, cx| pill.set_list_expanded(true, cx));
        assert!(pill.read_with(cx, |pill, _| pill.state().list_expanded));
        pill.update(cx, |pill, cx| pill.pointer_left(cx));
        assert!(
            !pill.read_with(cx, |pill, _| pill.state().list_expanded),
            "leaving the window folds the list without a mouse move"
        );
    }

    #[test]
    fn the_hover_reserve_is_exactly_the_readout_it_funds() {
        let mut state = six_visible();
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        let resting = pill_width(&state, 900.0, 1.0, false).0;
        state.hovered_id = Some("codex".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 900.0, 1.0, false).0;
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
            state.utc_offset_secs,
        );
        assert!(popover::group_metric_rows(&rows).is_some());
        // Two headers over two short rows each, one group gap between them.
        let block = GROUP_HEAD_H * 2.0 + GROUP_GAP + 4.0 * (METRIC_GAP + METRIC_H);
        assert!((metric_block_height(&rows) - block).abs() < 0.01);
        let head = 2.0
            + HERO_PAD_Y * 2.0
            + HERO_HEAD_H
            + HERO_ROWS_MT
            + HERO_DIVIDER
            + HERO_ROWS_PT
            + WATCH_MARGIN
            + WATCH_ROW_H;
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
            state.utc_offset_secs,
        );
        assert_eq!(rows.len(), 2);
        assert!(rows[1].used.is_none());
        assert!(!popover::metric_row_stacks(&rows[1]));
        assert!((metric_block_height(&rows) - (2.0 * METRIC_H + METRIC_GAP)).abs() < 0.01);
    }

    /// One Ok 5h window at 14% with 15720 s to its reset judges RunsOut, so the
    /// hero paints the pace line. `state.now` is 1_700_000_000 and the reset is
    /// 2023-11-15T02:35:20Z, exactly 15720 s later.
    fn pace_state() -> PillState {
        let mut state = six_visible();
        state.now = QuotaInstant::from_unix(1_700_000_000);
        state.selected_id = Some("claude".to_string());
        let claude = state
            .agents
            .iter_mut()
            .find(|agent| agent.id == "claude")
            .expect("claude");
        claude.state = QuotaState::Ok;
        claude.used = Some(14.0);
        claude.buckets = vec![QuotaWindow {
            label: "5h".into(),
            used: 14.0,
        }];
        claude.reset_5h = Some("2023-11-15T02:35:20Z".to_string());
        state
    }

    #[test]
    fn the_pace_line_adds_exactly_its_own_height_to_the_hero() {
        let paced = pace_state();
        let agent = paced.inspected().expect("claude");
        let rows = detail_rows(agent, paced.now, paced.clock_mode, paced.utc_offset_secs);
        assert!(pace_line(agent, &rows, paced.now).is_some());
        let tall = hero_height(&paced);
        // Stale, untouched, and unknown-window readings paint no line: the
        // hero falls back to the same base height in each case.
        let mut stale = paced.clone();
        stale
            .agents
            .iter_mut()
            .find(|agent| agent.id == "claude")
            .expect("claude")
            .state = QuotaState::Stale;
        let mut unused = paced.clone();
        {
            let claude = unused
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.used = Some(0.0);
            claude.buckets = vec![QuotaWindow {
                label: "5h".into(),
                used: 0.0,
            }];
        }
        let mut unknown = paced.clone();
        unknown
            .agents
            .iter_mut()
            .find(|agent| agent.id == "claude")
            .expect("claude")
            .buckets = vec![QuotaWindow {
            label: "Plan credits".into(),
            used: 14.0,
        }];
        for flat in [&stale, &unused, &unknown] {
            let agent = flat.inspected().expect("claude");
            let rows = detail_rows(agent, flat.now, flat.clock_mode, flat.utc_offset_secs);
            assert!(pace_line(agent, &rows, flat.now).is_none());
            assert!(
                (tall - hero_height(flat) - (PACE_MT + PACE_H)).abs() < 0.01,
                "paced hero {tall} vs unpaced {}",
                hero_height(flat)
            );
        }
    }

    #[test]
    fn the_pace_line_grows_the_whole_popover_with_the_hero() {
        let paced = pace_state();
        // Untouched usage judges nothing but keeps the Ok rows and list, so
        // the card differs by the pace line alone. (Stale would also add a
        // list subline, which is a different band.)
        let mut flat = paced.clone();
        {
            let claude = flat
                .agents
                .iter_mut()
                .find(|agent| agent.id == "claude")
                .expect("claude");
            claude.used = Some(0.0);
            claude.buckets = vec![QuotaWindow {
                label: "5h".into(),
                used: 0.0,
            }];
        }
        assert!((popover_height(&paced) - popover_height(&flat) - (PACE_MT + PACE_H)).abs() < 0.01);
    }

    #[gpui::test]
    async fn opening_the_popover_on_a_paced_agent_paints_without_panicking(
        cx: &mut TestAppContext,
    ) {
        // A real drawn frame through the hero with its pace line and the new
        // `% left` row cells: a panic in the painter fails the test.
        let (pill, cx) = cx.add_window_view(|_, _| TaskbarPill::new(pace_state()));
        cx.update(|window, cx| {
            pill.update(cx, |pill, cx| pill.set_expanded(true, cx));
            let _ = window.draw(cx);
        });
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
        state.list_expanded = true;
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
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        let resting = pill_width(&state, 900.0, 1.0, false).0;
        state.hovered_id = Some("opendesign".to_string());
        state.hover_t = Tween::settled(1.0);
        let hovered = pill_width(&state, 900.0, 1.0, false).0;
        assert_eq!(hovered - resting, READOUT_SINGLE_COLUMN_RESERVE);
        let region = painted_regions(&state, 1.0)[0];
        assert!(
            (region.w - hovered).abs() < 0.01,
            "the published capsule is the hovered width"
        );
    }

    #[test]
    fn a_hover_close_keeps_its_reserve_until_the_exit_settles() {
        let mut state = six_visible();
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        state.now_ms = 0;
        let resting = pill_width(&state, 900.0, 1.0, false).0;
        state.hovered_id = Some("opendesign".to_string());
        state.capsule_id = Some("opendesign".to_string());
        state
            .hover_t
            .to_curve(1.0, 0, feel().base_ms, Curve::EaseOut, true);
        state.now_ms = feel().base_ms;
        let open = pill_width(&state, 900.0, 1.0, false).0;
        assert!((open - resting - READOUT_SINGLE_COLUMN_RESERVE).abs() < 0.01);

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
        assert_eq!(state.capsule_id(), Some("opendesign"));
        state.now_ms += feel().exit_base_ms / 2;
        assert!((pill_width(&state, 900.0, 1.0, false).0 - open).abs() < 0.01);

        // Settled: the reserve drops, and the resting capsule comes back.
        state.now_ms += feel().exit_base_ms;
        assert!(!state.hover_capsule_active());
        assert!((pill_width(&state, 900.0, 1.0, false).0 - resting).abs() < 0.01);
    }

    #[test]
    fn the_visual_capsule_breathes_inside_a_region_that_never_thrashes() {
        let mut state = six_visible();
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        state.now_ms = 0;
        let resting = painted_regions(&state, 1.0);
        assert_eq!(resting.len(), 1);
        let fit = strip_fit(&state, resting[0].w);
        let rest = resting_width(&fit);
        assert!(
            (rest - resting[0].w).abs() < 0.01,
            "the resting capsule hugs its marks"
        );

        state.hovered_id = Some("opendesign".to_string());
        state.capsule_id = Some("opendesign".to_string());
        state
            .hover_t
            .to_curve(1.0, 0, feel().base_ms, Curve::EaseOut, true);
        // The window region takes the reserve on the first painted hover frame,
        // then holds perfectly still while the cream surface grows inside it.
        state.now_ms = 1;
        let region = painted_regions(&state, 1.0);
        let reserved = rest + READOUT_SINGLE_COLUMN_RESERVE;
        assert!((region[0].w - reserved).abs() < 0.01);

        let mut last = 0.0;
        for step in 0..=10 {
            state.now_ms = 1 + (feel().base_ms - 1) * step / 10;
            let width = visual_capsule_width(
                rest,
                region[0].w,
                expand_for(&state),
                READOUT_SINGLE_COLUMN_RESERVE,
            );
            assert!(width + 1e-4 >= last, "capsule width went backwards");
            last = width;
            assert_eq!(
                painted_regions(&state, 1.0),
                region,
                "the published region moved on a hover frame"
            );
        }
        assert!((last - reserved).abs() < 0.01, "the capsule fully opens");
    }

    #[test]
    fn expanding_the_pill_leaves_the_marks_and_open_panel_anchored() {
        let mut state = six_visible();
        state.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1020, 1032, 900, 48),
            1.0,
        );
        state.expanded = true;
        let rest = painted_regions(&state, 1.0);
        state.hovered_id = Some("codex".into());
        state.hover_t = Tween::settled(1.0);
        let expanded = painted_regions(&state, 1.0);
        assert_eq!(rest[0].x, expanded[0].x);
        assert_eq!(rest[1].x, expanded[1].x);
        assert!(expanded[0].w > rest[0].w);
    }

    #[test]
    fn the_selection_underline_glides_between_marks_and_snaps_under_reduced_motion() {
        let mut state = six_visible();
        state.now_ms = 0;
        state.selected_id = Some("claude".to_string());
        state.snap_selected_bar();
        assert!(state.selected_bar_t.value(0).abs() < 0.01);

        state.selected_id = Some("antigravity".to_string());
        state.glide_selected_bar();
        assert!(state.selected_bar_t.active(0));
        assert!(
            state.selected_bar_t.value(0).abs() < 0.01,
            "the glide starts on the old mark"
        );
        state.now_ms = feel().row_glide_ms / 2;
        let mid = state.selected_bar_t.value(state.now_ms);
        assert!(mid > 0.0 && mid < 3.0, "mid-flight index {mid}");
        state.now_ms = feel().row_glide_ms;
        assert!((state.selected_bar_t.value(state.now_ms) - 3.0).abs() < 0.01);
        assert!(!state.selected_bar_t.active(state.now_ms));

        // Reduced motion lands on the target at once - the underline still
        // points at the new mark, it just gets there without travel.
        state.reduced_motion = true;
        state.selected_id = Some("opencode".to_string());
        state.glide_selected_bar();
        assert!((state.selected_bar_t.value(state.now_ms) - 5.0).abs() < 0.01);
        assert!(!state.selected_bar_t.active(state.now_ms));
    }

    #[test]
    fn the_card_height_glides_between_agents_and_never_outgrows_its_region() {
        let mut state = six_visible();
        state.expanded = true;
        state.now_ms = 0;
        state.selected_id = Some("grokbot".to_string());
        state.snap_card_height();
        let from_h = popover_height(&state);
        assert!((state.displayed_popover_height() - from_h).abs() < 0.01);

        state.selected_id = Some("antigravity".to_string());
        state.glide_card_height(from_h);
        let to_h = popover_height(&state);
        assert!(
            (from_h - to_h).abs() > 1.0,
            "the two heroes differ in height"
        );
        assert!(state.card_h_t.active(0));
        for step in 0..=10 {
            state.now_ms = feel().base_ms * step / 10;
            let displayed = state.displayed_popover_height();
            let region = state.region_popover_height();
            assert!(
                region + 1e-3 >= displayed,
                "region {region} clipped the card at {displayed}"
            );
            assert!(displayed >= from_h.min(to_h) - 1e-3);
            assert!(displayed <= from_h.max(to_h) + 1e-3);
        }
        assert!((state.displayed_popover_height() - to_h).abs() < 0.01);
        assert!(!state.card_h_t.active(feel().base_ms));

        // A fresh open snaps: the card starts at its true height, so opening
        // plays the rise and fade only, never a stretch.
        state.card_h_t = Tween::settled(0.0);
        state.now_ms = 0;
        state.snap_card_height();
        assert!((state.card_h_t.value(0) - popover_height(&state)).abs() < 0.01);
        assert!(!state.card_h_t.active(0));
    }

    /// A pill over `six_visible()` with the named readings and the odometer
    /// already showing `settled`, which is what `from_snapshot` leaves behind.
    fn ticker_pill(
        cx: &mut TestAppContext,
        used: &[(&str, f64)],
        settled: f32,
    ) -> Entity<TaskbarPill> {
        let mut state = six_visible();
        for (id, value) in used {
            set_used(&mut state, id, *value);
        }
        state.ticker_t = Tween::settled(settled);
        cx.new(|_| TaskbarPill::new(state))
    }

    /// `six_visible()` keeps all eleven readings even when five marks are
    /// hidden, so a reading is set by id, never by its vector index.
    fn set_used(state: &mut PillState, id: &str, used: f64) {
        state
            .agents
            .iter_mut()
            .find(|agent| agent.id == id)
            .unwrap_or_else(|| panic!("{id} is a roster agent"))
            .used = Some(used);
    }

    #[gpui::test]
    async fn selecting_an_agent_rolls_the_hero_number_upward(cx: &mut TestAppContext) {
        let pill = ticker_pill(cx, &[("claude", 68.0), ("codex", 0.0)], 32.0);
        pill.update(cx, |pill, cx| pill.select("codex", cx));

        let (from, to, started, duration) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (
                ticker.from,
                ticker.to,
                ticker.started_ms,
                ticker.duration_ms,
            )
        });
        assert!((from - 32.0).abs() < 0.01, "rolls from 32, not 0: {from}");
        assert!((to - 100.0).abs() < 0.01);
        assert_eq!(duration, feel().ticker_ms, "the ticker's own clock");
        assert!(pill.read_with(cx, |pill, _| pill.animating()), "frames run");
        let mid = pill.read_with(cx, |pill, _| {
            pill.state().ticker_t.value(started + duration / 2)
        });
        assert!(mid > 32.0 && mid < 100.0, "mid-flight value {mid}");
        assert!(pill.read_with(cx, |pill, _| pill
            .state()
            .ticker_t
            .active(started + duration - 1)));
        assert!(!pill.read_with(cx, |pill, _| pill
            .state()
            .ticker_t
            .active(started + duration)));
    }

    #[gpui::test]
    async fn selecting_an_agent_rolls_the_hero_number_downward(cx: &mut TestAppContext) {
        let pill = ticker_pill(cx, &[("claude", 37.0), ("codex", 98.0)], 63.0);
        pill.update(cx, |pill, cx| pill.select("codex", cx));

        let (from, to, started, duration) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (
                ticker.from,
                ticker.to,
                ticker.started_ms,
                ticker.duration_ms,
            )
        });
        assert!((from - 63.0).abs() < 0.01);
        assert!((to - 2.0).abs() < 0.01);
        let mid = pill.read_with(cx, |pill, _| {
            pill.state().ticker_t.value(started + duration / 2)
        });
        assert!(mid < 63.0 && mid > 2.0, "mid-flight value {mid}");
    }

    #[gpui::test]
    async fn a_mid_flight_select_resumes_from_the_painted_value(cx: &mut TestAppContext) {
        let pill = ticker_pill(
            cx,
            &[("claude", 32.0), ("codex", 100.0), ("opendesign", 63.0)],
            32.0,
        );
        pill.update(cx, |pill, cx| pill.select("codex", cx));
        let first = pill.read_with(cx, |pill, _| pill.state().ticker_t);
        // Let the first roll paint a few frames before it is retargeted.
        std::thread::sleep(std::time::Duration::from_millis(30));
        pill.update(cx, |pill, cx| pill.select("opendesign", cx));
        let second = pill.read_with(cx, |pill, _| pill.state().ticker_t);
        let painted = first.value(second.started_ms);
        assert!(
            painted > 0.0 && painted < 32.0,
            "the first roll is mid-flight at {painted}"
        );
        assert!(
            (second.from - painted).abs() < 1e-3,
            "resumed from {} instead of the painted {painted}",
            second.from
        );
        assert!((second.to - 37.0).abs() < 0.01);
    }

    #[gpui::test]
    async fn reduced_motion_settles_the_hero_number_without_a_roll(cx: &mut TestAppContext) {
        let mut state = six_visible();
        set_used(&mut state, "claude", 32.0);
        set_used(&mut state, "codex", 100.0);
        state.ticker_t = Tween::settled(32.0);
        state.reduced_motion = true;
        let pill = cx.new(|_| TaskbarPill::new(state));

        // A select lands immediately at the new reading.
        pill.update(cx, |pill, cx| pill.select("codex", cx));
        let (value, active) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (
                ticker.value(pill.state().now_ms),
                ticker.active(pill.state().now_ms),
            )
        });
        assert!((value - 0.0).abs() < 0.01, "landed at {value}");
        assert!(!active);

        // Turning reduced motion on mid-roll also lands on the target.
        let mut state = six_visible();
        set_used(&mut state, "claude", 32.0);
        set_used(&mut state, "codex", 100.0);
        state.ticker_t = Tween::settled(32.0);
        let pill = cx.new(|_| TaskbarPill::new(state));
        pill.update(cx, |pill, cx| pill.select("codex", cx));
        assert!(pill.read_with(cx, |pill, _| pill
            .state()
            .ticker_t
            .active(pill.state().now_ms)));
        pill.update(cx, |pill, _| pill.set_reduced_motion(true));
        let (value, active) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (
                ticker.value(pill.state().now_ms),
                ticker.active(pill.state().now_ms),
            )
        });
        assert!((value - 0.0).abs() < 0.01, "settled at {value}");
        assert!(!active);
    }

    #[gpui::test]
    async fn a_fresh_open_rolls_in_from_zero_and_a_new_reading_rolls(cx: &mut TestAppContext) {
        // Opening the popover rolls the hero odometer upward from 0 to the reading.
        let mut state = six_visible();
        set_used(&mut state, "claude", 47.0);
        let pill = cx.new(|_| TaskbarPill::new(state));
        pill.update(cx, |pill, cx| pill.set_expanded(true, cx));
        let (from, to, active) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (ticker.from, ticker.to, ticker.active(pill.state().now_ms))
        });
        assert!((from - 0.0).abs() < 0.01, "fresh open rolls from {from}");
        assert!((to - 53.0).abs() < 0.01, "fresh open targets {to}");
        assert!(active, "fresh open animates when motion is enabled");

        // Once settled, a live reading rolls from that painted number.
        pill.update(cx, |pill, _| {
            pill.state.ticker_t = Tween::settled(100.0);
        });
        let snapshot = pill.read_with(cx, |pill, _| {
            let mut state = pill.state().clone();
            set_used(&mut state, "claude", 64.0);
            QuotaSnapshot {
                readings: state.agents,
            }
        });
        pill.update(cx, |pill, cx| pill.set_snapshot(&snapshot, cx));
        let (from, to) = pill.read_with(cx, |pill, _| {
            let ticker = pill.state().ticker_t;
            (ticker.from, ticker.to)
        });
        assert!((from - 100.0).abs() < 0.01, "rolled from {from}");
        assert!((to - 36.0).abs() < 0.01);
    }

    #[gpui::test]
    async fn clicking_an_agent_mark_opens_switches_and_toggles_its_usage(cx: &mut TestAppContext) {
        let pill = ticker_pill(cx, &[("claude", 2.0), ("codex", 0.0)], 100.0);
        // Start closed with Codex selected. Clicking Claude opens the popover
        // directly on Claude's usage (never cycling to a neighbor).
        pill.update(cx, |pill, cx| {
            pill.state.selected_id = Some("codex".into());
            pill.state.expanded = false;
            pill.agent_clicked("claude", cx);
        });
        pill.read_with(cx, |pill, _| {
            assert!(pill.state().expanded, "click opens popover");
            assert_eq!(pill.state().selected_id.as_deref(), Some("claude"));
            let ticker = pill.state().ticker_t;
            assert!((ticker.from - 0.0).abs() < 0.01, "from={}", ticker.from);
            assert!((ticker.to - 98.0).abs() < 0.01, "to={}", ticker.to);
            assert!(
                ticker.active(pill.state().now_ms),
                "fresh open rolls from 0"
            );
        });

        // Once settled on Claude (98%), clicking Codex (100%) keeps the popover
        // open, switches to Codex, and rolls the hero ticker upward 98 -> 100.
        pill.update(cx, |pill, cx| {
            pill.state.ticker_t = Tween::settled(98.0);
            pill.agent_clicked("codex", cx);
        });
        pill.read_with(cx, |pill, _| {
            assert!(pill.state().expanded, "switching agent keeps popover open");
            assert_eq!(pill.state().selected_id.as_deref(), Some("codex"));
            let ticker = pill.state().ticker_t;
            assert!((ticker.from - 98.0).abs() < 0.01, "from={}", ticker.from);
            assert!((ticker.to - 100.0).abs() < 0.01, "to={}", ticker.to);
            assert!(ticker.active(pill.state().now_ms), "ticker rolls on switch");
        });

        // Clicking the already-open agent (Codex) again closes the popover.
        pill.update(cx, |pill, cx| pill.agent_clicked("codex", cx));
        pill.read_with(cx, |pill, _| {
            assert!(!pill.state().expanded, "re-clicking active agent closes");
        });
    }

    #[gpui::test]
    async fn more_opens_the_popover_with_every_agent_already_listed(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.read_with(cx, |pill, _| {
            let state = pill.state();
            assert!(state.expanded, "the counter opens the popover");
            assert!(state.list_expanded, "the folded agents are listed");
            assert!(state.list_pinned, "the list stays unfolded");
            // The card opens at its final unfolded height: the rise and fade
            // are the only motion, never a collapsed-then-grow.
            assert!(
                (state.displayed_popover_height() - popover_height(state)).abs() < 0.01,
                "the card is already at the unfolded height"
            );
            assert!(
                !state.card_h_t.active(state.now_ms),
                "no height glide is still running"
            );
        });
    }

    #[gpui::test]
    async fn more_unfolds_and_pins_an_open_folded_list(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.set_expanded(true, cx));
        assert!(
            !pill.read_with(cx, |pill, _| pill.state().list_expanded),
            "a plain open starts folded"
        );
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.read_with(cx, |pill, _| {
            assert!(pill.state().expanded, "the popover stays open");
            assert!(pill.state().list_expanded, "the rest is now listed");
            assert!(pill.state().list_pinned, "the list stays unfolded");
        });
    }

    #[gpui::test]
    async fn more_closes_an_open_pinned_popover(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        assert!(pill.read_with(cx, |pill, _| pill.state().list_pinned));
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.read_with(cx, |pill, _| {
            assert!(!pill.state().expanded, "the counter closes its own list");
            assert!(
                pill.state().list_expanded,
                "the exit keeps its height instead of gliding shut"
            );
        });
    }

    #[gpui::test]
    async fn a_pinned_list_survives_leaves_that_fold_a_hovered_one(cx: &mut TestAppContext) {
        // Pinned through `+N`: neither the pill leave (across the 8 px gap
        // hole) nor the card's own hover-leave folds the list.
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.update(cx, |pill, cx| pill.pointer_left(cx));
        assert!(
            pill.read_with(cx, |pill, _| pill.state().list_expanded),
            "the pinned list survives the gap crossing"
        );
        pill.update(cx, |pill, cx| pill.set_list_expanded(false, cx));
        assert!(
            pill.read_with(cx, |pill, _| pill.state().list_expanded),
            "the card hover-leave is a no-op while pinned"
        );

        // Hover-unfolded without the pin still folds on leave.
        let hovered = cx.new(|_| TaskbarPill::new(six_visible()));
        hovered.update(cx, |pill, cx| pill.set_expanded(true, cx));
        hovered.update(cx, |pill, cx| pill.set_list_expanded(true, cx));
        hovered.update(cx, |pill, cx| pill.pointer_left(cx));
        assert!(
            !hovered.read_with(cx, |pill, _| pill.state().list_expanded),
            "an unpinned list still folds on leave"
        );
    }

    #[gpui::test]
    async fn a_fresh_mark_open_after_a_pinned_session_starts_folded(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.update(cx, |pill, cx| pill.set_expanded(false, cx));
        // Let the close settle so the next open is fresh, not a reopen.
        pill.update(cx, |pill, _| {
            pill.state.open_t = Tween::settled(0.0);
        });
        pill.update(cx, |pill, cx| pill.agent_clicked("claude", cx));
        pill.read_with(cx, |pill, _| {
            assert!(pill.state().expanded, "the mark reopens the popover");
            assert!(
                !pill.state().list_expanded,
                "a fresh open starts on the selected row plus `+N more`"
            );
            assert!(!pill.state().list_pinned, "the old pin does not carry over");
        });
    }

    #[gpui::test]
    async fn more_while_closing_reopens_unfolded_and_pinned(cx: &mut TestAppContext) {
        let pill = cx.new(|_| TaskbarPill::new(six_visible()));
        pill.update(cx, |pill, cx| pill.set_expanded(true, cx));
        pill.update(cx, |pill, cx| pill.set_expanded(false, cx));
        // Hold the exit mid-fade: released but still painted.
        pill.update(cx, |pill, _| {
            pill.state.now_ms = 0;
            pill.state.open_t = Tween::settled(1.0);
            pill.state
                .open_t
                .to_curve(0.0, 0, feel().exit_base_ms, Curve::EaseInExit, true);
            pill.state.now_ms = feel().exit_base_ms / 2;
        });
        assert!(
            pill.read_with(cx, |pill, _| pill.state().popover_visible()),
            "the card is still fading"
        );
        pill.update(cx, |pill, cx| pill.more_clicked(cx));
        pill.read_with(cx, |pill, _| {
            let state = pill.state();
            assert!(state.expanded, "the counter reopens the popover");
            assert!(
                state.list_expanded && state.list_pinned,
                "unfolded and pinned"
            );
            assert!(
                (state.displayed_popover_height() - popover_height(state)).abs() < 0.01,
                "the card is already at the unfolded height"
            );
        });
    }

    #[test]
    fn a_narrow_but_usable_slot_keeps_a_readable_mark_plus_n() {
        let mut state = six_visible();
        let (width, fit, inline) = pill_width(&state, 210.0, 1.0, false);
        assert!(!fit.dot, "a usable slot never folds to a dot");
        assert!(!inline);
        assert_eq!(fit.shown.len(), 4);
        assert_eq!(fit.hidden, 2);
        assert!((width - (PILL_PAD_X * 2.0 + SEGMENT_W * 4.0 + MORE_W)).abs() < 0.01);
        // Keep the same marks at rest and on hover.
        let id = fit.shown[0].clone();
        state.hovered_id = Some(id.clone());
        state.capsule_id = Some(id);
        state.hover_t = Tween::settled(1.0);
        let (hovered_w, hovered_fit, hovered_inline) = pill_width(&state, 210.0, 1.0, false);
        assert_eq!(hovered_fit.shown, fit.shown);
        assert!(!hovered_inline);
        assert!((hovered_w - width).abs() < 0.01);
        assert!(callout_wants(&state, &fit, hovered_inline));
    }

    #[test]
    fn vertical_capsule_is_the_stacked_content_not_the_free_slot() {
        // A full 11-agent roster in a 400 px left slot stacks 8 rows plus
        // `+N`: the capsule is 388 px centred in the slot, and paint reads
        // the same bound.
        let mut state = six_visible();
        state.hidden = Vec::new();
        state.host = host_in(
            TaskbarEdge::Left,
            TaskbarBox::new(0, 340, 48, 400),
            TaskbarBox::new(0, 0, 48, 1080),
            TaskbarBox::new(0, 0, 1920, 1080),
            1.0,
        );
        let regions = painted_regions(&state, 1.0);
        assert_eq!(regions.len(), 1);
        let pill = regions[0];
        assert!((pill.h - 388.0).abs() < 0.01, "stacked height {pill:?}");
        assert!((pill.y - (340.0 + (400.0 - 388.0) / 2.0)).abs() < 1.01);
        assert!(pill.h < 400.0, "never intercepts the whole free slot");
        let fit = vertical_fit(state.visible().len(), 400.0);
        assert_eq!(fit.shown, 8);
        assert_eq!(fit.hidden, 3);
        assert!((vertical_capsule_height(fit) - 388.0).abs() < 0.01);
    }

    #[test]
    fn missing_monitor_bounds_do_not_squeeze_the_popover_into_the_taskbar() {
        let mut state = six_visible();
        state.host.monitor = TaskbarBox::default();
        state.expanded = true;
        let regions = painted_regions(&state, 1.0);
        assert!(regions[1].h > state.host.bar_rect.h as f32);
        assert!(regions[1].bottom() <= regions[0].y);
    }

    #[test]
    fn popover_matrix_stays_inside_the_monitor_on_every_edge_and_scale() {
        // 100/125/150/200%, constrained spans, and nonzero origins share one
        // assertion: the card stays inside the monitor with an 8 px margin.
        let cases = [
            (
                1.0,
                TaskbarEdge::Bottom,
                TaskbarBox::new(0, 1032, 1920, 48),
                TaskbarBox::new(0, 0, 1920, 1080),
            ),
            (
                1.25,
                TaskbarEdge::Bottom,
                TaskbarBox::new(0, 1290, 1920, 60),
                TaskbarBox::new(0, 0, 1920, 1350),
            ),
            (
                1.5,
                TaskbarEdge::Top,
                TaskbarBox::new(100, 0, 600, 72),
                TaskbarBox::new(100, 0, 800, 900),
            ),
            (
                2.0,
                TaskbarEdge::Bottom,
                TaskbarBox::new(-1920, 1032, 900, 96),
                TaskbarBox::new(-1920, 0, 1920, 1080),
            ),
            (
                1.0,
                TaskbarEdge::Left,
                TaskbarBox::new(0, 200, 48, 400),
                TaskbarBox::new(0, 0, 1920, 1080),
            ),
            (
                1.5,
                TaskbarEdge::Right,
                TaskbarBox::new(1872, 100, 72, 600),
                TaskbarBox::new(100, -200, 1920, 1200),
            ),
            // Shallow height: the card shrinks to the room above the pill.
            (
                1.0,
                TaskbarEdge::Bottom,
                TaskbarBox::new(0, 400, 900, 48),
                TaskbarBox::new(0, 0, 1920, 448),
            ),
        ];
        for (scale, edge, slot, monitor) in cases {
            let bar = match edge {
                TaskbarEdge::Bottom => TaskbarBox::new(
                    monitor.x,
                    monitor.bottom() - (48.0 * scale) as i32,
                    monitor.w,
                    (48.0 * scale) as i32,
                ),
                TaskbarEdge::Top => {
                    TaskbarBox::new(monitor.x, monitor.y, monitor.w, (48.0 * scale) as i32)
                }
                TaskbarEdge::Left => {
                    TaskbarBox::new(monitor.x, monitor.y, (48.0 * scale) as i32, monitor.h)
                }
                TaskbarEdge::Right => TaskbarBox::new(
                    monitor.right() - (48.0 * scale) as i32,
                    monitor.y,
                    (48.0 * scale) as i32,
                    monitor.h,
                ),
            };
            let mut state = six_visible();
            state.host = host_in(edge, slot, bar, monitor, scale);
            state.expanded = true;
            let regions = painted_regions(&state, scale);
            assert_eq!(regions.len(), 2, "{edge:?} @{scale}");
            let card = regions[1];
            let margin = 8.0 * scale - 0.01;
            assert!(
                card.x >= monitor.x as f32 + margin,
                "{edge:?} @{scale}: {card:?} in {monitor:?}"
            );
            assert!(
                card.y >= monitor.y as f32 + margin,
                "{edge:?} @{scale}: {card:?} in {monitor:?}"
            );
            assert!(
                card.right() <= monitor.right() as f32 - margin,
                "{edge:?} @{scale}: {card:?} in {monitor:?}"
            );
            assert!(
                card.bottom() <= monitor.bottom() as f32 - margin,
                "{edge:?} @{scale}: {card:?} in {monitor:?}"
            );
        }
    }

    #[test]
    fn window_envelope_contains_every_painted_rect_across_edges_scales_and_states() {
        let edges = [
            TaskbarEdge::Bottom,
            TaskbarEdge::Top,
            TaskbarEdge::Left,
            TaskbarEdge::Right,
        ];
        let scales = [1.0f32, 1.25, 1.5, 2.0];
        let monitor = TaskbarBox::new(0, 0, 1920, 1200);

        for scale in scales {
            let bar_thick = (48.0 * scale).round() as i32;
            for edge in edges {
                let (bar, slot) = match edge {
                    TaskbarEdge::Bottom => (
                        TaskbarBox::new(0, monitor.h - bar_thick, monitor.w, bar_thick),
                        TaskbarBox::new(0, monitor.h - bar_thick, 520, bar_thick),
                    ),
                    TaskbarEdge::Top => (
                        TaskbarBox::new(0, 0, monitor.w, bar_thick),
                        TaskbarBox::new(1200, 0, 520, bar_thick),
                    ),
                    TaskbarEdge::Left => (
                        TaskbarBox::new(0, 0, bar_thick, monitor.h),
                        TaskbarBox::new(0, 620, bar_thick, 480),
                    ),
                    TaskbarEdge::Right => (
                        TaskbarBox::new(monitor.w - bar_thick, 0, bar_thick, monitor.h),
                        TaskbarBox::new(monitor.w - bar_thick, 160, bar_thick, 480),
                    ),
                };

                let mut rest = six_visible();
                rest.host = host_in(edge, slot, bar, monitor, scale);
                let env = window_envelope(&rest, scale).expect("envelope for valid slot");

                // Resting pill
                for rect in painted_regions(&rest, scale) {
                    assert!(
                        rect_contains(env, rect),
                        "rest {edge:?} @{scale}: {rect:?} outside {env:?}"
                    );
                }

                // Hovered pill
                let mut hovered = rest.clone();
                hovered.hovered_id = Some("claude".into());
                hovered.capsule_id = Some("claude".into());
                hovered.hover_t = Tween::settled(1.0);
                assert_eq!(
                    window_envelope(&hovered, scale),
                    Some(env),
                    "hover must not resize envelope ({edge:?} @{scale})"
                );
                for rect in painted_regions(&hovered, scale) {
                    assert!(
                        rect_contains(env, rect),
                        "hovered {edge:?} @{scale}: {rect:?} outside {env:?}"
                    );
                }

                let mut open = hovered.clone();
                open.expanded = true;
                open.open_t = Tween::settled(1.0);
                assert_eq!(
                    window_envelope(&open, scale),
                    Some(env),
                    "popover open must not resize envelope ({edge:?} @{scale})"
                );
                for rect in painted_regions(&open, scale) {
                    assert!(
                        rect_contains(env, rect),
                        "open {edge:?} @{scale}: {rect:?} outside {env:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn window_envelope_stays_compact_on_sparse_wide_taskbar() {
        let scale = 1.25f32;
        let monitor = TaskbarBox::new(0, 0, 1920, 1200);
        let bar = TaskbarBox::new(0, 1140, 1920, 60);
        // Wide free slot on a sparse taskbar must not blow the window out to 1400 px.
        let slot = TaskbarBox::new(0, 1140, 1400, 60);
        let mut state = six_visible();
        state.host = host_in(TaskbarEdge::Bottom, slot, bar, monitor, scale);
        let env = window_envelope(&state, scale).expect("envelope");
        let monitor_area = (monitor.w as f32) * (monitor.h as f32);
        let env_area = env.w * env.h;
        assert!(
            env.w < 700.0,
            "sparse taskbar envelope should stay tight around pill+popover, got w={}",
            env.w
        );
        assert!(
            env_area < monitor_area * 0.35,
            "envelope area {env_area} should be well below monitor area {monitor_area}"
        );
    }

    #[test]
    fn window_envelope_budgets_roster_before_first_snapshot() {
        let scale = 1.25f32;
        let monitor = TaskbarBox::new(0, 0, 1920, 1200);
        let bar = TaskbarBox::new(0, 1140, 1920, 60);
        let slot = TaskbarBox::new(0, 1140, 800, 60);

        let cold = PillState {
            host: host_in(TaskbarEdge::Bottom, slot, bar, monitor, scale),
            hidden: vec!["kiro".into(), "copilot".into()],
            ..PillState::default()
        };

        let mut warm = cold.clone();
        warm.agents = sample_agents();

        assert_eq!(window_envelope(&cold, scale), window_envelope(&warm, scale));
    }

    #[test]
    fn every_painted_mark_can_open_its_readout() {
        for count in 1..=11 {
            let agents: Vec<QuotaAgent> = QUOTA_AGENT_IDS[..count]
                .iter()
                .map(|id| {
                    let mut agent = QuotaAgent::waiting(id);
                    agent.state = QuotaState::Ok;
                    agent.buckets = vec![
                        QuotaWindow {
                            label: "5h".into(),
                            used: 10.0,
                        },
                        QuotaWindow {
                            label: "week".into(),
                            used: 40.0,
                        },
                    ];
                    agent
                })
                .collect();
            let base = PillState {
                agents,
                ..PillState::default()
            };
            let mut slot_w = 0.0;
            while slot_w <= 900.0 {
                let (_, fit, inline) = pill_width(&base, slot_w, 1.0, false);
                if !fit.dot && !fit.shown.is_empty() {
                    let mut hovered = base.clone();
                    let id = fit.shown[0].clone();
                    hovered.hovered_id = Some(id.clone());
                    hovered.capsule_id = Some(id);
                    hovered.hover_t = Tween::settled(1.0);
                    let hovered_inline = pill_width(&hovered, slot_w, 1.0, false).2;
                    assert_eq!(hovered_inline, inline, "mode must not flicker on hover");
                    assert!(
                        inline || callout_wants(&hovered, &fit, hovered_inline),
                        "{count} agents at slot {slot_w}: a painted mark must open its readout"
                    );
                }
                slot_w += 0.37;
            }
        }
    }

    #[test]
    fn hovering_never_refolds_the_marks() {
        for slot_w in [100.0, 210.0, 300.0, 369.6, 400.0, 900.0] {
            let rest = six_visible();
            let (_, rest_fit, _) = pill_width(&rest, slot_w, 1.0, false);
            let mut hovered = six_visible();
            hovered.hovered_id = Some("codex".to_string());
            hovered.capsule_id = Some("codex".to_string());
            hovered.hover_t = Tween::settled(0.5);
            let (_, hover_fit, _) = pill_width(&hovered, slot_w, 1.0, false);
            assert_eq!(
                hover_fit, rest_fit,
                "hover refolded the marks at slot {slot_w}"
            );
        }
    }
    #[test]
    fn the_user_s_slot_fits_marks_with_room_for_every_readout() {
        // Measured on the reporter's bar: 7 two-column agents in a 369.6 px
        let state = PillState::from_snapshot(&QuotaSnapshot {
            readings: QUOTA_AGENT_IDS[..7]
                .iter()
                .map(|id| {
                    let mut agent = QuotaAgent::waiting(id);
                    agent.state = QuotaState::Ok;
                    agent.buckets = vec![
                        QuotaWindow {
                            label: "5h".into(),
                            used: 0.0,
                        },
                        QuotaWindow {
                            label: "week".into(),
                            used: 77.0,
                        },
                    ];
                    agent
                })
                .collect(),
        });
        let (_, fit, inline) = pill_width(&state, 369.6, 1.0, false);
        assert!(!fit.dot);
        assert_eq!(fit.shown.len(), 7, "the full slot keeps all seven marks");
        assert_eq!(fit.hidden, 0);
        assert!(!inline);
        let mut hovered = state.clone();
        let id = fit.shown[0].clone();
        hovered.hovered_id = Some(id.clone());
        hovered.capsule_id = Some(id);
        hovered.hover_t = Tween::settled(1.0);
        let (hovered_w, _, hovered_inline) = pill_width(&hovered, 369.6, 1.0, false);
        assert!(!hovered_inline);
        assert!(callout_wants(&hovered, &fit, hovered_inline));
        assert!((hovered_w - resting_width(&fit)).abs() < 0.01);
    }
    #[test]
    fn the_user_s_slot_opens_a_two_column_readout_through_the_solver() {
        // The reporter's real slot: 462 physical px at 125% is 369.6 logical.
        let mut state = PillState::from_snapshot(&QuotaSnapshot {
            readings: QUOTA_AGENT_IDS[..7]
                .iter()
                .map(|id| {
                    let mut agent = QuotaAgent::waiting(id);
                    agent.state = QuotaState::Ok;
                    agent.buckets = vec![
                        QuotaWindow {
                            label: "5h".into(),
                            used: 0.0,
                        },
                        QuotaWindow {
                            label: "week".into(),
                            used: 77.0,
                        },
                    ];
                    agent
                })
                .collect(),
        });
        state.host = TaskbarHostSnapshot {
            edge: TaskbarEdge::Bottom,
            bar_rect: TaskbarBox::new(0, 1152, 1920, 48),
            slot: Some(TaskbarBox::new(0, 1152, 462, 48)),
            monitor: TaskbarBox::new(0, 0, 1920, 1200),
            scale: 1.25,
            ..TaskbarHostSnapshot::default()
        };
        let rest = solve_layout(&state, 1.25).expect("layout");
        assert!(rest.popover.is_none() && rest.callout.is_none());
        let shown = pill_width(&state, 369.6, 1.25, false).1.shown;
        let id = shown.first().expect("a painted mark").clone();
        state.hovered_id = Some(id.clone());
        state.capsule_id = Some(id);
        state.hover_t = Tween::settled(1.0);
        let hovered = solve_layout(&state, 1.25).expect("layout");
        assert!(
            (hovered.pill.w - rest.pill.w).abs() < 1.0,
            "the capsule stays at rest in callout mode, grew by {}",
            hovered.pill.w - rest.pill.w
        );
        assert!(
            (hovered.pill.x - rest.pill.x).abs() < 1.0,
            "no mark moves on hover"
        );
        let callout = hovered.callout.expect("the readout floats");
        assert!(
            (callout.w - (TASKBAR_EXPAND_RESERVE + CALLOUT_PAD_X * 2.0) * 1.25).abs() <= 2.0,
            "the callout holds the full two-column readout: {callout:?}"
        );
        assert!(
            hovered.pill.right() <= 462.0,
            "the hovered pill must stay inside its slot"
        );
        let regions = painted_regions(&state, 1.25);
        assert_eq!(regions.len(), 2, "pill plus the floating readout");
        let env = window_envelope(&state, 1.25).expect("envelope");
        for rect in regions {
            assert!(rect_contains(env, rect), "{rect:?} outside {env:?}");
        }
    }
    #[test]
    fn rounding_at_125_percent_never_opens_a_readout_the_slot_cannot_hold() {
        let mut state = PillState::from_snapshot(&QuotaSnapshot {
            readings: QUOTA_AGENT_IDS[..7]
                .iter()
                .map(|id| {
                    let mut agent = QuotaAgent::waiting(id);
                    agent.state = QuotaState::Ok;
                    agent.buckets = vec![
                        QuotaWindow {
                            label: "5h".into(),
                            used: 0.0,
                        },
                        QuotaWindow {
                            label: "week".into(),
                            used: 77.0,
                        },
                    ];
                    agent
                })
                .collect(),
        });
        state.host = TaskbarHostSnapshot {
            edge: TaskbarEdge::Bottom,
            bar_rect: TaskbarBox::new(0, 1152, 1920, 48),
            slot: Some(TaskbarBox::new(0, 1152, 206, 48)),
            monitor: TaskbarBox::new(0, 0, 1920, 1200),
            scale: 1.25,
            ..TaskbarHostSnapshot::default()
        };
        let fit = strip_fit(&state, 206.0 / 1.25);
        assert!(!fit.dot, "three marks plus the counter, never the red dot");
        assert_eq!(fit.shown.len(), 3);
        assert_eq!(fit.hidden, 4);
        let id = fit.shown[1].clone();
        state.hovered_id = Some(id.clone());
        state.capsule_id = Some(id);
        state.hover_t = Tween::settled(1.0);

        assert!(!pill_width(&state, 206.0 / 1.25, 1.25, false).2);
        assert!(callout_wants(&state, &fit, false));
        let layout = solve_layout(&state, 1.25).expect("layout");
        let painted = layout.pill.w / 1.25;
        assert!(
            (painted - resting_width(&fit)).abs() < 1.0,
            "the capsule stays at rest: {painted} vs {}",
            resting_width(&fit)
        );
        assert!(layout.callout.is_some(), "the readout floats, not folds");
        let regions = painted_regions(&state, 1.25);
        assert_eq!(regions.len(), 2, "pill plus the floating readout");
        let env = window_envelope(&state, 1.25).expect("envelope");
        for rect in regions {
            assert!(rect_contains(env, rect), "{rect:?} outside {env:?}");
        }
    }

    #[test]
    fn a_compact_counter_alone_never_becomes_a_dot() {
        let state = six_visible();
        let room = PILL_PAD_X * 2.0 + MORE_W;
        let fit = strip_fit(&state, room);
        assert!(!fit.dot);
        assert!(fit.shown.is_empty());
        assert_eq!(fit.hidden, 6);
        assert!((resting_width(&fit) - room).abs() < 0.01);
        let dot = strip_fit(&state, room - 1.0);
        assert!(dot.dot);
        assert_eq!(dot.hidden, 6);
    }

    #[test]
    fn a_handoff_never_moves_a_mark_or_its_trigger() {
        let mut first = six_visible();
        first.host = host(TaskbarEdge::Bottom, TaskbarBox::new(0, 1032, 400, 48), 1.0);
        first.hovered_id = Some("codex".to_string());
        first.capsule_id = Some("codex".to_string());
        first.hover_t = Tween::settled(1.0);
        let mut second = six_visible();
        second.host = host(TaskbarEdge::Bottom, TaskbarBox::new(0, 1032, 400, 48), 1.0);
        second.hovered_id = Some("opendesign".to_string());
        second.capsule_id = Some("opendesign".to_string());
        second.hover_t = Tween::settled(1.0);
        let (_, fit, inline) = pill_width(&first, 400.0, 1.0, false);
        assert!(!inline);
        assert!(callout_wants(&first, &fit, inline));
        assert!(callout_wants(&second, &fit, inline));
        let a = solve_pill_rect(&first, 1.0, false).expect("pill");
        let b = solve_pill_rect(&second, 1.0, false).expect("pill");
        assert!((a.pill.x - b.pill.x).abs() < 0.01, "left edge moved");
        assert!((a.pill.w - b.pill.w).abs() < 0.01, "capsule breathed");
        assert!(
            (a.pill.x - 171.0).abs() < 1.0,
            "resting pill at {:?}",
            a.pill
        );
    }

    #[test]
    fn the_pill_hugs_the_slot_end_beside_the_icons() {
        let mut left = six_visible();
        left.host = host(TaskbarEdge::Bottom, TaskbarBox::new(0, 1032, 400, 48), 1.0);
        let solved = solve_pill_rect(&left, 1.0, false).expect("pill");
        assert!(
            (solved.pill.right() - (400.0 - 5.0)).abs() < 1.0,
            "left gap hugs Start at {:?}",
            solved.pill
        );
        let mut right = six_visible();
        right.host = host(
            TaskbarEdge::Bottom,
            TaskbarBox::new(1520, 1032, 400, 48),
            1.0,
        );
        let solved = solve_pill_rect(&right, 1.0, false).expect("pill");
        assert!(
            (solved.pill.x - (1520.0 + 5.0)).abs() < 1.0,
            "right gap hugs the icons at {:?}",
            solved.pill
        );
        for state in [left, right] {
            let env = window_envelope(&state, 1.0).expect("envelope");
            for rect in painted_regions(&state, 1.0) {
                assert!(rect_contains(env, rect), "{rect:?} outside {env:?}");
            }
        }
    }

    #[test]
    fn the_popover_suppresses_the_callout() {
        let mut state = six_visible();
        state.hovered_id = Some("codex".to_string());
        state.capsule_id = Some("codex".to_string());
        state.hover_t = Tween::settled(1.0);
        state.expanded = true;
        state.open_t = Tween::settled(1.0);
        let layout = solve_layout(&state, 1.0).expect("layout");
        assert!(layout.popover.is_some());
        assert!(layout.callout.is_none(), "no callout under the card");
        let regions = painted_regions(&state, 1.0);
        assert_eq!(regions.len(), 2);
    }

    #[test]
    fn the_tight_envelope_holds_both_end_callouts() {
        let mut state = six_visible();
        state.host = host(TaskbarEdge::Bottom, TaskbarBox::new(0, 1032, 400, 48), 1.0);
        let env = window_envelope(&state, 1.0).expect("envelope");
        let fit = pill_width(&state, 400.0, 1.0, false).1;
        assert!(!fit.shown.is_empty());
        for end in [0, fit.shown.len() - 1] {
            let mut hovered = state.clone();
            let id = fit.shown[end].clone();
            hovered.hovered_id = Some(id.clone());
            hovered.capsule_id = Some(id);
            hovered.hover_t = Tween::settled(1.0);
            assert_eq!(window_envelope(&hovered, 1.0), Some(env));
            for rect in painted_regions(&hovered, 1.0) {
                assert!(rect_contains(env, rect), "{rect:?} outside {env:?}");
            }
        }
    }
    #[test]
    fn a_single_column_force_budget_keeps_the_card_inside_the_envelope() {
        let mut state = six_visible();
        state.agents.retain(|agent| agent.id == "opendesign");
        state.host = TaskbarHostSnapshot {
            edge: TaskbarEdge::Bottom,
            bar_rect: TaskbarBox::new(0, 1032, 1920, 48),
            slot: Some(TaskbarBox::new(858, 1032, 204, 48)),
            monitor: TaskbarBox::new(0, 0, 1920, 1080),
            scale: 1.0,
            ..TaskbarHostSnapshot::default()
        };
        assert_eq!(
            readout_reserve_for(state.visible()[0]),
            READOUT_SINGLE_COLUMN_RESERVE
        );
        let (_, _, inline) = pill_width(&state, 204.0, 1.0, false);
        assert!(inline, "80 px trailing holds the 76 px readout");
        state.hovered_id = Some("opendesign".to_string());
        state.capsule_id = Some("opendesign".to_string());
        state.hover_t = Tween::settled(1.0);
        state.expanded = true;
        state.open_t = Tween::settled(1.0);
        let env = window_envelope(&state, 1.0).expect("envelope");
        let regions = painted_regions(&state, 1.0);
        assert_eq!(regions.len(), 2, "pill plus the open card");
        for rect in regions {
            assert!(rect_contains(env, rect), "{rect:?} outside {env:?}");
        }
    }
}
