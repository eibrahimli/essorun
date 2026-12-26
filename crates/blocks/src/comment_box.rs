//! A box for commenting on a line of code.

use crate::{
    button::Button,
    look::{colours, focus_ring},
    message_box::{
        edit_area, editor, frame, has_text, init_keys, lock, observe_text, restore_text,
        submit_on_enter, unlock, writing_keys,
    },
};
use gpui::{
    App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    SharedString, Subscription, Window,
    base::{
        TestSupportExt as _,
        input::{Enter, Escape, TextareaState},
    },
    div,
    prelude::*,
    px,
};

/// The actions a caller can handle. Cancel carries the draft so it can be saved.
#[derive(Clone, Debug)]
pub enum CommentEvent {
    Changed,
    Cancel(SharedString),
    Send(SharedString),
}

/// Names the actions of a comment box.
pub struct Labels {
    pub cancel: SharedString,
    pub send: SharedString,
}

/// An editable comment with Cancel and Send actions.
///
/// Keep one box for each comment draft. `Send` keeps the draft visible and locks
/// it against edits from the user and the caller. Call `sent` to clear it or
/// `failed` to let the user edit it again. The caller must ignore late replies
/// from earlier sends. GPUI clears the undo history when the editor locks.
///
/// The Mac accent picker may pass Return to GPUI before it closes because it
/// has no marked text.
pub struct CommentBox {
    id: ElementId,
    labels: Labels,
    text: Entity<TextareaState>,
    send_enabled: bool,
    _input: Subscription,
}

impl EventEmitter<CommentEvent> for CommentBox {}

impl CommentBox {
    pub fn new(
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        labels: Labels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        init_keys(cx);
        let text = editor(name.into(), placeholder.into(), 4, window, cx);
        Self {
            id: id.into(),
            labels,
            _input: observe_text(&text, CommentEvent::Changed, cx),
            text,
            send_enabled: true,
        }
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.text.read(cx).value()
    }

    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.text.read(cx).is_editable() {
            restore_text(&self.text, text.into(), window, cx);
            cx.notify();
        }
    }

    pub fn set_send_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.send_enabled = enabled;
        cx.notify();
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.text.read(cx).focus_handle(cx)
    }

    /// Clear the comment after the caller accepts it.
    pub fn sent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if unlock(&self.text, cx) {
            self.set_text("", window, cx);
            cx.emit(CommentEvent::Changed);
        }
    }

    /// Keep the comment and let the user edit or send it again.
    pub fn failed(&mut self, cx: &mut Context<Self>) {
        if unlock(&self.text, cx) {
            cx.notify();
        }
    }

    fn can_send(&self, cx: &App) -> bool {
        self.send_enabled && self.text.read(cx).is_editable() && has_text(&self.text, cx)
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_send(cx) {
            lock(&self.text, window, cx);
            self.focus_handle(cx).focus(window, cx);
            cx.emit(CommentEvent::Send(self.text(cx)));
            cx.notify();
        }
    }
}

impl Render for CommentBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        writing_keys(frame(self.id.clone(), 440., 10., c.text_faint, cx))
            .child(focus_ring(px(10.), px(0.), c.text, &self.focus_handle(cx)))
            .test_support()
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if submit_on_enter(&this.text, action, true, window, cx) {
                    this.send(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.text(cx).is_empty() {
                    cx.emit(CommentEvent::Cancel(this.text(cx)));
                } else {
                    window.blur(cx);
                }
            }))
            .flex()
            .flex_col()
            .pt(px(10.))
            .pb(px(7.))
            .px(px(7.))
            .gap(px(10.))
            .child(edit_area(&self.text).ml(px(6.)).mr(px(6.)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        Button::new("cancel-comment", self.labels.cancel.clone())
                            .disabled(!self.text.read(cx).is_editable())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.text.read(cx).is_editable() {
                                    cx.emit(CommentEvent::Cancel(this.text(cx)));
                                }
                            })),
                    )
                    .child(
                        Button::new("send-comment", self.labels.send.clone())
                            .main()
                            .disabled(!self.can_send(cx))
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, rc::Rc};

    struct Page(Entity<CommentBox>);

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().id("page").tab_group().child(self.0.clone())
        }
    }

    #[test]
    fn a_comment_uses_the_drawn_box_and_keeps_text_when_leaving_or_sending() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut view = None;
        let mut subscription = None;
        let mut hidden = Hidden::layout(Theme::Light, 500., 200., |window, cx| {
            let comment = cx.new(|cx| {
                CommentBox::new(
                    "comment",
                    "Line comment",
                    "Comment",
                    Labels {
                        cancel: "Cancel".into(),
                        send: "Send".into(),
                    },
                    window,
                    cx,
                )
            });
            let events = events.clone();
            subscription = Some(cx.subscribe(&comment, move |_, event, _| {
                events.borrow_mut().push(event.clone());
            }));
            view = Some(comment.clone());
            cx.new(|_| Page(comment)).into()
        });
        let _subscription = subscription.unwrap();
        let comment = view.unwrap();
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let outer = window.find("comment").bounds();
            assert_eq!(outer.size, size(px(440.), px(74.)));
            let input = window.find_by_label("Line comment");
            assert_eq!(input.role(), Some(Role::MultilineTextInput));
            assert_eq!(
                comment.read(cx).text.read(cx).input_bounds().origin - outer.origin,
                point(px(14.), px(11.))
            );
            for (name, x) in [("Cancel", 274.), ("Send", 356.)] {
                let button = window.find_by_label(name);
                assert_eq!(button.role(), Some(Role::Button));
                assert_eq!(button.bounds().size, size(px(76.), px(28.)));
                assert_eq!(button.bounds().origin - outer.origin, point(px(x), px(38.)));
            }
            assert_eq!(window.find_by_label("Send").disabled(), Some(true));
            window.click("send-comment", cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Line comment").focused(), Some(true));
            window.press("escape", cx);
        });
        assert!(
            matches!(events.borrow().as_slice(), [CommentEvent::Cancel(text)] if text.is_empty())
        );
        hidden.update(|window, cx| {
            window.click("input-state", cx);
            window.input("Read this number from the settings, please.", cx);
            window.press("escape", cx);
            assert_eq!(
                comment.read(cx).text(cx),
                "Read this number from the settings, please."
            );
            assert_ne!(window.find_by_label("Line comment").focused(), Some(true));

            window.click("input-state", cx);
            window.press("cmd-down", cx);
            window.press("shift-enter", cx);
            window.input("Thanks.", cx);
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Cancel").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Send").focused(), Some(true));
            window.press("enter", cx);
            window.click("send-comment", cx);
            window.click("cancel-comment", cx);
            window.press("enter", cx);
            window.input("discarded", cx);
            assert_eq!(
                comment.read(cx).text(cx),
                "Read this number from the settings, please.\nThanks."
            );

            comment.update(cx, |this, cx| this.failed(cx));
            window.click("input-state", cx);
            window.press("cmd-down", cx);
            window.input("!", cx);
            window.click("cancel-comment", cx);
            assert_eq!(
                comment.read(cx).text(cx),
                "Read this number from the settings, please.\nThanks.!"
            );
            window.click("send-comment", cx);
            comment.update(cx, |this, cx| this.sent(window, cx));
            assert_eq!(comment.read(cx).text(cx), "");
        });
        let events = events.borrow();
        let cancelled: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                CommentEvent::Cancel(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            cancelled,
            ["", "Read this number from the settings, please.\nThanks.!"]
        );
        let sent: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                CommentEvent::Send(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            [
                "Read this number from the settings, please.\nThanks.",
                "Read this number from the settings, please.\nThanks.!"
            ]
        );
    }
}
