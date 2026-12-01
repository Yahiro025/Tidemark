//! The resting notch pill: a centered matte-black housing with a hairline
//! border, a status dot, the agent label, and the quota indicator.
//!
//! Hover drives a Framer-constant spring, so width and vertical reveal move
//! exactly like the shipping panel (`QuotaPanel.tsx:1600`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, AnyElement, App, Context,
    FontWeight, MouseButton, MouseDownEvent, Render, Rgba, SharedString, Window,
};

use crate::model::layout::PILL_HEIGHT;
use crate::model::motion::{Spring, PANEL};
use crate::model::notch::{ContentExtent, NotchMode};
use crate::model::quota::{
    agent_name, band_for, next_agent, QuotaAgent, QuotaInstant, QuotaPanelState, QuotaSnapshot,
};
use crate::model::theme;

use super::panels::{
    music::MusicPanel, overview::OverviewPanel, overview::ShelfDragOut, pet::PetPanel,
    quotas::whole_percent, quotas::QuotasPanel, status::StatusPanel,
};
use super::rounding::TopRoundingPlan;

const FRAME_MS: u64 = 16;

/// The spring integrates in pixel space. `SETTLE_EPSILON` is 0.5, so a 0.0..1.0
/// normalized range would be declared settled before the pill moved.
const RESTING_PX: f32 = 340.0;
const HOVER_PX: f32 = 360.0;

/// Without browser `backdrop-filter` the fill has to stay opaque on its own.
/// 3.11's `bloom-theme-opacity` was written for a blurred backdrop, so 0.80
/// over a white document would leave the pill near mid-grey and drop muted text
/// under WCAG AA. The floor keeps the worst case (`#0a0a0c` at 0.94 over
/// `#ffffff` → `#19191b`) at 4.5:1 for both text colours.
pub const MIN_FILL_ALPHA: f32 = 0.94;

/// Expanded drawer footprint. `app.rs` reads this through
/// [`NotchStrip::content_extent`] to re-region the notch window.
///
/// Height is 600, not 520: the quota panel's eleven rows plus the hover card
/// need 555 logical pixels under the pill, and a shorter surface clips the card.
pub const EXPANDED_W: f32 = 460.0;
pub const EXPANDED_H: f32 = 600.0;

/// The five mounted panels, in tab order. The key is the stable string a
/// persisted `bloom-notch-last-panel` would use, not a paint order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotchPanelTab {
    #[default]
    Quotas,
    Music,
    Overview,
    Status,
    Pet,
}

impl NotchPanelTab {
    pub const ALL: [NotchPanelTab; 5] = [
        NotchPanelTab::Quotas,
        NotchPanelTab::Music,
        NotchPanelTab::Overview,
        NotchPanelTab::Status,
        NotchPanelTab::Pet,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NotchPanelTab::Quotas => "Quotas",
            NotchPanelTab::Music => "Music",
            NotchPanelTab::Overview => "Overview",
            NotchPanelTab::Status => "Status",
            NotchPanelTab::Pet => "Pet",
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            NotchPanelTab::Quotas => "quotas",
            NotchPanelTab::Music => "music",
            NotchPanelTab::Overview => "overview",
            NotchPanelTab::Status => "status",
            NotchPanelTab::Pet => "pet",
        }
    }

    pub fn from_key(text: &str) -> Option<Self> {
        match text.trim() {
            "quotas" => Some(NotchPanelTab::Quotas),
            "music" => Some(NotchPanelTab::Music),
            "overview" => Some(NotchPanelTab::Overview),
            "status" => Some(NotchPanelTab::Status),
            "pet" => Some(NotchPanelTab::Pet),
            _ => None,
        }
    }
}

/// `(expanded, active tab)` -> the app re-regions the window and starts or stops
/// its lazy pollers. `ui/` never learns how that happens.
pub type ExpandChangedHook = Box<dyn Fn(bool, NotchPanelTab, &mut App) + 'static>;
pub type TabChangedHook = Box<dyn Fn(NotchPanelTab, &mut App) + 'static>;

pub struct NotchStrip {
    hover: Spring,
    hovered: bool,
    animating: bool,
    label: SharedString,
    quota: SharedString,
    mode: NotchMode,
    opacity: f32,
    corners_enabled: bool,
    scale: f32,
    expanded: bool,
    active_tab: NotchPanelTab,
    /// The pure selection model the resting pill's mark reads. `QuotasPanel`
    /// owns its own copy of the same state once mounted.
    panel_state: QuotaPanelState,
    utc_offset_secs: i32,
    quotas: Option<gpui::Entity<QuotasPanel>>,
    music: Option<gpui::Entity<MusicPanel>>,
    overview: Option<gpui::Entity<OverviewPanel>>,
    status: Option<gpui::Entity<StatusPanel>>,
    pet: Option<gpui::Entity<PetPanel>>,
    on_expand_changed: Option<ExpandChangedHook>,
    on_tab_changed: Option<TabChangedHook>,
}

impl NotchStrip {
    pub fn new() -> Self {
        Self {
            hover: Spring::with_config(RESTING_PX, PANEL),
            hovered: false,
            animating: false,
            label: SharedString::from("BLOOM"),
            quota: SharedString::from("--"),
            mode: NotchMode::Fixed,
            opacity: 1.0,
            corners_enabled: true,
            scale: 1.0,
            expanded: false,
            active_tab: NotchPanelTab::default(),
            panel_state: QuotaPanelState::waiting_roster(),
            utc_offset_secs: 0,
            quotas: None,
            music: None,
            overview: None,
            status: None,
            pet: None,
            on_expand_changed: None,
            on_tab_changed: None,
        }
    }

    /// The strip plus all five child panels. `app.rs` builds the notch root this
    /// way; `new()` stays mount-free for callers outside a GPUI context.
    pub fn new_mounted(cx: &mut Context<Self>) -> Self {
        let mut strip = Self::new();
        let state = strip.panel_state.clone();
        let now = snapshot_now(&state);
        strip.quotas = Some(cx.new(|_cx| QuotasPanel::new(state, now)));
        strip.music = Some(cx.new(|_cx| MusicPanel::new(Arc::new(|_action| {}))));
        strip.overview = Some(cx.new(|_cx| OverviewPanel::new()));
        strip.status = Some(cx.new(|_cx| StatusPanel::new()));
        strip.pet = Some(cx.new(|_cx| PetPanel::new()));
        strip
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    pub fn label(&self) -> &str {
        self.label.as_ref()
    }

    pub fn mode(&self) -> NotchMode {
        self.mode
    }

    pub fn set_label(&mut self, label: impl Into<SharedString>, cx: &mut Context<Self>) {
        let label = label.into();
        if self.label != label {
            self.label = label;
            cx.notify();
        }
    }

    /// Settings edits reach the pill through these setters, so the notch
    /// repaints on the same frame the Settings window records the change.
    pub fn set_mode(&mut self, mode: NotchMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn set_opacity(&mut self, opacity: f32, cx: &mut Context<Self>) {
        let opacity = clamp_fill_alpha(opacity);
        if (self.opacity - opacity).abs() > f32::EPSILON {
            self.opacity = opacity;
            cx.notify();
        }
    }

    /// `bloom-corners-enabled`. The radii are folded into this paint, so the
    /// pill never needs a second layered window to square or round its top.
    pub fn set_corners_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.corners_enabled != enabled {
            self.corners_enabled = enabled;
            cx.notify();
        }
    }

    /// `bloom-scale`. Display scale the top radii are solved against.
    pub fn set_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        let scale = if scale.is_finite() { scale } else { 1.0 };
        if (self.scale - scale).abs() > f32::EPSILON {
            self.scale = scale;
            cx.notify();
        }
    }

    /// Live quota summary. `--` is the frame-one placeholder, so the
    /// data-complete mark fires only for a real reading.
    pub fn set_quota(&mut self, quota: impl Into<SharedString>, cx: &mut Context<Self>) {
        let quota = quota.into();
        if self.quota != quota {
            self.quota = quota;
            mark_data_complete(self.quota.as_ref());
            cx.notify();
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    /// Opens or closes the drawer. The app hook runs on an actual change, so a
    /// repeated `true` costs no window re-region.
    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.expanded == expanded {
            return;
        }
        self.expanded = expanded;
        if let Some(hook) = self.on_expand_changed.as_ref() {
            hook(expanded, self.active_tab, cx);
        }
        cx.notify();
    }

    pub fn active_tab(&self) -> NotchPanelTab {
        self.active_tab
    }

    /// Selects a tab without telling the app. `app.rs` uses this to restore
    /// `bloom-notch-last-panel` without re-triggering its own tab hook.
    pub fn set_active_tab(&mut self, tab: NotchPanelTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            cx.notify();
        }
    }

    /// The next agent in snapshot order, wrapping. Failed, stale and waiting
    /// agents are normal stops, and the drawer state never changes.
    pub fn cycle_agent(&mut self, cx: &mut Context<Self>) {
        let next = match self.panel_state.selected_id.as_deref() {
            Some(current) => next_agent(&self.panel_state.agents, current).map(str::to_string),
            None => self
                .panel_state
                .agents
                .first()
                .map(|agent| agent.id.clone()),
        };
        let Some(next) = next else {
            return;
        };
        self.panel_state.selected_id = Some(next);
        self.push_selection(cx);
        self.sync_pill_summary();
        mark_data_complete(self.quota.as_ref());
        cx.notify();
    }

    pub fn selected_agent_id(&self) -> Option<&str> {
        self.panel_state.selected_id.as_deref()
    }

    /// Roster size the last snapshot or fixture filled. `live_quota_agents` in
    /// the P7.5 proof reads this, so the number comes from the mounted strip
    /// rather than from a copy of the channel.
    pub fn agent_count(&self) -> usize {
        self.panel_state.agents.len()
    }

    pub fn agent_ids(&self) -> Vec<&str> {
        self.panel_state
            .agents
            .iter()
            .map(|agent| agent.id.as_str())
            .collect()
    }

    /// Agents whose reader answered: anything but the pre-read `waiting` mark.
    /// A live poller has at least one of these; a cached fixture may too, so the
    /// proof prints both numbers rather than trusting this one alone.
    pub fn ready_agent_count(&self) -> usize {
        self.panel_state
            .agents
            .iter()
            .filter(|agent| agent.state != crate::model::quota::QuotaState::Waiting)
            .count()
    }

    pub fn utc_offset_secs(&self) -> i32 {
        self.utc_offset_secs
    }

    /// One poller snapshot lands in the mounted panel and in the pill's mark at
    /// the same time, so the two surfaces can never disagree.
    pub fn set_quota_snapshot(
        &mut self,
        snapshot: QuotaSnapshot,
        utc_offset_secs: i32,
        cx: &mut Context<Self>,
    ) {
        self.panel_state.replace(&snapshot);
        self.utc_offset_secs = utc_offset_secs;
        let now = snapshot_now(&self.panel_state);
        if let Some(quotas) = self.quotas.clone() {
            let state = self.panel_state.clone();
            quotas.update(cx, |panel, cx| {
                panel.set_state(state, cx);
                panel.set_now(now, cx);
            });
        }
        self.sync_pill_summary();
        mark_data_complete(self.quota.as_ref());
        cx.notify();
    }

    pub fn quotas_panel(&self) -> Option<gpui::Entity<QuotasPanel>> {
        self.quotas.clone()
    }

    pub fn music_panel(&self) -> Option<gpui::Entity<MusicPanel>> {
        self.music.clone()
    }

    pub fn overview_panel(&self) -> Option<gpui::Entity<OverviewPanel>> {
        self.overview.clone()
    }

    pub fn status_panel(&self) -> Option<gpui::Entity<StatusPanel>> {
        self.status.clone()
    }

    pub fn pet_panel(&self) -> Option<gpui::Entity<PetPanel>> {
        self.pet.clone()
    }

    /// Typed hooks. `on_shelf_drag` is forwarded to the mounted overview panel;
    /// without one there is nowhere to drop it, so it is ignored rather than
    /// stored and applied to a panel that will never exist.
    pub fn set_callbacks(
        &mut self,
        on_expand: Option<ExpandChangedHook>,
        on_tab: Option<TabChangedHook>,
        on_shelf_drag: Option<ShelfDragOut>,
        cx: &mut Context<Self>,
    ) {
        self.on_expand_changed = on_expand;
        self.on_tab_changed = on_tab;
        if let (Some(hook), Some(overview)) = (on_shelf_drag, self.overview.clone()) {
            overview.update(cx, |panel, _cx| panel.set_shelf_drag_out(hook));
        }
    }

    /// The footprint the notch window has to cover: the resting pill, or the
    /// pill plus the open drawer.
    pub fn content_extent(&self) -> ContentExtent {
        if self.expanded {
            ContentExtent {
                w: EXPANDED_W,
                h: EXPANDED_H,
            }
        } else {
            ContentExtent {
                w: RESTING_PX,
                h: self.mode.pill_height(ContentExtent {
                    w: RESTING_PX,
                    h: PILL_HEIGHT,
                }),
            }
        }
    }

    fn select_tab(&mut self, tab: NotchPanelTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            if let Some(hook) = self.on_tab_changed.as_ref() {
                hook(tab, cx);
            }
            cx.notify();
        }
    }

    /// Mirrors the selected agent into the mounted quota panel.
    fn push_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(quotas) = self.quotas.clone() {
            let state = self.panel_state.clone();
            quotas.update(cx, |panel, cx| panel.set_state(state, cx));
        }
    }

    /// The pill's label and percent follow the selected agent, so a mark cycle
    /// is visible without opening the drawer.
    fn sync_pill_summary(&mut self) {
        let Some(agent) = self.panel_state.selected() else {
            return;
        };
        self.label = SharedString::from(agent_name(&agent.id).to_string());
        self.quota = SharedString::from(summary_text(agent));
    }

    fn mark_badge(&self) -> &'static str {
        match self.panel_state.selected() {
            Some(agent) => agent_badge(&agent.id),
            None => "BL",
        }
    }

    fn mark_color(&self) -> u32 {
        match self
            .panel_state
            .selected()
            .and_then(QuotaAgent::used_percent)
        {
            Some(percent) => band_for(percent).color(),
            None => theme::TEXT_MUTED,
        }
    }

    fn set_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.hovered = hovered;
        self.hover
            .set_target(if hovered { HOVER_PX } else { RESTING_PX });
        if self.animating {
            return;
        }
        self.animating = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(FRAME_MS))
                .await;
            let settled = this.update(cx, |strip, cx| {
                strip.hover.step(Duration::from_millis(FRAME_MS));
                cx.notify();
                if strip.hover.settled() {
                    strip.animating = false;
                    true
                } else {
                    false
                }
            });
            match settled {
                Ok(true) => break,
                Ok(false) => {}
                // The view was dropped; the spring has nothing left to move.
                Err(_) => break,
            }
        })
        .detach();
    }
}

impl Default for NotchStrip {
    fn default() -> Self {
        Self::new()
    }
}

/// `bloom-theme-opacity` clamped to the no-blur floor. A non-finite value keeps
/// the floor rather than painting an undefined alpha.
pub fn clamp_fill_alpha(opacity: f32) -> f32 {
    if opacity.is_finite() {
        opacity.clamp(MIN_FILL_ALPHA, 1.0)
    } else {
        MIN_FILL_ALPHA
    }
}

/// The pill fill at the requested alpha, as `0xRRGGBBAA`.
fn fill_color(opacity: f32) -> Rgba {
    let alpha = (clamp_fill_alpha(opacity) * 255.0).round() as u32;
    rgba((theme::PILL_BG << 8) | alpha)
}

impl NotchStrip {
    /// The resting pill. The agent mark is its own hit target: a click cycles
    /// the agent and stops there, so the pill's toggle never sees it.
    fn pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let value = ((self.hover.value - RESTING_PX) / (HOVER_PX - RESTING_PX)).clamp(0.0, 1.2);
        let pill_w = RESTING_PX + 20.0 * value;
        let base_h = self.mode.pill_height(ContentExtent {
            w: RESTING_PX,
            h: PILL_HEIGHT,
        });
        let pill_h = base_h + 4.0 * value;
        let radii = TopRoundingPlan::solve(self.mode, self.scale, self.corners_enabled);
        let badge = self.mark_badge();
        let dot_color = self.mark_color();

        radii
            .apply(
                div()
                    .w(px(pill_w))
                    .h(px(pill_h))
                    .mt(px(theme::SPACE_1 - 2.0 * value))
                    .bg(fill_color(self.opacity))
                    .border_1()
                    .border_color(rgb(theme::PILL_BORDER))
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(theme::SPACE_3))
                    .gap(px(theme::SPACE_2))
                    .child(
                        div()
                            .id("notch-agent-mark")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded(px(4.0))
                                    .bg(rgb(dot_color)),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::TYPE_LABEL))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme::TEXT_PRIMARY))
                                    .child(badge),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|strip, _: &MouseDownEvent, _window, cx| {
                                    // The mark never opens the drawer.
                                    cx.stop_propagation();
                                    strip.cycle_agent(cx);
                                }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TYPE_LABEL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .child(self.label.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(theme::TYPE_VALUE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(self.quota.clone()),
                    ),
            )
            .id("bloom-notch")
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|strip, _: &MouseDownEvent, _window, cx| {
                    // An unmounted strip has nothing to show, so it must not
                    // report an open drawer the app would try to size.
                    if strip.quotas.is_none() {
                        return;
                    }
                    let expanded = !strip.is_expanded();
                    strip.set_expanded(expanded, cx);
                }),
            )
            .on_hover(
                cx.listener(|strip, hovered: &bool, _window, cx| strip.set_hovered(*hovered, cx)),
            )
            .into_any_element()
    }

    /// The open drawer: the same matte material as the pill, square at the top
    /// so it reads as one surface growing downward.
    fn drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_1));
        for tab in NotchPanelTab::ALL {
            let active = tab == self.active_tab;
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("notch-tab-{}", tab.as_key())))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(theme::RADIUS_BADGE))
                    .border_1()
                    .border_color(rgb(if active {
                        theme::ACCENT
                    } else {
                        MATERIAL_BORDER
                    }))
                    .bg(rgb(if active { 0x123326 } else { 0x141418 }))
                    .text_size(px(theme::TYPE_LABEL))
                    .text_color(rgb(if active {
                        theme::ACCENT
                    } else {
                        MATERIAL_MUTED
                    }))
                    .cursor_pointer()
                    .child(tab.label())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |strip, _: &MouseDownEvent, _window, cx| {
                            strip.select_tab(tab, cx);
                        }),
                    ),
            );
        }

        div()
            .w(px(EXPANDED_W))
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .p(px(theme::SPACE_2))
            .rounded_b(px(theme::RADIUS_CARD))
            .bg(rgba(MATERIAL_FILL))
            .border_1()
            .border_color(rgb(MATERIAL_BORDER))
            .text_color(rgb(MATERIAL_TEXT))
            .child(tabs)
            .child(self.tab_body())
            .into_any_element()
    }

    fn tab_body(&self) -> AnyElement {
        match self.active_tab {
            NotchPanelTab::Quotas => panel_element(self.quotas.as_ref()),
            NotchPanelTab::Music => panel_element(self.music.as_ref()),
            NotchPanelTab::Overview => panel_element(self.overview.as_ref()),
            NotchPanelTab::Status => panel_element(self.status.as_ref()),
            NotchPanelTab::Pet => panel_element(self.pet.as_ref()),
        }
    }
}

impl Render for NotchStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_RENDER: AtomicBool = AtomicBool::new(false);
        if !FIRST_RENDER.swap(true, Ordering::SeqCst) {
            crate::mark("first_render_ms");
        }
        // Frame one and a failed read both paint `--`; the mark means a real
        // reading reached the notch, not that the window opened.
        mark_data_complete(self.quota.as_ref());

        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .child(self.pill(cx));
        if self.expanded {
            root = root.child(self.drawer(cx));
        }
        root
    }
}

/// Renders a mounted panel, or an empty box before `app.rs` mounts one.
fn panel_element<T: Render + 'static>(panel: Option<&gpui::Entity<T>>) -> AnyElement {
    match panel {
        Some(panel) => panel.clone().into_any_element(),
        None => div().into_any_element(),
    }
}

/// One mount-free detail: the pill's right-hand text for the selected agent.
fn summary_text(agent: &QuotaAgent) -> String {
    match agent.used_percent() {
        Some(percent) => format!("{}%", whole_percent(percent)),
        None => agent.state.label().to_string(),
    }
}

/// The two-letter mark the pill paints. `BL` is the no-snapshot placeholder.
fn agent_badge(id: &str) -> &'static str {
    match id {
        "claude" => "CL",
        "kiro" => "KI",
        "codex" => "CX",
        "opendesign" => "OD",
        "copilot" => "CP",
        "devin" => "DV",
        "antigravity" => "AG",
        "grokbot" => "GB",
        "commandcode" => "CC",
        "qoder" => "QD",
        "opencode" => "OC",
        _ => "BL",
    }
}

/// The newest observation plus two minutes, matching `app::quota_now`, so a
/// snapshot that arrives without a clock still paints live countdowns.
fn snapshot_now(state: &QuotaPanelState) -> QuotaInstant {
    state
        .agents
        .iter()
        .filter_map(QuotaAgent::observed_instant)
        .max()
        .map(|at| QuotaInstant::from_unix(at.unix + 120))
        .unwrap_or(QuotaInstant::from_unix(0))
}

fn mark_data_complete(quota: &str) {
    static DATA_COMPLETE: AtomicBool = AtomicBool::new(false);
    if quota != "--" && !DATA_COMPLETE.swap(true, Ordering::SeqCst) {
        crate::mark("data_complete_ms");
    }
}

// The P2 no-blur material decision, exactly as the evidence table quotes it.
pub const MATERIAL_FILL: u32 = 0x0a0a0cf0;
pub const MATERIAL_BORDER: u32 = 0x27272a;
pub const MATERIAL_TEXT: u32 = 0xf4f4f5;
pub const MATERIAL_MUTED: u32 = 0xa1a1aa;

pub const MATERIAL_PANEL_W: f32 = 220.0;
pub const MATERIAL_PANEL_H: f32 = 300.0;
pub const MATERIAL_PILL_W: f32 = 200.0;
pub const MATERIAL_PILL_H: f32 = 40.0;

/// Background of one reference panel in the material comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialBg {
    Solid(u32),
    Gradient(u32, u32),
}

/// The five reference backgrounds the operator compares the pill against.
pub const MATERIAL_PANELS: [(&str, MaterialBg); 5] = [
    ("Light document  #f4f4f5", MaterialBg::Solid(0xf4f4f5)),
    ("Dark document  #18181b", MaterialBg::Solid(0x18181b)),
    (
        "Photo / colour  #2563eb → #f59e0b",
        MaterialBg::Gradient(0x2563eb, 0xf59e0b),
    ),
    ("Pure white  #ffffff", MaterialBg::Solid(0xffffff)),
    ("Pure black  #000000", MaterialBg::Solid(0x000000)),
];

/// `--material-shots` root view: the matte pill over every reference
/// background, with no blur anywhere.
pub struct MaterialPreview;

fn material_pill() -> impl IntoElement {
    div()
        .absolute()
        .top(px((MATERIAL_PANEL_H - MATERIAL_PILL_H) / 2.0))
        .left(px((MATERIAL_PANEL_W - MATERIAL_PILL_W) / 2.0))
        .w(px(MATERIAL_PILL_W))
        .h(px(MATERIAL_PILL_H))
        .rounded(px(MATERIAL_PILL_H * 0.5))
        .bg(rgba(MATERIAL_FILL))
        .border_1()
        .border_color(rgb(MATERIAL_BORDER))
        .flex()
        .flex_row()
        .items_center()
        .px(px(theme::SPACE_3))
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .w(px(8.0))
                .h(px(8.0))
                .rounded(px(4.0))
                .bg(rgb(theme::STATUS_ACTIVE)),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MATERIAL_TEXT))
                .child("BLOOM"),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_size(px(theme::TYPE_VALUE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(MATERIAL_MUTED))
                .child("--"),
        )
}

fn material_panel(title: &str, background: MaterialBg) -> impl IntoElement {
    let panel = match background {
        MaterialBg::Solid(color) => div().bg(rgb(color)),
        MaterialBg::Gradient(from, to) => div().bg(linear_gradient(
            90.0,
            linear_color_stop(rgb(from), 0.0),
            linear_color_stop(rgb(to), 1.0),
        )),
    };

    div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(MATERIAL_MUTED))
                .child(String::from(title)),
        )
        .child(
            panel
                .relative()
                .w(px(MATERIAL_PANEL_W))
                .h(px(MATERIAL_PANEL_H))
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(0x2a2a30))
                .child(material_pill()),
        )
}

impl Render for MaterialPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut row = div().flex().flex_row().gap(px(theme::SPACE_3));
        for (title, background) in MATERIAL_PANELS {
            row = row.child(material_panel(title, background));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_3))
            .p(px(16.0))
            .bg(rgb(0x141418))
            .text_color(rgb(MATERIAL_TEXT))
            .child(div().text_size(px(theme::TYPE_VALUE)).child(
                "Bloom notch material without backdrop-filter: #0a0a0c @ 0.94, 1 px #27272a border",
            ))
            .child(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_rounding_plan_sets_only_the_top_style_corners() {
        use gpui::{AbsoluteLength, Styled};

        let radii = TopRoundingPlan::solve(NotchMode::Fixed, 1.0, true);
        let mut element = radii.apply(div());
        let style = element.style();
        assert_eq!(
            style.corner_radii.top_left,
            Some(AbsoluteLength::Pixels(px(20.0)))
        );
        assert_eq!(
            style.corner_radii.top_right,
            Some(AbsoluteLength::Pixels(px(20.0)))
        );
        assert_eq!(style.corner_radii.bottom_left, None);
        assert_eq!(style.corner_radii.bottom_right, None);
    }

    #[test]
    fn fill_alpha_never_drops_below_the_contrast_floor() {
        assert_eq!(clamp_fill_alpha(0.80), MIN_FILL_ALPHA);
        assert_eq!(clamp_fill_alpha(0.94), 0.94);
        assert_eq!(clamp_fill_alpha(1.5), 1.0);
        assert_eq!(clamp_fill_alpha(f32::NAN), MIN_FILL_ALPHA);
    }

    #[test]
    fn fill_color_carries_the_alpha_in_the_low_byte() {
        // 0.94 * 255 = 239.7, which rounds to 240 = 0xf0.
        assert_eq!(fill_color(0.94), rgba(0x0a0a0cf0));
        assert_eq!(fill_color(1.0), rgba(0x0a0a0cff));
        assert_eq!(rgba(MATERIAL_FILL), fill_color(MIN_FILL_ALPHA));
    }

    #[test]
    fn notch_mode_sets_the_resting_pill_height() {
        let extent = ContentExtent {
            w: RESTING_PX,
            h: PILL_HEIGHT,
        };
        assert_eq!(NotchMode::Fixed.pill_height(extent), 40.0);
        assert_eq!(NotchMode::Smart.pill_height(extent), 40.0);
        assert_eq!(NotchMode::Peek.pill_height(extent), 12.0);
    }

    #[test]
    fn material_panels_are_the_five_reference_backgrounds() {
        assert_eq!(MATERIAL_PANELS.len(), 5);
        assert_eq!(MATERIAL_PANELS[0].1, MaterialBg::Solid(0xf4f4f5));
        assert_eq!(MATERIAL_PANELS[1].1, MaterialBg::Solid(0x18181b));
        assert_eq!(
            MATERIAL_PANELS[2].1,
            MaterialBg::Gradient(0x2563eb, 0xf59e0b)
        );
        assert_eq!(MATERIAL_PANELS[3].1, MaterialBg::Solid(0xffffff));
        assert_eq!(MATERIAL_PANELS[4].1, MaterialBg::Solid(0x000000));
    }

    #[test]
    fn unmounted_strip_stays_panel_free() {
        let strip = NotchStrip::new();
        assert!(!strip.is_expanded());
        assert_eq!(strip.active_tab(), NotchPanelTab::Quotas);
        assert!(strip.quotas_panel().is_none());
        assert!(strip.music_panel().is_none());
        assert!(strip.overview_panel().is_none());
        assert!(strip.status_panel().is_none());
        assert!(strip.pet_panel().is_none());
        assert_eq!(strip.selected_agent_id(), None);
        assert_eq!(strip.content_extent().w, RESTING_PX);
    }

    #[gpui::test]
    async fn mark_click_cycles_all_agents_including_failed_without_expanding(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::model::quota::{QuotaAgent, QuotaSnapshot, QuotaState};

        let readings = ["claude", "devin", "qoder"]
            .into_iter()
            .zip([QuotaState::Ok, QuotaState::Failed, QuotaState::Waiting])
            .map(|(id, state)| {
                let mut agent = QuotaAgent::waiting(id);
                agent.state = state;
                if state == QuotaState::Ok {
                    agent.used = Some(42.0);
                }
                agent
            })
            .collect();
        let snapshot = QuotaSnapshot { readings };

        let strip = cx.update(|cx| cx.new(NotchStrip::new_mounted));
        cx.update(|cx| {
            strip.update(cx, |strip, cx| {
                strip.set_quota_snapshot(snapshot, 0, cx);
                assert_eq!(strip.selected_agent_id(), Some("claude"));
                assert_eq!(strip.label(), "Claude");

                let mut visited = vec![strip.selected_agent_id().unwrap().to_string()];
                for _ in 0..4 {
                    strip.cycle_agent(cx);
                    visited.push(strip.selected_agent_id().unwrap().to_string());
                    assert!(
                        !strip.is_expanded(),
                        "a mark click must never open the drawer"
                    );
                }

                assert_eq!(
                    visited,
                    ["claude", "devin", "qoder", "claude", "devin"],
                    "every agent, degraded ones included, is one step in order"
                );
                assert_eq!(strip.label(), "Devin");
            });
        });
    }

    #[gpui::test]
    async fn pill_toggle_expands_and_switches_all_five_panels(cx: &mut gpui::TestAppContext) {
        // A real drawn frame proves the mounted panels paint, not just exist.
        let (strip, cx) = cx.add_window_view(|_window, cx| NotchStrip::new_mounted(cx));
        cx.update(|window, cx| {
            let _ = window.draw(cx);

            strip.update(cx, |strip, cx| {
                assert!(strip.quotas_panel().is_some());
                assert!(strip.music_panel().is_some());
                assert!(strip.overview_panel().is_some());
                assert!(strip.status_panel().is_some());
                assert!(strip.pet_panel().is_some());

                let collapsed = strip.content_extent();
                assert!(!strip.is_expanded());

                strip.set_expanded(true, cx);
                assert!(strip.is_expanded());
                let expanded = strip.content_extent();
                assert!(
                    expanded.w > collapsed.w,
                    "the drawer is wider than the pill"
                );
                assert!(
                    expanded.h > collapsed.h,
                    "the drawer is taller than the pill"
                );

                for tab in NotchPanelTab::ALL {
                    strip.set_active_tab(tab, cx);
                    assert_eq!(strip.active_tab(), tab);
                    assert_eq!(NotchPanelTab::from_key(tab.as_key()), Some(tab));
                }
            });
            let _ = window.draw(cx);

            strip.update(cx, |strip, cx| {
                strip.set_expanded(false, cx);
                assert!(!strip.is_expanded());
                let back = strip.content_extent();
                assert_eq!(back.w, RESTING_PX);
                assert_eq!(back.h, 40.0);
            });
            let _ = window.draw(cx);
        });
    }
}
