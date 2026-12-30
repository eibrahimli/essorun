//! One line of code that can be pressed to start a comment.

use crate::{
    button::Click,
    look::{TextStyle, VisibleText, colours},
    table_row::page_button,
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, HighlightStyle, Hsla, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Role, SharedString, Styled, StyledText, TestSupportExt as _,
    TextAlign, Window, div, prelude::FluentBuilder as _, px,
};
use std::ops::Range;

/// How the line changed.
#[derive(Clone, Copy)]
pub enum Kind {
    Same,
    Added,
    Removed,
}

/// A numbered line of code. For side scrolling, put the lines in a single
/// `div().flex().flex_col().flex_none().min_w_full()` inside a flex scroller.
#[derive(IntoElement)]
pub struct CodeLine {
    id: ElementId,
    number: Option<u32>,
    kind: Kind,
    code: SharedString,
    wrap: bool,
    disabled: bool,
    click: Option<Click>,
    focus: Option<FocusHandle>,
}

impl CodeLine {
    pub fn new(
        id: impl Into<ElementId>,
        number: impl Into<Option<u32>>,
        kind: Kind,
        code: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            number: number.into(),
            kind,
            code: code.into(),
            wrap: false,
            disabled: false,
            click: None,
            focus: None,
        }
    }

    /// Wrap in a split pane, keeping one number and sign for the whole line.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Lets the parent list move focus between lines with the arrow keys.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for CodeLine {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (sign, change, background, sign_colour, code_colour) = match self.kind {
            Kind::Same => ("", "", c.background, c.text_faint, c.text_quiet),
            Kind::Added => ("+", ", added", c.new_line, c.passed, c.text),
            Kind::Removed => ("−", ", removed", c.removed_line, c.failed, c.text),
        };
        let (background, sign_colour, code_colour) = if self.disabled {
            (c.selected, c.text_faint, c.text_faint)
        } else {
            (background, sign_colour, code_colour)
        };
        let number = self.number.map(|n| n.to_string()).unwrap_or_default();
        let code = VisibleText::new(&expand_tabs(self.code));
        let spoken = code.accessible().replace('\n', "");
        let label = if number.is_empty() {
            format!("Code{change}: {spoken}")
        } else {
            format!("Line {number}{change}: {spoken}")
        };
        let display = code.display().replace('\n', "");
        let style = TextStyle::Code12;
        let mark_colour = if self.disabled {
            code_colour
        } else {
            c.needs_you_text
        };
        let text = StyledText::new(display.clone())
            .with_highlights(code_highlights(&display, mark_colour.into()));
        let hover = if matches!(self.kind, Kind::Same) {
            c.raised
        } else {
            background
        };
        let interactive = self.click.is_some();
        page_button(self.id, label.into(), &c, self.disabled, self.click, hover)
            .when(!interactive && !self.disabled, |row| row.role(Role::Label))
            .when_some(self.focus, |row, focus| row.track_focus(&focus))
            .w_full()
            .flex_none()
            .when(!self.wrap, |row| row.h(px(20.)))
            .bg(background)
            .child(
                div()
                    .flex()
                    .m(px(-1.))
                    .min_h(px(20.))
                    .when(!self.wrap, |row| row.h(px(20.)).items_center())
                    .when(self.wrap, |row| row.w_full().items_start())
                    .child(
                        TextStyle::Code11
                            .line(number, c.text_faint)
                            .w(px(34.))
                            .flex_none()
                            .text_align(TextAlign::Right),
                    )
                    .child(
                        style
                            .line(sign, sign_colour)
                            .w(px(14.))
                            .ml(px(12.))
                            .flex_none(),
                    )
                    .child(
                        style
                            .apply(div())
                            .relative()
                            .top(px(0.5))
                            .text_color(code_colour)
                            .when(!self.wrap, |text| text.whitespace_nowrap().flex_none())
                            .when(self.wrap, |text| {
                                text.whitespace_normal()
                                    .min_w_0()
                                    .flex_1()
                                    .line_height(px(20.))
                            })
                            .id("code")
                            .test_support()
                            .child(text),
                    ),
            )
    }
}

fn expand_tabs(code: SharedString) -> SharedString {
    if !code.contains('\t') {
        return code;
    }
    let mut expanded = String::with_capacity(code.len());
    let mut column = 0;
    for ch in code.chars() {
        if ch == '\t' {
            let spaces = 4 - column % 4;
            expanded.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            expanded.push(ch);
            column += 1;
        }
    }
    expanded.into()
}

fn code_highlights(
    text: &str,
    colour: Hsla,
) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> + '_ {
    // VisibleText escapes literal brackets, so every pair marks a code.
    text.match_indices('⟨')
        .zip(text.match_indices('⟩'))
        .map(move |((start, _), (end, close))| {
            (
                start..end + close.len(),
                HighlightStyle {
                    color: Some(colour),
                    ..Default::default()
                },
            )
        })
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, ScrollDelta, StatefulInteractiveElement as _, point,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Code(Rc<Cell<u32>>, FocusHandle);

    impl Render for Code {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("code-lines")
                .test_support()
                .tab_group()
                .flex()
                .overflow_x_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .min_w_full()
                        .child(
                            CodeLine::new(
                                "removed",
                                39,
                                Kind::Removed,
                                "  const now = Date.now();",
                            )
                            .track_focus(&self.1)
                            .on_click(move |_, _, _| count.set(count.get() + 1)),
                        )
                        .child(
                            CodeLine::new(
                                "added",
                                39,
                                Kind::Added,
                                concat!(
                                    "\tconst now = await serverTime(); const age = now ",
                                    "- session.createdAt; const old = now - session.updatedAt;"
                                ),
                            )
                            .on_click(|_, _, _| {}),
                        )
                        .child(
                            CodeLine::new("disabled", 40, Kind::Same, "")
                                .disabled(true)
                                .on_click(|_, _, _| panic!("disabled")),
                        )
                        .child(CodeLine::new(
                            "hidden",
                            41,
                            Kind::Same,
                            "a\t\u{202e}b\u{2066}\r\n\u{2028}\0\x1b",
                        )),
                )
        }
    }

    #[test]
    fn code_keeps_its_width_and_change_names_and_can_open_a_comment() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 520., 80., |_, cx| {
            cx.new(|cx| Code(count.clone(), cx.focus_handle())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let line = window.find_by_label("Line 39, removed:   const now = Date.now();");
            assert_eq!(line.role(), Some(Role::Button));
            let added = window.find("added");
            assert!(line.bounds().size.width > px(520.));
            assert_eq!(line.bounds().size.width, added.bounds().size.width);
            assert!(
                added
                    .label()
                    .unwrap()
                    .starts_with("Line 39, added:     const now")
            );
            let code = window.within("added").find("code").bounds();
            assert_eq!(code.origin.x, px(60.));
            assert_eq!(code.size.height, px(16.));
            assert!(code.right() > px(520.));
            assert!(code.right() <= added.bounds().right());
            assert_eq!(
                window.find("hidden").label(),
                Some("Line 41: a   ⟨U+202E⟩b⟨U+2066⟩⟨U+000D⟩⟨U+000A⟩⟨U+2028⟩⟨U+0000⟩⟨U+001B⟩"),
            );
            assert_eq!(
                window.within("hidden").find("code").bounds().size.height,
                px(16.)
            );
            let c = colours(cx);
            for (id, fill) in [("added", c.new_line), ("removed", c.removed_line)] {
                let at = window.find(id).bounds().origin + point(px(80.), px(10.));
                window.simulate_mouse_move(at, cx);
                window.render_frame(cx);
                let at = at.scale(window.scale_factor());
                assert!(
                    window.painted_quads().iter().any(|quad| {
                        quad.bounds.contains(&at) && quad.background == fill.into()
                    })
                );
            }
            window.press("tab", cx);
            assert!(window.find("removed").focused().unwrap());
            window.press("enter", cx);
            window.click("removed", cx);
            window.click("disabled", cx);
            assert_eq!(count.get(), 2);
            window.scroll(
                "code-lines",
                ScrollDelta::Pixels(point(px(-200.), px(0.))),
                cx,
            );
            let short = window.find("removed").bounds();
            assert!(short.left() < px(0.));
            assert_eq!(short.right(), window.find("added").bounds().right());
        });
    }

    #[test]
    fn wrapped_lines_grow_without_widening_the_panel() {
        struct Wrapped;
        impl Render for Wrapped {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().w_full().child(
                    CodeLine::new(
                        "long",
                        41,
                        Kind::Added,
                        "a long expression with several words that need more than one line",
                    )
                    .wrap(),
                )
            }
        }
        let mut hidden =
            Hidden::layout(Theme::Dark, 200., 180., |_, cx| cx.new(|_| Wrapped).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let line = window.find("long").bounds();
            let text = window.within("long").find("code").bounds();
            assert!(line.size.width <= px(200.));
            assert!(text.right() <= line.right());
            assert!(text.size.height > px(16.));
            assert!(line.size.height >= text.size.height);
        });
    }

    #[test]
    fn hidden_codes_have_the_permission_colour_on_a_single_line() {
        let mut hidden = Hidden::layout(Theme::Dark, 120., 40., |_, cx| {
            cx.new(|cx| Code(Rc::default(), cx.focus_handle())).into()
        });
        hidden.update(|_, cx| {
            let c = colours(cx);
            let shown = VisibleText::new("x\u{202e}\ny");
            let text = shown.display().replace('\n', "");
            let highlighted =
                code_highlights(&text, c.needs_you_text.into()).map(|(range, mark)| {
                    assert_eq!(mark.color, Some(c.needs_you_text.into()));
                    &text[range]
                });
            assert!(highlighted.eq(["⟨U+202E⟩", "⟨U+000A⟩"]));
        });
    }
}
