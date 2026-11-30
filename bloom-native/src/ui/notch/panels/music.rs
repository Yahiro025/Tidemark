//! Music panel: now-playing, transport, queue drawer, synced lyrics, and the
//! coalesced FFT bars.
//!
//! The view is driven entirely by [`MusicPanelSnapshot`]. It never reads a
//! service, the platform layer, or a process, so `app.rs` stays the only place
//! that turns playback state into pixels (`layer_purity` rule 3). Transport and
//! seek travel back out through [`MusicAction`] callbacks.

use std::sync::Arc;

use gpui::{
    div, prelude::*, px, relative, rgb, App, ClickEvent, Context, FontWeight, IntoElement, Render,
    SharedString, Window,
};
use smallvec::SmallVec;

use crate::model::theme;

/// The lyric viewport is exactly three lines; the notch must not grow per line.
pub const LYRIC_VIEWPORT_LINES: usize = 3;
/// Height reserved for the three-line viewport, matching 3.11's slot.
pub const LYRIC_SLOT_HEIGHT: f32 = 52.0;
/// The compact row's height, matching the resting pill.
pub const COMPACT_BAR_HEIGHT: f32 = 40.0;
/// Bars drawn in the panel. The spectrum carries up to 64; the narrower ranges
/// are resampled, not truncated, so the top of the band stays visible.
const DRAWN_BARS: usize = 24;

/// How much of the player the panel shows. Classic is the expanded stack;
/// Compact is the single row that fits the resting notch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MusicLayout {
    #[default]
    Classic,
    Compact,
}

/// One row of the queue drawer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueItemView {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration: Option<String>,
    /// The drawer marks the playing row and disables re-selecting it.
    pub current: bool,
}

/// One lyric line as the viewport paints it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricLineView {
    pub t_ms: u64,
    pub text: String,
}

/// Everything the panel needs to paint one frame. `app.rs` builds this from the
/// playback model, the queue state, the lyric sheet, and the latest spectrum.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MusicPanelSnapshot {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The player family, e.g. "Spotify" or "YouTube". A source label is text,
    /// not an enum: SMTC players report their own app name.
    pub source_label: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub layout: MusicLayout,
    pub queue: Vec<QueueItemView>,
    pub queue_open: bool,
    pub lyrics: Vec<LyricLineView>,
    pub lyrics_synced: bool,
    pub active_lyric: Option<usize>,
    /// `0.0..=1.0` per bar, at most 64, from the coalesced audio frame.
    pub bars: SmallVec<[f32; 64]>,
}

/// What the panel asks the app to do. Nothing here touches a player directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MusicAction {
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    Select(String),
    ToggleQueue,
}

pub type MusicActionHandler = Arc<dyn Fn(MusicAction) + Send + Sync>;

/// The panel view. It owns no playback state of its own: a snapshot in, an
/// action out, so the app can rebuild it from the model on any frame.
pub struct MusicPanel {
    snapshot: MusicPanelSnapshot,
    on_action: MusicActionHandler,
}

impl MusicPanel {
    pub fn new(on_action: MusicActionHandler) -> Self {
        Self {
            snapshot: MusicPanelSnapshot::default(),
            on_action,
        }
    }

    pub fn snapshot(&self) -> &MusicPanelSnapshot {
        &self.snapshot
    }

    /// Replaces the frame. Repaints only when something the panel paints moved,
    /// so a 60 Hz audio frame that changes nothing costs no render.
    pub fn set_snapshot(&mut self, snapshot: MusicPanelSnapshot, cx: &mut Context<Self>) {
        if self.snapshot != snapshot {
            self.snapshot = snapshot;
            cx.notify();
        }
    }

    fn dispatch(&self, action: MusicAction) {
        (self.on_action)(action);
    }
}

/// `1:07`, or `1:02:07` past an hour. Used by both the transport row and the
/// queue drawer, so the two can never disagree.
pub fn format_time(ms: u64) -> String {
    let total_seconds = ms / 1000;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// The progress bar's filled share. A player that reports no duration paints
/// an empty bar rather than a full one.
pub fn progress_fraction(position_ms: u64, duration_ms: u64) -> f32 {
    if duration_ms == 0 {
        return 0.0;
    }
    (position_ms as f32 / duration_ms as f32).clamp(0.0, 1.0)
}

/// The `(start, end)` lyric lines to paint: at most three, centered on the
/// active line and clamped at both ends of the sheet.
pub fn visible_lyric_window(lines: usize, active: Option<usize>) -> (usize, usize) {
    if lines == 0 {
        return (0, 0);
    }
    let window = LYRIC_VIEWPORT_LINES.min(lines);
    let active = active.unwrap_or(0).min(lines - 1);
    let start = active.saturating_sub(window / 2).min(lines - window);
    (start, start + window)
}

/// Resamples the spectrum onto `columns` drawn bars by taking each column's
/// loudest bin, so a 64-bin frame keeps every frequency in a 24-bar row.
pub fn bar_level(bars: &[f32], column: usize, columns: usize) -> f32 {
    if columns == 0 || bars.is_empty() || column >= columns {
        return 0.0;
    }
    let start = column * bars.len() / columns;
    let end = (((column + 1) * bars.len()) / columns)
        .max(start + 1)
        .min(bars.len());
    bars[start..end]
        .iter()
        .copied()
        .fold(0.0f32, f32::max)
        .clamp(0.0, 1.0)
}

/// The art badge's letter. An emoji-only or punctuation-only title falls back
/// to the music note rather than painting an empty box.
pub fn art_badge_text(title: &str) -> String {
    title
        .chars()
        .find(|ch| ch.is_alphanumeric())
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "♪".to_owned())
}

fn text(value: &str) -> SharedString {
    SharedString::from(value.to_owned())
}

fn display_title(snapshot: &MusicPanelSnapshot) -> SharedString {
    if snapshot.title.is_empty() {
        text("Nothing playing")
    } else {
        text(&snapshot.title)
    }
}

fn handler<'a>(
    cx: &'a mut Context<MusicPanel>,
    action: MusicAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<'a> {
    cx.listener(move |panel, _event: &ClickEvent, _window, _cx| {
        panel.dispatch(action.clone());
    })
}

fn art_badge(snapshot: &MusicPanelSnapshot, size: f32) -> impl IntoElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded(px(theme::RADIUS_BADGE))
        .bg(rgb(theme::PILL_BORDER))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.45))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme::TEXT_PRIMARY))
        .child(text(&art_badge_text(&snapshot.title)))
}

/// The FFT row. Silence paints a flat baseline instead of an empty gap, so the
/// panel does not resize when audio stops.
fn fft_bars(snapshot: &MusicPanelSnapshot, columns: usize, height: f32) -> impl IntoElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(px(1.0))
        .h(px(height));
    for column in 0..columns {
        let level = bar_level(&snapshot.bars, column, columns);
        let bar_height = (2.0 + level * (height - 2.0)).max(2.0);
        let color = if level > 0.55 {
            theme::ACCENT
        } else {
            theme::TEXT_MUTED
        };
        row = row.child(
            div()
                .w(px(2.0))
                .h(px(bar_height))
                .rounded(px(1.0))
                .bg(rgb(color)),
        );
    }
    row
}

fn compact_bar(snapshot: &MusicPanelSnapshot, cx: &mut Context<MusicPanel>) -> impl IntoElement {
    div()
        .id("music-compact")
        .h(px(COMPACT_BAR_HEIGHT))
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .px(px(theme::SPACE_2))
        .rounded(px(theme::RADIUS_CARD))
        .bg(rgb(theme::PILL_BG))
        .cursor_pointer()
        .on_click(handler(cx, MusicAction::PlayPause))
        .child(art_badge(snapshot, 24.0))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(theme::TYPE_TITLE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .text_ellipsis()
                        .child(display_title(snapshot)),
                )
                .child(
                    div()
                        .text_size(px(theme::TYPE_LABEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .text_ellipsis()
                        .child(text(&snapshot.artist)),
                ),
        )
        .child(fft_bars(snapshot, 8, 20.0))
}

fn header_row(snapshot: &MusicPanelSnapshot) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(art_badge(snapshot, 32.0))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(theme::TYPE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .text_ellipsis()
                        .child(display_title(snapshot)),
                )
                .child(
                    div()
                        .text_size(px(theme::TYPE_LABEL))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .text_ellipsis()
                        .child(text(&snapshot.artist)),
                ),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(text(&snapshot.source_label)),
        )
}

fn progress_row(snapshot: &MusicPanelSnapshot) -> impl IntoElement {
    let fraction = progress_fraction(snapshot.position_ms, snapshot.duration_ms);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(text(&format_time(snapshot.position_ms))),
        )
        .child(
            div()
                .flex_1()
                .h(px(3.0))
                .rounded(px(1.5))
                .bg(rgb(theme::PILL_BORDER))
                .child(
                    div()
                        .w(relative(fraction))
                        .h(px(3.0))
                        .rounded(px(1.5))
                        .bg(rgb(theme::ACCENT)),
                ),
        )
        .child(
            div()
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(theme::TEXT_MUTED))
                .child(text(&format_time(snapshot.duration_ms))),
        )
}

fn transport_button(
    label: &'static str,
    id: &'static str,
    action: MusicAction,
    cx: &mut Context<MusicPanel>,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(24.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_BADGE))
        .bg(rgb(theme::PILL_BORDER))
        .text_size(px(theme::TYPE_LABEL))
        .text_color(rgb(theme::TEXT_PRIMARY))
        .cursor_pointer()
        .on_click(handler(cx, action))
        .child(label)
}

fn transport_row(snapshot: &MusicPanelSnapshot, cx: &mut Context<MusicPanel>) -> impl IntoElement {
    let play_label = if snapshot.playing { "Pause" } else { "Play" };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(theme::SPACE_2))
        .child(transport_button(
            "Prev",
            "music-prev",
            MusicAction::Previous,
            cx,
        ))
        .child(transport_button(
            play_label,
            "music-play",
            MusicAction::PlayPause,
            cx,
        ))
        .child(transport_button(
            "Next",
            "music-next",
            MusicAction::Next,
            cx,
        ))
        .child(div().flex_1())
        .child(transport_button(
            if snapshot.queue_open {
                "Hide queue"
            } else {
                "Queue"
            },
            "music-queue-toggle",
            MusicAction::ToggleQueue,
            cx,
        ))
}

fn lyrics_view(
    snapshot: &MusicPanelSnapshot,
    cx: &mut Context<MusicPanel>,
) -> Option<impl IntoElement> {
    if snapshot.lyrics.is_empty() {
        return None;
    }
    let (start, end) = visible_lyric_window(snapshot.lyrics.len(), snapshot.active_lyric);
    let mut column = div()
        .h(px(LYRIC_SLOT_HEIGHT))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(1.0));
    for (index, line) in snapshot.lyrics[start..end].iter().enumerate() {
        let absolute = start + index;
        let is_active = snapshot.active_lyric == Some(absolute);
        column = column.child(
            div()
                .id(("music-lyric", absolute))
                .text_size(px(theme::TYPE_LABEL))
                .text_color(rgb(if is_active {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_MUTED
                }))
                .text_ellipsis()
                .cursor_pointer()
                .on_click(handler(cx, MusicAction::Seek(line.t_ms)))
                .child(text(&line.text)),
        );
    }
    Some(column)
}

fn queue_view(
    snapshot: &MusicPanelSnapshot,
    cx: &mut Context<MusicPanel>,
) -> Option<impl IntoElement> {
    if !snapshot.queue_open {
        return None;
    }
    let mut list = div()
        .w_full()
        .h(px(120.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(1.0));
    for (index, item) in snapshot.queue.iter().enumerate() {
        let row = div()
            .id(("music-queue", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::SPACE_2))
            .rounded(px(theme::RADIUS_BADGE))
            .px(px(theme::SPACE_1))
            .text_size(px(theme::TYPE_LABEL))
            .text_color(rgb(if item.current {
                theme::STATUS_ACTIVE
            } else {
                theme::TEXT_PRIMARY
            }))
            .cursor_pointer()
            .child(div().flex_1().text_ellipsis().child(text(&item.title)))
            .child(
                div()
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(text(item.duration.as_deref().unwrap_or(""))),
            );
        list = list.child(if item.current {
            row
        } else {
            row.on_click(handler(cx, MusicAction::Select(item.id.clone())))
        });
    }
    Some(list)
}

impl Render for MusicPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.snapshot.clone();
        let root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(theme::SPACE_2))
            .bg(rgb(theme::PILL_BG));
        match snapshot.layout {
            MusicLayout::Compact => root.child(compact_bar(&snapshot, cx)),
            MusicLayout::Classic => root
                .child(header_row(&snapshot))
                .child(progress_row(&snapshot))
                .child(transport_row(&snapshot, cx))
                .child(fft_bars(&snapshot, DRAWN_BARS, 24.0))
                .children(lyrics_view(&snapshot, cx))
                .children(queue_view(&snapshot, cx)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyric_viewport_centers_the_active_line() {
        // Short sheet: the whole sheet, clamped to the viewport.
        assert_eq!(visible_lyric_window(0, None), (0, 0));
        assert_eq!(visible_lyric_window(1, Some(0)), (0, 1));
        assert_eq!(visible_lyric_window(2, Some(1)), (0, 2));

        // Three or more lines: the active line stays in the middle where it
        // can, and the window clamps at both ends.
        assert_eq!(visible_lyric_window(6, Some(0)), (0, 3));
        assert_eq!(visible_lyric_window(6, Some(1)), (0, 3));
        assert_eq!(visible_lyric_window(6, Some(3)), (2, 5));
        assert_eq!(visible_lyric_window(6, Some(5)), (3, 6));
        // A stale index from an older sheet cannot paint outside the new one.
        assert_eq!(visible_lyric_window(4, Some(99)), (1, 4));
        assert_eq!(visible_lyric_window(4, None), (0, 3));

        // Never more than the fixed viewport.
        for lines in 0..12usize {
            for active in 0..12usize {
                let (start, end) = visible_lyric_window(lines, Some(active));
                assert!(end <= lines);
                assert!(end - start <= LYRIC_VIEWPORT_LINES);
            }
        }
    }

    #[test]
    fn progress_and_time_labels_clamp() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(999), "0:00");
        assert_eq!(format_time(1_000), "0:01");
        assert_eq!(format_time(67_000), "1:07");
        assert_eq!(format_time(3_723_000), "1:02:03");

        assert_eq!(progress_fraction(0, 0), 0.0);
        assert_eq!(progress_fraction(5_000, 0), 0.0);
        assert_eq!(progress_fraction(0, 200_000), 0.0);
        assert_eq!(progress_fraction(100_000, 200_000), 0.5);
        assert_eq!(progress_fraction(200_000, 200_000), 1.0);
        assert_eq!(progress_fraction(999_999, 200_000), 1.0);
    }

    #[test]
    fn art_badge_and_bars_never_paint_blank() {
        assert_eq!(art_badge_text("take on me"), "T");
        assert_eq!(art_badge_text("  (4 Non Blondes)"), "4");
        assert_eq!(art_badge_text("—"), "♪");
        assert_eq!(art_badge_text(""), "♪");

        // Sixteen bins drawn as four columns keeps the loudest bin per column.
        let bars: SmallVec<[f32; 64]> = SmallVec::from_slice(&[
            0.0, 0.2, 0.0, 0.4, 0.1, 0.0, 0.9, 0.2, 0.0, 0.0, 0.3, 0.1, 0.0, 0.5, 0.0, 0.0,
        ]);
        assert_eq!(bar_level(&bars, 0, 4), 0.4);
        assert_eq!(bar_level(&bars, 1, 4), 0.9);
        assert_eq!(bar_level(&bars, 2, 4), 0.3);
        assert_eq!(bar_level(&bars, 3, 4), 0.5);
        // Out of range or empty never panics.
        assert_eq!(bar_level(&bars, 9, 4), 0.0);
        assert_eq!(bar_level(&bars, 0, 0), 0.0);
        assert_eq!(bar_level(&[], 0, 4), 0.0);
        // Levels outside the painted range are clamped.
        assert_eq!(bar_level(&[-1.0, 2.0], 0, 1), 1.0);
    }
}
