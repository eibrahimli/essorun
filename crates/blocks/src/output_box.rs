//! Scrollable command output with a tone for each line.

use crate::{
    card::scrollbar,
    look::{Colours, TextStyle, VisibleText, colours, focus_ring},
};
use gpui::{
    Context, Div, ElementId, FocusHandle, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Render, Role, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt as _, Window, div, list, prelude::FluentBuilder as _, px,
};

use std::rc::Rc;

const MAX_HEIGHT: f32 = 240.;
const INSET: f32 = 14.;
const LINE_GAP: f32 = 1.5;

/// The tones used in check output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Quiet,
    Failed,
}

/// A line of output and its tone.
pub struct Line {
    pub text: SharedString,
    pub tone: Tone,
}

impl Line {
    pub fn new(text: impl Into<SharedString>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }
}

/// Shows a command and its output. Use the same view as new lines arrive.
pub struct OutputBox {
    id: ElementId,
    label: SharedString,
    command: VisibleText,
    lines: Rc<[(VisibleText, Tone)]>,
    scroll: ListState,
    focus: Option<FocusHandle>,
}

impl OutputBox {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        command: impl Into<SharedString>,
        lines: Vec<Line>,
    ) -> Self {
        let scroll = ListState::new(lines.len() + 1, ListAlignment::Top, px(MAX_HEIGHT))
            .with_uniform_item_height(line_height() + px(LINE_GAP));
        Self {
            id: id.into(),
            label: label.into(),
            command: VisibleText::new(&command.into()),
            lines: visible_lines(lines),
            scroll,
            focus: None,
        }
    }

    pub fn set_lines(&mut self, lines: Vec<Line>, cx: &mut Context<Self>) {
        let position = self.scroll.logical_scroll_top();
        self.scroll
            .reset_with_uniform_height(lines.len() + 1, line_height() + px(LINE_GAP));
        self.scroll.scroll_to(position);
        self.lines = visible_lines(lines);
        cx.notify();
    }
}

fn visible_lines(lines: Vec<Line>) -> Rc<[(VisibleText, Tone)]> {
    lines
        .into_iter()
        .map(|line| (VisibleText::new(&line.text), line.tone))
        .collect()
}

fn line_height() -> gpui::Pixels {
    TextStyle::Code11.line_height(Default::default())
}

fn row(
    index: usize,
    command: &VisibleText,
    lines: &[(VisibleText, Tone)],
    c: Colours,
    label: bool,
) -> Div {
    let (text, id, style, colour, top, bottom) = if index == 0 {
        if command.accessible().is_empty() {
            return div().h(px(9.));
        }
        let bottom = if lines.is_empty() { 12. } else { 3. };
        (
            command,
            ElementId::from("output-command"),
            TextStyle::Code12,
            c.text_quiet,
            10.,
            bottom,
        )
    } else {
        let (line, tone) = &lines[index - 1];
        let colour = match tone {
            Tone::Normal => c.text,
            Tone::Quiet => c.text_quiet,
            Tone::Failed => c.failed,
        };
        let bottom = if index < lines.len() { LINE_GAP } else { 9. };
        (
            line,
            ElementId::from(("line", index - 1)),
            TextStyle::Code11,
            colour,
            0.,
            bottom,
        )
    };
    let text = text.clone();
    div()
        .pt(px(top))
        .pb(px(bottom))
        .min_h(if index == 0 {
            px(0.)
        } else {
            line_height() + px(bottom)
        })
        .when(label, |row| {
            row.child(text.clone().labelled(id, style, colour, c).test_support())
        })
        .when(!label, |row| row.child(text.element(style, colour, c)))
}

impl Render for OutputBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let scroll = self.scroll.clone();
        let scrolls = scroll.max_offset_for_scrollbar().y > px(0.);
        let measure = scroll.clone();
        let keys = scroll.clone();
        let command = self.command.clone();
        let lines = self.lines.clone();
        // The list infers its height before it knows the width. Let the same rows
        // size the box at its actual width. Long lists already fill the box.
        let height = if line_height() * lines.len() as f32 >= px(MAX_HEIGHT) {
            div().h(px(MAX_HEIGHT))
        } else {
            div()
                .invisible()
                .px(px(INSET))
                .children((0..=lines.len()).map(|index| row(index, &command, &lines, c, false)))
        };
        div()
            .id(self.id.clone())
            .relative()
            .w_full()
            .max_h(px(MAX_HEIGHT))
            .rounded(px(10.))
            .bg(c.raised)
            .child(height)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .on_children_prepainted(move |_, window, cx| {
                        if scrolls != (measure.max_offset_for_scrollbar().y > px(0.)) {
                            window.defer(cx, |window, _| window.refresh());
                        }
                    })
                    .id("output")
                    .test_support()
                    .role(Role::ScrollView)
                    .aria_label(self.label.clone())
                    .when(scrolls, |area| {
                        area.track_focus(&focus.clone().tab_stop(true)).on_key_down(
                            move |event, window, cx| {
                                let page = keys.viewport_bounds().size.height;
                                match event.keystroke.key.as_str() {
                                    "up" => keys.scroll_by(px(-16.)),
                                    "down" => keys.scroll_by(px(16.)),
                                    "pageup" => keys.scroll_by(-page),
                                    "pagedown" => keys.scroll_by(page),
                                    "home" => keys.scroll_to(ListOffset::default()),
                                    "end" => keys.scroll_to_end(),
                                    _ => return,
                                }
                                window.refresh();
                                cx.stop_propagation();
                            },
                        )
                    })
                    .child(
                        list(scroll.clone(), move |index, _, _| {
                            row(index, &command, &lines, c, true).into_any_element()
                        })
                        .size_full()
                        .px(px(INSET)),
                    ),
            )
            .when(scrolls, |area| {
                area.child(scrollbar(&scroll, c))
                    .child(focus_ring(px(10.), px(0.), c.text, &focus))
            })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, ScrollDelta, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    #[test]
    fn keeps_the_drawn_output_height_and_scrolls_with_wheel_and_keys() {
        let mut view = None;
        let mut hidden = Hidden::layout(Theme::Dark, 663., 420., |_, cx| {
            let output = cx.new(|_| {
                OutputBox::new(
                    "check",
                    "Check output",
                    "npm test",
                    vec![
                        Line::new("checkout.test.ts", Tone::Normal),
                        Line::new("  × adds VAT to the total", Tone::Failed),
                        Line::new("    expected 23.00", Tone::Normal),
                        Line::new("    received  0.23", Tone::Quiet),
                        Line::new("50 passed, 1 failed", Tone::Normal),
                    ],
                )
            });
            view = Some(output.clone());
            output.into()
        });
        let view = view.unwrap();
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let output = window.find_by_label("Check output");
            assert_eq!(output.role(), Some(Role::ScrollView));
            assert_eq!(output.bounds().size, size(px(663.), px(114.)));
            window.press("tab", cx);
            assert_ne!(window.find("output").focused(), Some(true));
            view.update(cx, |view, cx| {
                view.set_lines(
                    (1..=20_000)
                        .map(|i| Line::new(format!("Check {i} \u{200B}"), Tone::Normal))
                        .collect(),
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(window.find("output").bounds().size.height, px(240.));
            assert_eq!(
                window.find(("line", 0_usize)).value(),
                Some("Check 1 ⟨U+200B⟩")
            );
            assert!(window.try_find(("line", 10_000_usize)).is_none());
            window.scroll("output", ScrollDelta::Pixels(point(px(0.), px(-22.))), cx);
            assert!(view.read(cx).scroll.scroll_px_offset_for_scrollbar().y < px(0.));
            window.press("tab", cx);
            assert_eq!(window.find("output").focused(), Some(true));
            window.press("end", cx);
            assert_eq!(
                window.find(("line", 19_999_usize)).value(),
                Some("Check 20000 ⟨U+200B⟩")
            );
            let scroll = &view.read(cx).scroll;
            assert_eq!(
                -scroll.scroll_px_offset_for_scrollbar().y,
                scroll.max_offset_for_scrollbar().y
            );
            window.press("home", cx);
            assert_eq!(
                view.read(cx).scroll.scroll_px_offset_for_scrollbar().y,
                px(0.)
            );
        });
    }
}
