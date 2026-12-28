//! A problem with the command involved and a way to try again.

use crate::{
    button::{Button, Click},
    card::{CommandReview, actions, card, footer, heading, question},
    look::{Icon, TextStyle, VisibleText, colours},
    status::State,
};
use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div,
    prelude::FluentBuilder as _, px,
};

/// Shows either a failed action or a reply that could not be sent.
#[derive(IntoElement)]
pub struct Problem {
    id: ElementId,
    title: SharedString,
    message: SharedString,
    texts: Vec<VisibleText>,
    command_label: Option<SharedString>,
    retry: SharedString,
    not_sent: Option<(SharedString, SharedString)>,
    disabled: bool,
    click: Option<Click>,
    other: Option<Button>,
    full_width: bool,
}

impl Problem {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        message: impl Into<SharedString>,
        command: impl Into<SharedString>,
        retry: impl Into<SharedString>,
    ) -> Self {
        let command = command.into();
        Self {
            id: id.into(),
            title: title.into(),
            message: message.into(),
            texts: (!command.is_empty())
                .then(|| VisibleText::new(&command))
                .into_iter()
                .collect(),
            command_label: None,
            retry: retry.into(),
            not_sent: None,
            disabled: false,
            click: None,
            other: None,
            full_width: false,
        }
    }

    /// Lets the conversation column set the width of the card.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Shows the same review text when a permission answer needs a retry.
    pub(crate) fn review_texts(mut self, texts: Vec<VisibleText>) -> Self {
        self.texts = texts;
        self
    }

    /// Names the scroll area for the command.
    pub fn command_label(mut self, label: impl Into<SharedString>) -> Self {
        self.command_label = Some(label.into());
        self
    }

    pub fn not_sent(
        mut self,
        label: impl Into<SharedString>,
        detail: impl Into<SharedString>,
    ) -> Self {
        self.not_sent = Some((label.into(), detail.into()));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Another way out, next to trying again.
    pub fn other(mut self, button: Button) -> Self {
        self.other = Some(button);
        self
    }

    pub fn on_retry(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Problem {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let state = if self.not_sent.is_some() {
            State::NeedsYou
        } else {
            State::Failed
        };
        let title = VisibleText::new(&self.title);
        let has_command = !self.texts.is_empty();
        let command = if let Some(first) = self.texts.first() {
            let label = self
                .command_label
                .unwrap_or_else(|| first.accessible().clone());
            let review =
                window.use_keyed_state((self.id.clone(), "problem-review"), cx, |_, cx| {
                    CommandReview::new(cx)
                });
            review
                .read(cx)
                .draw("problem-command", self.texts, label, None, c)
        } else {
            div()
        };
        card(self.id, title.accessible().clone(), state, c)
            .when(self.full_width, |card| card.max_w_full())
            .child(heading(title, state, c))
            .child(question(&self.message, c))
            .child(
                (if has_command {
                    footer(command)
                } else {
                    div()
                        .flex()
                        .justify_end()
                        .items_center()
                        .min_h(px(28.))
                        .mt(px(9.))
                })
                .when_some(self.not_sent, |row, (label, detail)| {
                    let label = VisibleText::new(&label);
                    let detail = VisibleText::new(&detail);
                    row.child(
                        div()
                            .id("failed-send")
                            .test_support()
                            .role(Role::Status)
                            .aria_label(label.accessible().clone())
                            .aria_description(detail.accessible().clone())
                            .flex()
                            .items_center()
                            .min_w_0()
                            .max_w(px(220.))
                            .w(px(220.))
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_none()
                                    .mr(px(-4.))
                                    .child(Icon::Warn.at(16., c.text)),
                            )
                            .child(
                                label
                                    .element(TextStyle::Text12Strong, c.text, c)
                                    .id("failed-send-label")
                                    .test_support()
                                    .truncate()
                                    .line_clamp(1),
                            )
                            .child(
                                detail
                                    .element(TextStyle::Text12, c.text_quiet, c)
                                    .id("failed-send-detail")
                                    .test_support()
                                    .truncate()
                                    .line_clamp(1),
                            ),
                    )
                })
                .child(
                    actions()
                        .when(self.other.is_some(), |row| row.flex_wrap())
                        .children(self.other)
                        .child(
                            Button::new("retry", self.retry)
                                .main()
                                .min_width(px(86.))
                                .disabled(self.disabled || self.click.is_none())
                                .when_some(self.click, |button, click| {
                                    button.on_click(move |event, window, cx| {
                                        if !event.first_focus() && event.click_count() == 1 {
                                            click(event, window, cx);
                                        }
                                    })
                                }),
                        ),
                ),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Bounds, Context, Render, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Failure(Rc<Cell<usize>>);

    impl Render for Failure {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tries = self.0.clone();
            Problem::new(
                "failure",
                "Codex could not start",
                "Codex is not signed in on VPS. Sign in there, then try again:",
                "codex login",
                "Try again",
            )
            .on_retry(move |_, _, _| tries.set(tries.get() + 1))
        }
    }

    #[test]
    fn failed_card_matches_the_drawing_and_retry_works_by_click_and_space() {
        let tries = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Light, 640., 140., |_, cx| {
            cx.new(|_| Failure(tries.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let card = window.find("failure");
            assert_eq!(card.label(), Some("Codex could not start"));
            assert_eq!(card.bounds().size, size(px(640.), px(102.)));
            let retry = window.find("retry");
            assert_eq!(retry.label(), Some("Try again"));
            assert_eq!(retry.role(), Some(Role::Button));
            assert_eq!(
                retry.bounds(),
                Bounds::new(point(px(540.), px(61.)), size(px(86.), px(28.)))
            );
            window.press("tab", cx);
            window.press("space", cx);
            assert_eq!(tries.get(), 1);
            window.double_click("retry", cx);
            assert_eq!(tries.get(), 2);
        });
    }
    #[test]
    fn the_busy_retry_label_fits_its_button() {
        struct Busy;

        impl Render for Busy {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Problem::new(
                    "problem",
                    "Codex could not start",
                    "Sign in first.",
                    "codex login",
                    "Trying again…",
                )
            }
        }

        let mut hidden = Hidden::layout(Theme::Dark, 320., 160., |_, cx| cx.new(|_| Busy).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let retry = window.find("retry");
            let label = TextStyle::Text12Strong.line_width("Trying again…", window);
            assert!(retry.bounds().size.width >= label + px(28.));
            assert!(retry.bounds().right() <= window.find("problem").bounds().right());
        });
    }

    #[test]
    fn a_long_unsent_command_scrolls_without_pushing_retry_away() {
        struct LongCommand;
        impl Render for LongCommand {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Problem::new(
                    "problem",
                    "Question",
                    "Push this branch?",
                    "line\n".repeat(400),
                    "Try again",
                )
                .command_label("Command")
                .not_sent("Not sent", "Your answer was Allow")
                .on_retry(|_, _, _| {})
            }
        }
        let mut hidden = Hidden::layout(Theme::Dark, 640., 320., |_, cx| {
            cx.new(|_| LongCommand).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let area = window.find_by_label("Command");
            assert_eq!(area.role(), Some(Role::ScrollView));
            assert_eq!(area.bounds().size.height, px(160.));
            assert_eq!(window.find("failed-send-label").bounds().origin.x, px(334.));
            assert!(
                (window.find("failed-send-detail").bounds().origin.x - px(390.9)).abs() <= px(1.)
            );
            let initial = window.find("retry").bounds();
            assert!(initial.bottom() < px(240.));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Command").focused(), Some(true));
            window.press("end", cx);
            window.press("tab", cx);
            assert_eq!(window.find("retry").focused(), Some(true));
            assert_eq!(window.find("retry").bounds(), initial);
        });
    }
}
