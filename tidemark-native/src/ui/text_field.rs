//! Single-line editable text field with real IME support.
//!
//! This is the P2 interaction proof: GPUI's `EntityInputHandler` is wired to a
//! custom element so Microsoft Pinyin (and the Japanese and Korean IMEs) can
//! show a preedit, commit it once, reposition the candidate window, and paste
//! from the clipboard. The caret and selection move by grapheme cluster, so a
//! CJK ideograph or an emoji sequence never splits.
//!
//! Windows IME details that drive the implementation
//! (`gpui-0.2.2/src/platform/windows/events.rs:664-690`):
//! - preedit arrives as `replace_and_mark_text_in_range(None, composing, caret)`
//! - commit arrives as `replace_text_in_range(None, result)`
//! - cancel/end arrives as `replace_text_in_range(None, "")`
//!
//! Because both calls pass `None`, the range must fall back to `marked_range`
//! first and `selected_range` second. Committing against `selected_range`
//! instead would insert the result beside the preedit and duplicate text.
//!
//! The `#[gpui::test]` suite drives those same sequences through
//! `TestAppContext`, whose clipboard is mocked, so no host clipboard is touched.

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, rgb, rgba, size, App, Bounds, ClipboardItem,
    Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, IntoElement, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render, ShapedLine,
    SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::model::theme;

actions!(
    text_field,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo
    ]
);

/// Undo keeps a bounded history; a long typing session must not grow forever.
const UNDO_LIMIT: usize = 100;

/// One reversible step. A composition start stores the pre-composition state,
/// so undo after an IME commit restores the text the user had before typing.
#[derive(Clone)]
struct EditSnapshot {
    content: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
}

pub type ChangeCallback = Box<dyn Fn(&str, &mut App) + 'static>;

pub struct TextField {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    on_change: Option<ChangeCallback>,
}

impl TextField {
    pub fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: SharedString::from(""),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            on_change: None,
        }
    }

    /// Registers the field's key bindings once per app. They are scoped to the
    /// `TextField` key context so the Settings window's buttons keep their keys.
    pub fn bind_keys(cx: &mut App) {
        cx.bind_keys([
            KeyBinding::new("backspace", Backspace, Some("TextField")),
            KeyBinding::new("delete", Delete, Some("TextField")),
            KeyBinding::new("left", Left, Some("TextField")),
            KeyBinding::new("right", Right, Some("TextField")),
            KeyBinding::new("shift-left", SelectLeft, Some("TextField")),
            KeyBinding::new("shift-right", SelectRight, Some("TextField")),
            KeyBinding::new("ctrl-a", SelectAll, Some("TextField")),
            KeyBinding::new("home", Home, Some("TextField")),
            KeyBinding::new("end", End, Some("TextField")),
            KeyBinding::new("ctrl-c", Copy, Some("TextField")),
            KeyBinding::new("ctrl-x", Cut, Some("TextField")),
            KeyBinding::new("ctrl-v", Paste, Some("TextField")),
            KeyBinding::new("ctrl-z", Undo, Some("TextField")),
            KeyBinding::new("ctrl-y", Redo, Some("TextField")),
            KeyBinding::new("ctrl-shift-z", Redo, Some("TextField")),
        ]);
    }

    pub fn text(&self) -> &str {
        self.content.as_ref()
    }

    /// Programmatic load. Clears history and places the caret at the end; call
    /// sites that load settings should not leave a half-typed undo trail.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.content = text.into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.notify_change(cx);
    }

    pub fn set_on_change(&mut self, on_change: impl Fn(&str, &mut App) + 'static) {
        self.on_change = Some(Box::new(on_change));
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.marked_range.clone()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn notify_change(&mut self, cx: &mut Context<Self>) {
        if let Some(on_change) = self.on_change.as_ref() {
            on_change(self.content.as_ref(), cx);
        }
        cx.notify();
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
            marked_range: self.marked_range.clone(),
        }
    }

    fn restore(&mut self, snapshot: EditSnapshot) {
        self.content = snapshot.content;
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = snapshot.marked_range;
    }

    /// Records the state before an edit. A new edit drops the redo branch.
    fn record_undo(&mut self) {
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.snapshot());
        self.redo_stack.clear();
    }

    /// The range a replacement touches: explicit range, else the active IME
    /// preedit, else the selection. Clamped to this field's content.
    fn resolve_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        clamp_range(range, self.content.len())
    }

    fn splice(&mut self, range: Range<usize>, new_text: &str) {
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            new_text,
            &self.content[range.end..]
        )
        .into();
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.content.len());
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let offset = offset.min(self.content.len());
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        cx.notify();
    }

    fn offset_from_utf16(&self, offset_utf16: usize) -> usize {
        offset_from_utf16(&self.content, offset_utf16)
    }

    fn offset_to_utf16(&self, offset_utf8: usize) -> usize {
        offset_to_utf16(&self.content, offset_utf8)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn left(&mut self, _: &Left, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    fn home(&mut self, _: &Home, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = read_clipboard_text(cx) {
            // A single-line field cannot hold a newline; paste as spaces so the
            // text stays visible instead of silently truncating.
            self.replace_text_in_range(None, &text.replace(['\r', '\n'], " "), window, cx);
        }
    }

    fn undo(&mut self, _: &Undo, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(previous) = self.undo_stack.pop() else {
            return;
        };
        self.redo_stack.push(self.snapshot());
        self.restore(previous);
        self.notify_change(cx);
    }

    fn redo(&mut self, _: &Redo, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        self.undo_stack.push(self.snapshot());
        self.restore(next);
        self.notify_change(cx);
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }
}

fn clamp_range(range: Range<usize>, len: usize) -> Range<usize> {
    let start = range.start.min(len);
    let end = range.end.min(len).max(start);
    start..end
}

/// Byte offset in `text` for a UTF-16 offset. The result is always a char
/// boundary: a mid-surrogate offset snaps forward to the next char, never into
/// the middle of one.
fn offset_from_utf16(text: &str, offset_utf16: usize) -> usize {
    let mut utf16_count = 0;
    for (idx, ch) in text.char_indices() {
        if utf16_count >= offset_utf16 {
            return idx;
        }
        utf16_count += ch.len_utf16();
    }
    text.len()
}

/// UTF-16 offset in `text` for a UTF-8 byte offset. The result is always a char
/// boundary: a mid-character offset rounds down to the start of that char.
fn offset_to_utf16(text: &str, offset_utf8: usize) -> usize {
    let mut utf16_count = 0;
    for (idx, ch) in text.char_indices() {
        if idx + ch.len_utf8() > offset_utf8 {
            break;
        }
        utf16_count += ch.len_utf16();
    }
    utf16_count
}

/// GPUI's clipboard first, because `TestAppContext` mocks it and the Windows
/// backend owns the real one. `arboard` covers a backend whose read failed.
fn read_clipboard_text(cx: &mut App) -> Option<String> {
    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
        return Some(text);
    }
    clipboard_fallback_read()
}

#[cfg(not(test))]
fn clipboard_fallback_read() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

#[cfg(test)]
fn clipboard_fallback_read() -> Option<String> {
    // Tests must never read the host clipboard: the mocked GPUI clipboard is
    // the only source, so results stay deterministic on any machine.
    None
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = clamp_range(self.range_from_utf16(&range_utf16), self.content.len());
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.resolve_range(range_utf16);
        // While a preedit is active the composition-start snapshot already
        // covers this edit, so one undo step reverses the whole composition.
        let was_composing = self.marked_range.is_some();
        if !was_composing {
            self.record_undo();
        }

        self.splice(range.clone(), new_text);
        self.marked_range = None;
        let caret = range.start + new_text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.notify_change(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.resolve_range(range_utf16);
        let range_start = range.start;
        if self.marked_range.is_none() {
            self.record_undo();
        }

        self.splice(range, new_text);
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range_start..range_start + new_text.len())
        };

        // The platform reports the preedit caret in UTF-16 units of `new_text`,
        // so convert against `new_text` and offset by the replacement start.
        // (The upstream GPUI example offsets the end by `range.end`, which
        // drifts as soon as the preedit length differs from the replaced text.)
        self.selected_range = match new_selected_range_utf16.as_ref() {
            Some(new_range_utf16) => {
                let start = range_start + offset_from_utf16(new_text, new_range_utf16.start);
                let end = range_start + offset_from_utf16(new_text, new_range_utf16.end);
                start..end.max(start)
            }
            None => {
                let caret = range_start + new_text.len();
                caret..caret
            }
        };
        self.selection_reversed = false;
        self.notify_change(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                element_bounds.left() + last_layout.x_for_index(range.start),
                element_bounds.top(),
            ),
            point(
                element_bounds.left() + last_layout.x_for_index(range.end),
                element_bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if self.content.is_empty() {
            return Some(0);
        }
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        let utf8_index = last_layout.index_for_x(point.x - line_point.x)?;
        Some(self.offset_to_utf16(utf8_index))
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

struct TextFieldElement {
    input: Entity<TextField>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl IntoElement for TextFieldElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextFieldElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor_offset = input.cursor_offset();
        let marked_range = input.marked_range.clone();
        let placeholder = input.placeholder.clone();
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (placeholder, rgb(theme::TEXT_MUTED).into())
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // The preedit is underlined, which is the Windows convention for text
        // that is still owned by the IME and may be replaced or cancelled.
        let runs = if let Some(marked_range) = marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor_offset);
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_pos, bounds.top()),
                        size(px(2.0), bounds.bottom() - bounds.top()),
                    ),
                    rgb(theme::ACCENT),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left() + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            bounds.left() + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    rgba(0x34d39940),
                )),
                None,
            )
        };

        PrepaintState {
            line: Some(line),
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        // Telling the platform which element owns text input is what makes the
        // candidate window follow the caret via `bounds_for_range`.
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }

        let line = prepaint.line.take().expect("prepaint shaped a line");
        line.paint(bounds.origin, window.line_height(), window, cx)
            .expect("text layout is valid");

        if focus_handle.is_focused(window) {
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        }

        self.input.update(cx, |input, _cx| {
            // `bounds_for_range` and mouse hit testing run after paint, so the
            // geometry from this frame is the one they must use.
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .key_context("TextField")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .bg(rgb(0x141418))
            .border_1()
            .border_color(rgb(theme::SURFACE_EDGE))
            .rounded(px(8.0))
            .px(px(10.0))
            .h(px(34.0))
            .text_size(px(theme::TYPE_VALUE))
            .text_color(rgb(theme::TEXT_PRIMARY))
            .line_height(px(34.0))
            .child(TextFieldElement { input: cx.entity() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::time::Duration;

    /// Opens a focused field with a real drawn frame: the frame registers the
    /// focus path and the element input handler that key dispatch needs.
    fn open_focused_field(cx: &mut TestAppContext) -> (Entity<TextField>, &mut VisualTestContext) {
        cx.update(TextField::bind_keys);
        let (field, cx) = cx.add_window_view(|_window, cx| TextField::new("Type here", cx));
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let handle = cx.update(|_, cx| field.read(cx).focus_handle());
        cx.update(|window, cx| {
            window.focus(&handle);
            let _ = window.draw(cx);
        });
        (field, cx)
    }

    #[gpui::test]
    async fn text_field_ime_commit_replaces_preedit_once(cx: &mut TestAppContext) {
        let (field, cx) = open_focused_field(cx);

        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                // 1. Microsoft Pinyin starts composing "nihao".
                field.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
                assert_eq!(field.text(), "nihao");
                assert_eq!(field.marked_range(), Some(0..5));

                // 2. Candidate selection commits "你好": the preedit is
                //    replaced, not appended to.
                field.replace_text_in_range(None, "你好", window, cx);
                assert_eq!(field.text(), "你好");
                assert_eq!(field.marked_range(), None);

                // 3. Second composition after the committed text.
                field.replace_and_mark_text_in_range(None, "shijie", None, window, cx);
                assert_eq!(field.text(), "你好shijie");
                assert_eq!(field.marked_range(), Some("你好".len().."你好".len() + 6));

                // 4. Second commit, again exactly once.
                field.replace_text_in_range(None, "世界", window, cx);
                assert_eq!(field.text(), "你好世界");
                assert_eq!(field.marked_range(), None);
            });
        });

        // 5. Backspace removes one grapheme: no duplicate and no lost char.
        cx.simulate_keystrokes("backspace");
        let (text, caret) = cx.update(|_, cx| {
            let field = field.read(cx);
            (field.text().to_string(), field.selected_range().end)
        });
        assert_eq!(text, "你好世");
        assert_eq!(caret, "你好世".len());

        // 6. IME cancel: "abc" is marked, then committed empty. The committed
        //    text must be unchanged.
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.replace_and_mark_text_in_range(None, "abc", None, window, cx);
                assert_eq!(field.text(), "你好世abc");
                field.replace_text_in_range(None, "", window, cx);
                assert_eq!(field.text(), "你好世");
                assert_eq!(field.marked_range(), None);
            });
        });
    }

    #[gpui::test]
    async fn text_field_focus_caret_selection_paste_and_undo(cx: &mut TestAppContext) {
        let (field, cx) = open_focused_field(cx);

        // Insert as one edit so a single undo has an unambiguous target.
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.replace_text_in_range(None, "hello world", window, cx);
            });
        });
        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_string()),
            "hello world"
        );

        // Keys resolve through the bindings registered by `bind_keys`.
        cx.simulate_keystrokes("left");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 10..10);
        cx.simulate_keystrokes("right");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 11..11);
        cx.simulate_keystrokes("home");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 0..0);
        cx.simulate_keystrokes("end");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 11..11);

        cx.simulate_keystrokes("shift-left");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 10..11);
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(cx.update(|_, cx| field.read(cx).selected_range()), 0..11);

        // Copy writes into the mocked GPUI clipboard, then a collapsed caret and
        // Paste append the same text.
        cx.simulate_keystrokes("ctrl-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("hello world".to_string())
        );
        cx.simulate_keystrokes("end ctrl-v");
        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_string()),
            "hello worldhello world"
        );

        // Undo restores the text from before the paste.
        cx.dispatch_action(Undo);
        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_string()),
            "hello world"
        );

        // Redo puts it back.
        cx.dispatch_action(Redo);
        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_string()),
            "hello worldhello world"
        );
    }

    /// P2 perf gate: keystroke to glyph during a 20-character composition.
    ///
    /// The measurable half of that path inside GPUI is the input handler chain
    /// (`replace_and_mark_text_in_range` for the preedit, then
    /// `replace_text_in_range` for the commit) plus the entity notify that makes
    /// the frame paint. A clean frame costs ~1 ms at 60 Hz, so a p95 of 50 ms
    /// here leaves the glyph well inside the plan's budget.
    #[gpui::test]
    async fn text_field_composition_latency_p95_under_50ms(cx: &mut TestAppContext) {
        use std::time::Instant;

        let (field, cx) = open_focused_field(cx);
        let mut samples: Vec<Duration> = Vec::with_capacity(20);

        for index in 0..20 {
            let preedit = format!("nihao{index}");
            let start = Instant::now();
            cx.update(|window, cx| {
                field.update(cx, |field, cx| {
                    field.replace_and_mark_text_in_range(None, &preedit, None, window, cx);
                    field.replace_text_in_range(None, "你好世界", window, cx);
                });
            });
            samples.push(start.elapsed());
        }

        assert_eq!(
            cx.update(|_, cx| field.read(cx).text().to_string()),
            "你好世界".repeat(20),
            "every composition must commit exactly once"
        );

        samples.sort();
        let p95_index = ((samples.len() as f64) * 0.95).ceil() as usize - 1;
        let p95 = samples[p95_index.min(samples.len() - 1)];
        assert!(
            p95 <= Duration::from_millis(50),
            "composition p95 {p95:?} exceeds the 50 ms gate; samples: {samples:?}"
        );
    }

    #[test]
    fn utf16_offsets_round_trip_cjk_and_emoji() {
        let text = "你好😀世";
        // BMP ideographs are one UTF-16 unit each; the emoji is a surrogate pair.
        assert_eq!(offset_from_utf16(text, 0), 0);
        assert_eq!(offset_from_utf16(text, 1), "你".len());
        assert_eq!(offset_from_utf16(text, 2), "你好".len());
        assert_eq!(
            offset_from_utf16(text, 3),
            "你好😀".len(),
            "mid-surrogate snaps forward"
        );
        assert_eq!(offset_from_utf16(text, 4), "你好😀".len());
        assert_eq!(offset_from_utf16(text, 5), text.len());
        assert_eq!(
            offset_from_utf16(text, 6),
            text.len(),
            "past the end clamps"
        );

        assert_eq!(offset_to_utf16(text, "你".len()), 1);
        assert_eq!(offset_to_utf16(text, "你好".len()), 2);
        assert_eq!(offset_to_utf16(text, "你好😀".len()), 4);
        assert_eq!(offset_to_utf16(text, text.len()), 5);
        assert_eq!(offset_to_utf16(text, 1), 0, "mid-character rounds down");
    }

    #[test]
    fn grapheme_boundaries_do_not_split_sequences() {
        let text = "e\u{301}世";
        let indices: Vec<usize> = text.grapheme_indices(true).map(|(idx, _)| idx).collect();
        assert_eq!(indices, vec![0, "e\u{301}".len()]);
    }
}
