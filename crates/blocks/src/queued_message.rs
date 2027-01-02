//! Messages that wait above the message box.

use crate::{
    button::{Button, Click},
    card::scrollbar,
    icon_button::IconButton,
    look::{Icon, TextStyle, VisibleText, colours},
    message_box::frame,
};
use gpui::{
    App, ClickEvent, ElementId, IntoElement, RenderOnce, Role, ScrollHandle, SharedString, Window,
    base::TestSupportExt as _, div, prelude::*, px,
};

/// The height of a row, and the space between two.
pub const HEIGHT: f32 = 34.;
pub const GAP: f32 = 6.;

/// Only the beginning fits into one line.
const LONGEST: usize = 400;

/// One line for a message, with its state in front and its actions behind.
///
/// A click that belongs to a double click is left out, because the row below can
/// have moved under the mouse.
#[derive(IntoElement)]
pub struct QueuedMessage {
    id: ElementId,
    state: SharedString,
    text: String,
    detail: Option<SharedString>,
    disabled: bool,
    edit_disabled: bool,
    edit: Option<(SharedString, Click)>,
    remove: Option<(SharedString, Click)>,
    retry: Option<(SharedString, Click)>,
}

impl QueuedMessage {
    pub fn new(id: impl Into<ElementId>, state: impl Into<SharedString>, text: &str) -> Self {
        let start: String = text.chars().take(LONGEST).collect();
        Self {
            id: id.into(),
            state: state.into(),
            text: start.split_whitespace().collect::<Vec<_>>().join(" "),
            detail: None,
            disabled: false,
            edit_disabled: false,
            edit: None,
            remove: None,
            retry: None,
        }
    }

    /// A few quiet words behind the text, such as the number of files.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Only Edit has to wait, for example for a place to put the text.
    pub fn edit_disabled(mut self, disabled: bool) -> Self {
        self.edit_disabled = disabled;
        self
    }

    pub fn on_edit(
        mut self,
        label: impl Into<SharedString>,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.edit = Some((label.into(), Box::new(click)));
        self
    }

    pub fn on_remove(
        mut self,
        label: impl Into<SharedString>,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.remove = Some((label.into(), Box::new(click)));
        self
    }

    /// Takes the place of the two icons and marks the state as a problem.
    pub fn on_retry(
        mut self,
        label: impl Into<SharedString>,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.retry = Some((label.into(), Box::new(click)));
        self
    }
}

fn once(click: Click) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        if event.click_count() <= 1 {
            click(event, window, cx);
        }
    }
}

impl RenderOnce for QueuedMessage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let text = VisibleText::new(&self.text);
        let label = match &self.detail {
            Some(detail) => format!("{}: {}, {detail}", self.state, text.accessible()),
            None => format!("{}: {}", self.state, text.accessible()),
        };
        let disabled = self.disabled;
        let edit_disabled = disabled || self.edit_disabled;
        let icon = |id, icon, size, disabled, (label, click): (SharedString, Click)| {
            IconButton::new(id, label, icon)
                .icon_size(size)
                .size(px(24.), px(24.))
                .disabled(disabled)
                .on_click(once(click))
        };
        let state = if self.retry.is_some() {
            c.failed
        } else {
            c.text_faint
        };
        let (edit, remove) = if self.retry.is_some() {
            (None, None)
        } else {
            (self.edit, self.remove)
        };
        frame(self.id, 710., 12., c.line, cx)
            .test_support()
            .role(Role::Group)
            .aria_label(label)
            .flex()
            .flex_none()
            .items_center()
            .h(px(HEIGHT))
            .gap(px(12.))
            .pl(px(13.))
            .pr(px(10.))
            .child(TextStyle::Text12.line(self.state, state).flex_none())
            .child(
                text.element(TextStyle::Text13, c.text, c)
                    .id("queued-text")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .children(
                self.detail
                    .map(|detail| TextStyle::Text12.line(detail, c.text_faint).flex_none()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(2.))
                    .children(edit.map(|edit| icon("edit", Icon::Edit, 14., edit_disabled, edit)))
                    .children(
                        remove.map(|remove| icon("remove", Icon::Close, 10., disabled, remove)),
                    )
                    .children(self.retry.map(|(label, click)| {
                        Button::new("retry", label)
                            .small()
                            .disabled(disabled)
                            .on_click(once(click))
                    })),
            )
    }
}

/// The bar stands beside the rows, so it covers none of their buttons.
const BAR: f32 = 10.;

/// Keeps the rows in a small space above the box. Further ones scroll.
pub fn queued_messages(
    label: impl Into<SharedString>,
    most: usize,
    scroll: &ScrollHandle,
    rows: impl IntoIterator<Item = impl IntoElement>,
    cx: &App,
) -> impl IntoElement {
    let most = most.max(1);
    let rows: Vec<_> = rows.into_iter().collect();
    let scrolls = rows.len() > most;
    let most = most as f32;
    div()
        .relative()
        .child(
            div()
                .id("queued-messages")
                .test_support()
                .role(Role::List)
                .aria_label(label)
                .track_scroll(scroll)
                .overflow_y_scroll()
                .max_h(px(most * (HEIGHT + GAP) - GAP))
                .flex()
                .flex_col()
                .gap(px(GAP))
                .when(scrolls, |list| list.pr(px(BAR)))
                .children(rows),
        )
        .child(scrollbar(scroll, colours(cx)))
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        Context, Render, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, rc::Rc};

    struct Rows {
        count: usize,
        scroll: ScrollHandle,
        pressed: Rc<RefCell<Vec<String>>>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let press = |name: String| {
                let pressed = self.pressed.clone();
                move |_: &ClickEvent, _: &mut Window, _: &mut App| {
                    pressed.borrow_mut().push(name.clone())
                }
            };
            let rows: Vec<_> = (0..self.count)
                .map(|index| {
                    let text = format!("Message {index}\n{}", "with many words ".repeat(200));
                    let row = QueuedMessage::new(("row", index), "Waits", &text)
                        .on_edit(format!("Edit {index}"), press(format!("edit {index}")))
                        .on_remove(format!("Remove {index}"), press(format!("remove {index}")));
                    if index == 1 {
                        row.detail("2 files")
                            .on_retry("Try again", press("retry".into()))
                    } else {
                        row
                    }
                })
                .collect();
            div().id("page").tab_group().child(queued_messages(
                "Waiting",
                3,
                &self.scroll,
                rows,
                cx,
            ))
        }
    }

    fn rows(width: f32, count: usize) -> (Hidden, Rc<RefCell<Vec<String>>>) {
        let pressed = Rc::<RefCell<Vec<String>>>::default();
        let seen = pressed.clone();
        let hidden = Hidden::layout(Theme::Dark, width, 200., |_, cx| {
            cx.new(|_| Rows {
                count,
                scroll: ScrollHandle::new(),
                pressed,
            })
            .into()
        });
        (hidden, seen)
    }

    #[test]
    fn a_row_has_one_line_and_its_actions_work_with_the_mouse_and_the_keyboard() {
        let (mut hidden, pressed) = rows(556., 2);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let row = window.find(("row", 0_usize));
            assert_eq!(row.bounds().size, size(px(556.), px(34.)));
            assert!(
                row.label()
                    .unwrap()
                    .starts_with("Waits: Message 0 with many")
            );
            let text = window.within(("row", 0_usize)).find("queued-text").bounds();
            let edit = window.find_by_label("Edit 0");
            assert_eq!(edit.bounds().size, size(px(24.), px(24.)));
            assert!(text.right() <= edit.bounds().left());
            assert!(window.try_find_by_label("Edit 1").is_none());
            assert!(
                window
                    .find(("row", 1_usize))
                    .label()
                    .unwrap()
                    .ends_with(", 2 files")
            );
            window.within(("row", 0_usize)).click("edit", cx);
            window.press("tab", cx);
            window.press("space", cx);
            window.press("tab", cx);
            window.press("enter", cx);
        });
        assert_eq!(*pressed.borrow(), ["edit 0", "remove 0", "retry"]);
    }

    #[test]
    fn a_double_click_presses_once() {
        let (mut hidden, pressed) = rows(556., 1);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.within(("row", 0_usize)).double_click("remove", cx);
        });
        assert_eq!(*pressed.borrow(), ["remove 0"]);
    }

    #[test]
    fn many_rows_stay_in_a_small_space() {
        let (mut hidden, _) = rows(300., 50);
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let list = window.find("queued-messages");
            assert_eq!(list.role(), Some(Role::List));
            assert_eq!(list.bounds().size.height, px(3. * 34. + 2. * 6.));
            assert_eq!(list.bounds().origin, point(px(0.), px(0.)));
            let row = window.find(("row", 0_usize)).bounds();
            assert_eq!(row.right(), px(300. - BAR));
        });
    }
}
