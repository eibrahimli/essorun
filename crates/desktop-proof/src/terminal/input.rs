//! Native text input. Only the unfinished composition is editable here.

use super::{
    Terminal, keys,
    screen::{self, ROW_HEIGHT},
};
use gpui_kit::{
    App, Bounds, ClipboardItem, Entity, InputHandler, Pixels, Point, ShapedLine, UTF16Selection,
    Window, px, size,
};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Composition {
    pub text: String,
    selection: Range<usize>,
    pub layout: Option<ShapedLine>,
}

impl Composition {
    pub fn prepare(&mut self, colour: gpui_kit::Rgba, window: &Window) {
        if !self.text.is_empty() && self.layout.is_none() {
            self.layout = Some(screen::shape_label(&self.text, colour, window));
        }
    }

    fn set(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        selection: Option<Range<usize>>,
    ) {
        let new_text = new_text.replace(['\n', '\r'], " ");
        let start = if let Some(range) = range {
            let bytes = byte_range(&self.text, range);
            let start = self.text[..bytes.start].encode_utf16().count();
            self.text.replace_range(bytes, &new_text);
            start
        } else {
            self.text = new_text.clone();
            0
        };
        let len = new_text.encode_utf16().count();
        let selection = selection.unwrap_or(len..len);
        self.selection = start + selection.start.min(len)..start + selection.end.min(len);
        self.layout = None;
    }
}

pub(super) struct NativeInput(pub Entity<Terminal>);

impl InputHandler for NativeInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.0.read(cx).composition.selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let text = &self.0.read(cx).composition.text;
        (!text.is_empty()).then(|| 0..text.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let text = &self.0.read(cx).composition.text;
        let bytes = byte_range(text, range);
        let start = text[..bytes.start].encode_utf16().count();
        let length = text[bytes.clone()].encode_utf16().count();
        *adjusted = Some(start..start + length);
        Some(text[bytes].to_owned())
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |terminal, cx| {
            let committed = if let Some(range) = range
                && !terminal.composition.text.is_empty()
            {
                let mut composed = std::mem::take(&mut terminal.composition.text);
                let bytes = byte_range(&composed, range);
                composed.replace_range(bytes, text);
                composed
            } else {
                text.to_owned()
            };
            terminal.commit(&committed, cx);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        new_selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.0.update(cx, |terminal, cx| {
            terminal.composition.set(range, text, new_selection);
            terminal.native_key = None;
            terminal.scroll_to_input(cx);
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.0.update(cx, |terminal, cx| {
            let text = std::mem::take(&mut terminal.composition.text);
            terminal.commit(&text, cx);
        });
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut App) {
        self.0.update(cx, |terminal, cx| {
            if let Some(text) = item.text() {
                terminal.paste_text(&text, cx);
            }
        });
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let terminal = self.0.read(cx);
        let mut bounds = terminal.caret_bounds()?;
        if let Some(line) = &terminal.composition.layout {
            let bytes = byte_range(&terminal.composition.text, range);
            let start = line.x_for_index(bytes.start);
            let end = line.x_for_index(bytes.end);
            bounds.origin.x += start.min(end);
            bounds.size = size((end - start).abs().max(px(1.)), ROW_HEIGHT);
        }
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let terminal = self.0.read(cx);
        let bounds = terminal.caret_bounds()?;
        let line = terminal.composition.layout.as_ref()?;
        let index = line.closest_index_for_x(point.x - bounds.origin.x);
        Some(terminal.composition.text[..index].encode_utf16().count())
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, _: &mut Window, cx: &mut App) {
        self.0.update(cx, |terminal, cx| {
            let len = terminal.composition.text.encode_utf16().count();
            terminal.composition.selection = range.start.min(len)..range.end.min(len);
            cx.notify();
        });
    }

    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut App) -> Option<usize> {
        Some(self.0.read(cx).composition.text.encode_utf16().count())
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn prefers_ime_for_printable_keys(&mut self, _: &mut Window, cx: &mut App) -> bool {
        !self
            .0
            .read(cx)
            .mode()
            .contains(alacritty_terminal::term::TermMode::REPORT_ALL_KEYS_AS_ESC)
    }

    fn accepts_text_input(&mut self, _: &mut Window, cx: &mut App) -> bool {
        self.0.read(cx).end.is_none()
    }
}

fn byte_range(text: &str, utf16: Range<usize>) -> Range<usize> {
    let index = |target, round_up| {
        let mut units = 0;
        for (byte, c) in text.char_indices() {
            if units == target {
                return byte;
            }
            units += c.len_utf16();
            if units > target {
                return if round_up { byte + c.len_utf8() } else { byte };
            }
        }
        text.len()
    };
    index(utf16.start, false)..index(utf16.end.max(utf16.start), true)
}

impl Terminal {
    pub(super) fn commit(&mut self, text: &str, cx: &mut gpui_kit::Context<Self>) {
        self.composition = Composition::default();
        let now = std::time::Instant::now();
        let time = self
            .native_key
            .take()
            .filter(|t| now.duration_since(*t).as_millis() < 250)
            .unwrap_or(now);
        if !text.is_empty() {
            self.send_key(keys::committed(text, self.mode()), time, cx);
        }
        cx.notify();
    }

    pub(super) fn caret_bounds(&self) -> Option<Bounds<Pixels>> {
        let cursor = self.screen.cursor?;
        let area = self.area?;
        let at = area
            .cell(cursor.point.column.0, cursor.point.line, 1)
            .origin;
        Some(Bounds::new(at, size(px(1.), ROW_HEIGHT)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_replaces_only_the_marked_utf16_range() {
        let mut marked = Composition::default();
        marked.set(None, "n😀", Some(3..3));
        assert_eq!(marked.selection, 3..3);
        assert_eq!(byte_range(&marked.text, 2..3), 1..5);
        marked.set(Some(1..3), "i", Some(1..1));
        assert_eq!(marked.text, "ni");
        assert_eq!(marked.selection, 2..2);
    }
}
