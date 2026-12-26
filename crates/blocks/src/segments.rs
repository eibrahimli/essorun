//! A compact row of choices with an icon on each segment.

use crate::{
    look::{Icon, TextStyle, colours, focus_border},
    option::option_group,
    switch::Change,
};
use gpui::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, TextRun, Window, base, prelude::FluentBuilder as _, px,
};

/// The name and picture of one segment.
pub struct Segment {
    label: SharedString,
    icon: Icon,
    disabled: bool,
}

impl Segment {
    pub fn new(label: impl Into<SharedString>, icon: Icon) -> Self {
        Self {
            label: label.into(),
            icon,
            disabled: false,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// A group of segments. The caller supplies the chosen index.
#[derive(IntoElement)]
pub struct Segments {
    id: ElementId,
    label: SharedString,
    segments: Vec<Segment>,
    selected: usize,
    change: Option<Change<usize>>,
}

impl Segments {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        segments: impl IntoIterator<Item = Segment>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            segments: segments.into_iter().collect(),
            selected: 0,
            change: None,
        }
    }

    pub fn selected(mut self, selected: usize) -> Self {
        self.selected = selected;
        self
    }

    pub fn on_change(mut self, change: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.change = Some(Box::new(change));
        self
    }
}

impl RenderOnce for Segments {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let change = self.change.map(std::rc::Rc::from);
        let count = self.segments.len();
        let segments = self
            .segments
            .into_iter()
            .enumerate()
            .map(|(index, segment)| {
                let checked = self.selected == index;
                let medium = TextStyle::Text13Medium;
                let style = if checked { medium } else { TextStyle::Text13 };
                let colour = if segment.disabled {
                    c.text_faint
                } else if checked {
                    c.text
                } else {
                    c.text_quiet
                };
                // Both states reserve space for the medium label.
                let name = segment
                    .label
                    .replace("\r\n", " ")
                    .replace(['\n', '\r'], " ");
                let text_width = |text: SharedString| {
                    let run = TextRun {
                        len: text.len(),
                        font: medium.font(),
                        color: colour.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    window
                        .text_system()
                        .shape_line(text, medium.size(), &[run], None)
                        .width()
                        .ceil()
                };
                let short = name
                    .char_indices()
                    .nth(3)
                    .map(|(end, _)| text_width(format!("{}…", &name[..end]).into()));
                let width = text_width(name.into());
                let minimum = short.map_or(width, |short| width.min(short));
                let chrome = px(34. + segment.icon.size());
                base::Radio::new(("segment", index))
                    .accessibility_label(segment.label.clone())
                    .set_position(index + 1, count)
                    .checked(checked)
                    .disabled(segment.disabled)
                    .flex()
                    .items_center()
                    .justify_start()
                    .min_w(minimum + chrome)
                    .w(width + chrome)
                    .h(px(26.))
                    .px(px(13.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.text.opacity(0.))
                    .when(checked || segment.disabled, |b| b.bg(c.selected))
                    .when(!segment.disabled, |b| {
                        focus_border(
                            b.cursor_pointer().hover(move |style| style.bg(c.selected)),
                            c.text,
                        )
                    })
                    .when_some(change.clone(), |b, change: std::rc::Rc<Change<usize>>| {
                        b.on_change(move |_, _, window, cx| change(&index, window, cx))
                    })
                    .child(segment.icon.draw(colour).flex_none())
                    .child(style.line(segment.label, colour))
            });
        option_group(self.id, self.label)
            .h(px(32.))
            .overflow_hidden()
            .items_center()
            .gap(px(0.))
            .border_1()
            .border_color(c.line)
            .p(px(2.))
            .rounded(px(8.))
            .children(segments)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, TestSupportExt as _, div, point,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Mode(usize);

    impl Render for Mode {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div().id("modes").tab_group().flex().items_start().child(
                Segments::new(
                    "mode",
                    "Chat or terminal",
                    [
                        Segment::new("Chat", Icon::Chat),
                        Segment::new("Terminal", Icon::Terminal),
                    ],
                )
                .selected(self.0)
                .on_change(move |index, _, cx| {
                    owner.update(cx, |state, cx| {
                        state.0 = *index;
                        cx.notify();
                    });
                }),
            )
        }
    }

    #[test]
    fn selection_moves_between_segments_without_moving_their_boxes() {
        let mut hidden = Hidden::layout(Theme::Dark, 224., 40., |_, cx| cx.new(|_| Mode(0)).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let chat = window.find_by_label("Chat");
            let terminal = window.find_by_label("Terminal").bounds();
            assert_eq!(chat.role(), Some(Role::RadioButton));
            assert_eq!(chat.checked(), Some(true));
            assert_eq!(chat.bounds().origin, point(px(3.), px(3.)));
            assert_eq!(chat.bounds().size.height, px(26.));
            assert_eq!(chat.bounds().size.width, px(76.));
            assert_eq!(terminal.size.width, px(101.));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Chat").focused(), Some(true));
            window.press("right", cx);
            assert_eq!(window.find_by_label("Terminal").checked(), Some(true));
            assert_eq!(window.find_by_label("Terminal").bounds(), terminal);
            window.click(("segment", 0_usize), cx);
            assert_eq!(window.find_by_label("Chat").checked(), Some(true));
        });
    }

    struct Narrow {
        width: f32,
        selected: usize,
    }

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div().id("budget").test_support().w(px(self.width)).child(
                Segments::new(
                    "mode",
                    "Chat or terminal",
                    [
                        Segment::new("Chat", Icon::Chat),
                        Segment::new("An agent in its own terminal", Icon::Terminal),
                    ],
                )
                .selected(self.selected)
                .on_change(move |index, _, cx| {
                    owner.update(cx, |state, cx| {
                        state.selected = *index;
                        cx.notify();
                    });
                }),
            )
        }
    }

    #[test]
    fn short_segments_stay_whole_and_the_group_clips_at_its_edge() {
        for width in [183., 95.] {
            let mut hidden = Hidden::layout(Theme::Dark, 230., 40., |_, cx| {
                cx.new(|_| Narrow { width, selected: 0 }).into()
            });
            hidden.update(|window, cx| {
                window.render_frame(cx);
                let budget = window.find("budget").bounds();
                let chat = window.find_by_label("Chat").bounds();
                let terminal = window.find_by_label("An agent in its own terminal");
                assert_eq!(chat.size.width, px(76.));
                assert_eq!(terminal.bounds().left(), chat.right());
                if width == 95. {
                    assert!(terminal.bounds().size.width > px(70.));
                    assert!(terminal.bounds().right() > budget.right());
                    window.click_at(("segment", 1_usize), point(px(40.), px(13.)), cx);
                    assert_eq!(window.find_by_label("Chat").checked(), Some(true));
                    window.click_at(("segment", 1_usize), point(px(6.), px(13.)), cx);
                    assert_eq!(window.find_by_label("Chat").checked(), Some(false));
                } else {
                    assert_eq!(terminal.bounds().right() + px(3.), budget.right());
                }
            });
        }
    }
}
