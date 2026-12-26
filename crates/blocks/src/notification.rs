//! A small notification with the Essorun logo, message and time.

use crate::{
    button::{Click, on_click},
    look::{Logo, TextStyle, VisibleText, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, IntoElement, ParentElement, RenderOnce, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, base, div, prelude::FluentBuilder as _, px,
};

/// Shows the content of a notification, with an optional action to open it.
#[derive(IntoElement)]
pub struct Notification {
    id: ElementId,
    title: SharedString,
    detail: SharedString,
    time: SharedString,
    click: Option<Click>,
}

impl Notification {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        time: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            detail: detail.into(),
            time: time.into(),
            click: None,
        }
    }

    pub fn on_open(mut self, click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Notification {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let opens = self.click.is_some();
        let title = VisibleText::new(&self.title);
        let detail = VisibleText::new(&self.detail);
        let time = VisibleText::new(&self.time);
        let description = format!("{}, {}", detail.accessible(), time.accessible());
        on_click(
            base::Button::new(self.id)
                .role(if opens { Role::Button } else { Role::Group })
                .focusable(opens)
                .accessibility_label(title.accessible().clone())
                .aria_description(description)
                .w_full()
                .max_w(px(360.))
                .h(px(62.))
                .rounded(px(14.))
                .bg(c.raised)
                .border_1()
                .border_color(c.text.opacity(0.))
                .px(px(15.))
                .gap(px(14.))
                .when(opens, |button| {
                    focus_border(button.cursor_pointer(), c.text)
                })
                .child(Logo::Welcome.draw(cx).w(px(24.)).h(px(14.54)))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    title
                                        .element(TextStyle::Text13Medium, c.text, c)
                                        .truncate()
                                        .line_clamp(1)
                                        .flex_1(),
                                )
                                .child(
                                    time.element(TextStyle::Text12, c.text_faint, c)
                                        .truncate()
                                        .line_clamp(1)
                                        .max_w(px(64.)),
                                ),
                        )
                        .child(
                            detail
                                .element(TextStyle::Text12, c.text_quiet, c)
                                .truncate()
                                .line_clamp(1),
                        ),
                ),
            self.click,
        )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Notifications(Rc<Cell<usize>>);

    impl Render for Notifications {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let opens = self.0.clone();
            div()
                .child(Notification::new(
                    "preview",
                    "Example notification",
                    "Preview",
                    "now",
                ))
                .child(
                    Notification::new(
                        "session",
                        "Codex needs your permission",
                        "Click to open the session",
                        "now",
                    )
                    .on_open(move |_, _, _| opens.set(opens.get() + 1)),
                )
        }
    }

    #[test]
    fn the_notification_matches_the_drawing_and_only_the_action_takes_focus() {
        let opens = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 440., 170., |_, cx| {
            cx.new(|_| Notifications(opens.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("preview").role(), Some(Role::Group));
            let alert = window.find_by_label("Codex needs your permission");
            assert_eq!(alert.role(), Some(Role::Button));
            assert_eq!(alert.description(), Some("Click to open the session, now"));
            assert_eq!(alert.bounds().size, size(px(360.), px(62.)));
            window.press("tab", cx);
            assert_eq!(window.find("session").focused(), Some(true));
            window.press("enter", cx);
            window.click("session", cx);
            assert_eq!(opens.get(), 2);
        });
    }
}
