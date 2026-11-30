//! On-demand HUD: volume, brightness, and per-app mixer overlays.
//!
//! The HUD is created on the first input event and destroyed after 60 s of
//! silence, so an idle machine holds no extra window. Everything that decides
//! lifetime, content, and z-order is pure and unit-tested here; the app layer
//! only creates and removes the real window from [`HudAction`].
//!
//! The view paints the compact matte 3.11 overlay: a dark card with a label,
//! a value, and a thin bar.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use gpui::{div, prelude::*, px, rgb, rgba, Context, FontWeight, Render, SharedString, Window};

use crate::model::theme;

/// Idle time before the HUD window is destroyed. One minute, matching 3.11.
pub const HUD_IDLE_DESTROY_SECS: u64 = 60;
const HUD_IDLE_DESTROY_MS: u64 = HUD_IDLE_DESTROY_SECS * 1_000;

/// Compact OSD card width in logical pixels.
pub const HUD_W: f32 = 220.0;
const HUD_BAR_H: f32 = 6.0;
const HUD_BAR_TRACK: u32 = 0x1f1f25;
const HUD_FILL: u32 = 0x0a0a0cf0;

/// `--bench-hud` arms this immediately before opening the window; the HUD
/// root's first render records the interval. GPUI 0.2.2 exposes no "first
/// presented frame" callback, so the root render is the measurable proxy — it
/// is the frame whose content the capture sees.
static PAINT_ARMED: AtomicBool = AtomicBool::new(false);
static PAINT_MICROS: AtomicU64 = AtomicU64::new(0);
static PAINT_ARM: Mutex<Option<Instant>> = Mutex::new(None);

pub fn arm_hud_paint() {
    if let Ok(mut slot) = PAINT_ARM.lock() {
        *slot = Some(Instant::now());
    }
    PAINT_MICROS.store(0, Ordering::SeqCst);
    PAINT_ARMED.store(true, Ordering::SeqCst);
}

/// Milliseconds from [`arm_hud_paint`] to the HUD's first render, or `None`
/// while that render has not happened or the probe was already taken.
pub fn take_hud_paint_ms() -> Option<f64> {
    let micros = PAINT_MICROS.load(Ordering::SeqCst);
    (micros > 0).then(|| micros as f64 / 1000.0)
}

fn record_hud_paint() {
    if !PAINT_ARMED.swap(false, Ordering::SeqCst) {
        return;
    }
    let start = PAINT_ARM.lock().ok().and_then(|slot| *slot);
    if let Some(start) = start {
        // `max(1)` keeps a sub-microsecond render distinguishable from "not
        // measured", which `take_hud_paint_ms` reports as `None`.
        PAINT_MICROS.store(start.elapsed().as_micros().max(1) as u64, Ordering::SeqCst);
    }
}

/// One row of the per-app mixer after mapping raw audio sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixerSessionRow {
    pub id: String,
    pub app_name: String,
    pub volume: u8,
    pub muted: bool,
}

/// A session as reported by the audio service before mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct RawAudioSession {
    pub id: String,
    pub app_name: String,
    pub volume: f32,
    pub muted: bool,
}

/// What the HUD is currently showing.
#[derive(Clone, Debug, PartialEq)]
pub enum HudKind {
    Volume { percent: u8, muted: bool },
    Brightness { percent: u8 },
    Mixer { sessions: Vec<MixerSessionRow> },
}

/// Clamps a raw float volume to a whole percentage. Non-finite values become 0
/// rather than an undefined bar.
fn clamp_percent(volume: f32) -> u8 {
    if volume.is_finite() {
        volume.clamp(0.0, 100.0).round() as u8
    } else {
        0
    }
}

/// Collapses raw audio sessions into mixer rows.
///
/// Sessions are keyed by their normalized id (trimmed, ASCII-lowercased). A
/// repeated id keeps its first-seen position and app name, and takes the newest
/// volume and mute state, so a session that reports twice never paints twice.
pub fn map_mixer_sessions(raw: &[RawAudioSession]) -> Vec<MixerSessionRow> {
    let mut rows: Vec<MixerSessionRow> = Vec::with_capacity(raw.len());
    for session in raw {
        let key = session.id.trim().to_ascii_lowercase();
        let volume = clamp_percent(session.volume);
        if let Some(row) = rows.iter_mut().find(|row| row.id == key) {
            row.volume = volume;
            row.muted = session.muted;
            continue;
        }
        rows.push(MixerSessionRow {
            id: key,
            app_name: session.app_name.clone(),
            volume,
            muted: session.muted,
        });
    }
    rows
}

/// Where the HUD window lifecycle currently stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HudState {
    /// Never allocated. The boot state: no HUD window exists yet.
    #[default]
    Destroyed,
    Visible {
        kind: HudKind,
        destroy_at_ms: u64,
    },
}

/// What the app layer should do with the HUD window right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudAction {
    StayVisible,
    DestroyWindow,
    Idle,
}

/// Pure lifecycle for the HUD window, driven by input events and the app tick.
#[derive(Clone, Debug, Default)]
pub struct HudLifecycle {
    state: HudState,
}

impl HudLifecycle {
    pub fn new() -> Self {
        Self {
            state: HudState::Destroyed,
        }
    }

    pub fn state(&self) -> &HudState {
        &self.state
    }

    pub fn is_visible(&self) -> bool {
        matches!(self.state, HudState::Visible { .. })
    }

    /// A volume, brightness, or mixer event. Any event while a fullscreen app is
    /// in front is suppressed: the HUD never paints over fullscreen. Otherwise
    /// the deadline restarts at `now_ms + 60 s`.
    pub fn on_event(&mut self, kind: HudKind, now_ms: u64, fullscreen_active: bool) -> HudAction {
        if fullscreen_active {
            self.state = HudState::Destroyed;
            return HudAction::DestroyWindow;
        }
        self.state = HudState::Visible {
            kind,
            destroy_at_ms: now_ms.saturating_add(HUD_IDLE_DESTROY_MS),
        };
        HudAction::StayVisible
    }

    /// Advances the clock. The window is destroyed exactly at the deadline.
    pub fn tick(&mut self, now_ms: u64) -> HudAction {
        let destroy_at_ms = match &self.state {
            HudState::Destroyed => return HudAction::Idle,
            HudState::Visible { destroy_at_ms, .. } => *destroy_at_ms,
        };
        if now_ms >= destroy_at_ms {
            self.state = HudState::Destroyed;
            HudAction::DestroyWindow
        } else {
            HudAction::StayVisible
        }
    }
}

/// The HUD's fixed z-order rule. It sits directly above the notch, never takes
/// foreground, and stays hidden while a fullscreen app is in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudZOrderDecision {
    pub hud_above_notch: bool,
    pub no_activate: bool,
    pub suppressed_in_fullscreen: bool,
}

impl HudZOrderDecision {
    pub fn rule() -> Self {
        Self {
            hud_above_notch: true,
            no_activate: true,
            suppressed_in_fullscreen: true,
        }
    }

    pub fn should_show(&self, fullscreen_active: bool) -> bool {
        self.hud_above_notch
            && self.no_activate
            && !(self.suppressed_in_fullscreen && fullscreen_active)
    }
}

/// The matte OSD card.
pub struct HudView {
    kind: HudKind,
}

impl HudView {
    pub fn new(kind: HudKind) -> Self {
        Self { kind }
    }

    pub fn kind(&self) -> &HudKind {
        &self.kind
    }

    pub fn set_kind(&mut self, kind: HudKind, cx: &mut Context<Self>) {
        if self.kind != kind {
            self.kind = kind;
            cx.notify();
        }
    }
}

fn label_and_value(kind: &HudKind) -> (SharedString, SharedString) {
    match kind {
        HudKind::Volume { percent, muted } => (
            SharedString::from("Volume"),
            SharedString::from(if *muted {
                format!("Muted · {percent}%")
            } else {
                format!("{percent}%")
            }),
        ),
        HudKind::Brightness { percent } => (
            SharedString::from("Brightness"),
            SharedString::from(format!("{percent}%")),
        ),
        HudKind::Mixer { sessions } => (
            SharedString::from("Mixer"),
            SharedString::from(format!("{} apps", sessions.len())),
        ),
    }
}

fn bar(percent: u8, dimmed: bool) -> impl IntoElement {
    let fill = if dimmed {
        theme::TEXT_MUTED
    } else {
        theme::ACCENT
    };
    div()
        .h(px(HUD_BAR_H))
        .w_full()
        .rounded(px(HUD_BAR_H * 0.5))
        .bg(rgb(HUD_BAR_TRACK))
        .child(
            div()
                .h_full()
                .w(px(
                    (HUD_W - 2.0 * theme::SPACE_3) * f32::from(percent) / 100.0
                ))
                .rounded(px(HUD_BAR_H * 0.5))
                .bg(rgb(fill)),
        )
}

fn header(title: SharedString, value: SharedString) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT_PRIMARY))
                .child(title),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_VALUE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme::TEXT_MUTED))
                .child(value),
        )
}

impl Render for HudView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        record_hud_paint();
        let (title, value) = label_and_value(&self.kind);

        let body = match &self.kind {
            HudKind::Volume { percent, muted } => div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .child(header(title, value))
                .child(bar(*percent, *muted)),
            HudKind::Brightness { percent } => div()
                .flex()
                .flex_col()
                .gap(px(theme::SPACE_2))
                .child(header(title, value))
                .child(bar(*percent, false)),
            HudKind::Mixer { sessions } => {
                let mut list = div().flex().flex_col().gap(px(theme::SPACE_1));
                for session in sessions {
                    list = list.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(theme::SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(theme::TYPE_LABEL))
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(SharedString::from(session.app_name.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(theme::TYPE_LABEL))
                                            .text_color(rgb(theme::TEXT_MUTED))
                                            .child(SharedString::from(format!(
                                                "{}{}%",
                                                if session.muted { "Muted · " } else { "" },
                                                session.volume
                                            ))),
                                    ),
                            )
                            .child(bar(session.volume, session.muted)),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_2))
                    .child(header(title, value))
                    .child(list)
            }
        };

        div()
            .w(px(HUD_W))
            .p(px(theme::SPACE_3))
            .rounded(px(theme::RADIUS_CARD))
            .bg(rgba(HUD_FILL))
            .border_1()
            .border_color(rgb(theme::PILL_BORDER))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(percent: u8) -> HudKind {
        HudKind::Volume {
            percent,
            muted: false,
        }
    }

    #[test]
    fn hud_destroy_deadline_is_60s_and_resets_on_input() {
        assert_eq!(HUD_IDLE_DESTROY_SECS, 60);

        // Boot: nothing is allocated and the tick stays idle.
        let mut hud = HudLifecycle::new();
        assert_eq!(hud.state(), &HudState::Destroyed);
        assert_eq!(hud.tick(0), HudAction::Idle);

        // First input creates the HUD with a 60 s deadline.
        assert_eq!(
            hud.on_event(volume(40), 1_000, false),
            HudAction::StayVisible
        );
        assert_eq!(
            hud.state(),
            &HudState::Visible {
                kind: volume(40),
                destroy_at_ms: 61_000,
            }
        );
        assert_eq!(hud.tick(60_999), HudAction::StayVisible);

        // Every further input restarts the full 60 s window.
        hud.on_event(volume(55), 50_000, false);
        assert_eq!(
            hud.state(),
            &HudState::Visible {
                kind: volume(55),
                destroy_at_ms: 110_000,
            }
        );
        assert_eq!(hud.tick(109_999), HudAction::StayVisible);

        // Exactly at the deadline the window is destroyed.
        assert_eq!(hud.tick(110_000), HudAction::DestroyWindow);
        assert_eq!(hud.state(), &HudState::Destroyed);
        assert_eq!(hud.tick(110_001), HudAction::Idle);

        // Fullscreen suppresses the event entirely; the HUD never appears.
        let mut fullscreen = HudLifecycle::new();
        assert_eq!(
            fullscreen.on_event(volume(10), 5_000, true),
            HudAction::DestroyWindow
        );
        assert_eq!(fullscreen.state(), &HudState::Destroyed);
        assert_eq!(fullscreen.tick(5_001), HudAction::Idle);
    }

    #[test]
    fn hud_z_order_keeps_notch_below_and_never_foregrounds() {
        let rule = HudZOrderDecision::rule();
        assert!(rule.hud_above_notch);
        assert!(rule.no_activate);
        assert!(rule.suppressed_in_fullscreen);

        assert!(rule.should_show(false));
        assert!(!rule.should_show(true));
    }

    #[test]
    fn per_app_mixer_maps_sessions_to_rows_without_duplicates() {
        let raw = vec![
            RawAudioSession {
                id: "Spotify.exe".into(),
                app_name: "Spotify".into(),
                volume: 40.0,
                muted: false,
            },
            RawAudioSession {
                id: "chrome.exe".into(),
                app_name: "Chrome".into(),
                volume: 180.0,
                muted: false,
            },
            // Same session reported again: newest volume and mute win, and the
            // row keeps its first-seen position.
            RawAudioSession {
                id: "  spotify.EXE ".into(),
                app_name: "Spotify (updated)".into(),
                volume: 65.0,
                muted: true,
            },
        ];

        let rows = map_mixer_sessions(&raw);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "spotify.exe");
        assert_eq!(rows[0].app_name, "Spotify");
        assert_eq!(rows[0].volume, 65);
        assert!(rows[0].muted);
        assert_eq!(rows[1].id, "chrome.exe");
        assert_eq!(rows[1].volume, 100);

        // Every id appears once, and volumes stay inside 0..=100.
        let mut seen = std::collections::BTreeSet::new();
        for row in &rows {
            assert!(seen.insert(row.id.clone()), "duplicate row {}", row.id);
            assert!(row.volume <= 100);
        }

        let clamped = map_mixer_sessions(&[RawAudioSession {
            id: "nan".into(),
            app_name: "Broken".into(),
            volume: f32::NAN,
            muted: false,
        }]);
        assert_eq!(clamped[0].volume, 0);
    }
}
