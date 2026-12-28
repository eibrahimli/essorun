//! Shared layout and command review for permission and problem cards.

use crate::{
    look::{Colours, TextStyle, VisibleText, focus_ring, text::Spacing},
    status::{State, Status},
};
use gpui::{
    App, Div, ElementId, FocusHandle, InteractiveElement, ParentElement, Pixels, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, base, div,
    point, prelude::FluentBuilder as _, px,
};
use std::{cell::Cell, rc::Rc};

pub(crate) const CARD_WIDTH: Pixels = px(640.);

pub(crate) fn card(
    id: ElementId,
    label: SharedString,
    state: State,
    c: Colours,
) -> base::ObservedElement<gpui::Stateful<Div>> {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(label)
        .w_full()
        .max_w(CARD_WIDTH)
        .rounded(px(10.))
        .border_1()
        .border_color(if state == State::Failed {
            c.failed
        } else {
            c.needs_you
        })
        .px(px(13.))
        .pt(px(8.))
        .pb(px(12.))
}

pub(crate) fn heading(text: VisibleText, state: State, c: Colours) -> Div {
    div()
        .flex()
        .items_center()
        .min_h(px(22.))
        .gap(px(9.))
        .child(
            div()
                .flex_none()
                .relative()
                .top(px(-0.75))
                .child(Status::new("mark", text.accessible().clone(), state)),
        )
        .child(
            text.element(
                TextStyle::Text12Medium,
                if state == State::Failed {
                    c.failed
                } else {
                    c.needs_you_text
                },
                c,
            )
            .flex_1()
            .when(state == State::NeedsYou, |text| text.truncate()),
        )
}

pub(crate) fn question(text: &str, c: Colours) -> Div {
    let text = VisibleText::new(text);
    div().mt(px(4.)).child(
        text.labelled("question", TextStyle::Text13Strong, c.text, c)
            .test_support(),
    )
}

/// The command and the actions. In a narrow card the actions go below.
pub(crate) fn footer(command: Div) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .min_h(px(28.))
        .mt(px(9.))
        .child(command.flex_basis(px(160.)))
}

pub(crate) fn actions() -> Div {
    div().flex().min_w_0().gap(px(8.))
}

/// A full command with a bounded, keyboard-scrollable viewport.
pub(crate) struct CommandReview {
    scroll: ScrollHandle,
    focus: FocusHandle,
    metrics: Rc<Cell<Option<Review>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Review {
    width: Pixels,
    scrolls: bool,
    reached_end: bool,
}

impl CommandReview {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            metrics: Rc::default(),
        }
    }

    pub(crate) fn reached_end(&self) -> bool {
        self.metrics.get().is_some_and(|review| review.reached_end)
    }

    pub(crate) fn draw(
        &self,
        id: &'static str,
        texts: Vec<VisibleText>,
        label: SharedString,
        hint: Option<&SharedString>,
        c: Colours,
    ) -> Div {
        let scroll = self.scroll.clone();
        let metrics = self.metrics.clone();
        let scrolls = metrics.get().is_some_and(|review| review.scrolls);
        let keys = scroll.clone();
        let description = texts
            .iter()
            .map(|text| text.accessible().as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        div()
            .min_w_0()
            .flex_1()
            .on_children_prepainted(move |_, window, cx| {
                let max = scroll.max_offset().y;
                let width = scroll.bounds().size.width;
                let last = metrics.get();
                let resized = last.is_some_and(|last| last.width != width);
                if resized && max > px(0.) {
                    scroll.set_offset(point(px(0.), px(0.)));
                }
                let reached_end = (!resized && last.is_some_and(|last| last.reached_end))
                    || -scroll.offset().y >= max;
                let next = Review {
                    width,
                    scrolls: max > px(0.),
                    reached_end,
                };
                if metrics.replace(Some(next)) != Some(next) {
                    window.defer(cx, |window, _| window.refresh());
                }
            })
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id(id)
                            .test_support()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .w_full()
                            .max_h(px(160.))
                            .role(Role::ScrollView)
                            .aria_label(label)
                            .aria_description(description)
                            .when(scrolls, |area| {
                                area.track_focus(&self.focus.clone().tab_stop(true))
                                    .pr(px(10.))
                                    .on_key_down(move |event, window, cx| {
                                        let position = keys.offset().y;
                                        let page = keys.bounds().size.height;
                                        let max = keys.max_offset().y;
                                        let to = match event.keystroke.key.as_str() {
                                            "up" => position + px(16.),
                                            "down" => position - px(16.),
                                            "pageup" => position + page,
                                            "pagedown" => position - page,
                                            "home" => px(0.),
                                            "end" => -max,
                                            _ => return,
                                        };
                                        keys.set_offset(point(px(0.), to.clamp(-max, px(0.))));
                                        window.refresh();
                                        cx.stop_propagation();
                                    })
                            })
                            .children(
                                texts.into_iter().map(|text| {
                                    text.element(TextStyle::Code12, c.text, c).w_full()
                                }),
                            ),
                    )
                    .when(scrolls, |area| {
                        area.child(scrollbar(&self.scroll, c)).child(focus_ring(
                            px(0.),
                            px(0.),
                            c.text,
                            &self.focus,
                        ))
                    }),
            )
            .when_some(hint.filter(|_| scrolls), |area, hint| {
                area.child(TextStyle::Text12.paragraph(hint.clone(), c.text_quiet, Spacing::Normal))
            })
    }
}

pub(crate) fn scrollbar(
    scroll: &(impl base::ScrollbarHandle + Clone),
    c: Colours,
) -> base::Scrollbar {
    base::Scrollbar::vertical(scroll)
        .mode(base::ScrollbarMode::Always)
        .styles(|styles| {
            styles
                .thumb(|thumb| thumb.bg(c.text_faint))
                .thumb_hover(|thumb| thumb.bg(c.text_quiet))
                .thumb_active(|thumb| thumb.bg(c.text))
        })
}
