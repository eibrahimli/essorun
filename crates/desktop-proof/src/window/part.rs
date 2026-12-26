//! What a tab contains: a session with its conversation, or a terminal.

use super::blocks::{icon, text};
use super::conversation::{Conversation, MARGIN, WIDTH};
use super::sessions::{Agent, Session};
use crate::look::{CODE_FONT, colours};
use crate::terminal::{Start, Terminal};
use crate::writing::{Message, MessageBox};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, IntoElement, ParentElement, Render, StyleRefinement, Styled, TestSupportExt as _,
    Window,
    base::dock::{Panel, PanelEvent},
    div,
    prelude::*,
    px,
};

/// What a part asks the window to do.
pub enum Wish {
    /// A terminal below this session.
    Terminal(usize),
}

pub struct SessionPart {
    pub session: Session,
    pub conversation: Entity<Conversation>,
    pub(super) message_box: Entity<MessageBox>,
    focus: FocusHandle,
}

impl EventEmitter<Wish> for SessionPart {}
impl EventEmitter<PanelEvent> for SessionPart {}

impl Panel for SessionPart {
    fn panel_name(&self) -> &'static str {
        "session"
    }
}

impl Focusable for SessionPart {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SessionPart {
    pub fn new(
        session: Session,
        conversation: Conversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message_box = cx.new(|cx| MessageBox::new(session.agent.placeholder(), window, cx));
        cx.subscribe(&message_box, |part, _, message: &Message, cx| {
            let mut words = message.text.clone();
            if !message.pictures.is_empty() {
                words.push_str(&format!(" (pictures: {})", message.pictures.len()));
            }
            if !message.files.is_empty() {
                words.push_str(&format!(" (files: {})", message.files.len()));
            }
            part.conversation
                .update(cx, |conversation, cx| conversation.say(words, cx));
        })
        .detach();
        Self {
            session,
            conversation: cx.new(|_| conversation),
            message_box,
            focus: cx.focus_handle(),
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        let id = self.session.id;
        let tool = |name: &'static str, picture: &'static str, label: &'static str| {
            div()
                .id((name, id))
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .h(px(24.))
                .rounded(px(6.))
                .border_1()
                .border_color(colours.line)
                .cursor_pointer()
                .child(icon(picture, 14., colours.text_quiet))
                .child(text(12., colours.text, label))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(37.))
            .pl(px(MARGIN))
            .pr(px(9.5))
            .gap(px(3.))
            .border_b_1()
            .border_color(colours.line)
            .child(text(12., colours.text, self.session.project).font_weight(FontWeight::SEMIBOLD))
            .child(icon("branch", 14., colours.text_faint).ml(px(11.4)))
            .child(text(11., colours.text_quiet, self.session.branch).font_family(CODE_FONT))
            .child(div().flex_1())
            .child(
                tool("terminal", "terminal", "Terminal")
                    .pl(px(7.25))
                    .pr(px(10.))
                    .gap(px(4.5))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(Wish::Terminal(id)))),
            )
            .child(
                tool("changed-files", "changed-files", "Changed files")
                    .pl(px(5.65))
                    .pr(px(10.))
                    .gap(px(2.5))
                    .child(
                        text(
                            12.,
                            colours.text_faint,
                            self.session.changed_files.to_string(),
                        )
                        .ml(px(3.5)),
                    ),
            )
    }

    /// The machine, the permission mode, the model and the reasoning.
    fn choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colours = colours(cx);
        let agent = self.session.agent;
        let arrow = || icon("chevron-down-11", 11., colours.text_quiet);
        let yolo = agent == Agent::ClaudeCode;
        // The open lock is wider than the closed one.
        let (lock, lock_colour, weight, before, after) = if yolo {
            ("lock-open", colours.text, FontWeight::SEMIBOLD, -2., 4.)
        } else {
            ("lock", colours.text_quiet, FontWeight::NORMAL, -3., 2.)
        };
        let machine = if self.session.machine == "Mac" {
            "computer"
        } else {
            "machine"
        };
        let group = |name: &'static str| {
            div()
                .id((name, self.session.id))
                .test_support()
                .flex()
                .items_center()
                .h(px(24.))
        };
        div()
            .flex()
            .flex_none()
            .h(px(24.))
            .mt(px(8.))
            .mb(px(22.))
            .pl(px(14.))
            .pr(px(11.))
            .child(
                group("place")
                    .child(icon(machine, 14., colours.text_quiet).ml(px(-2.)))
                    .child(text(12., colours.text, self.session.machine).ml(px(3.5))),
            )
            .child(
                group("permission")
                    .ml(px(18.))
                    .child(icon(lock, 14., lock_colour).ml(px(before)))
                    .child(
                        text(12., colours.text, agent.permission())
                            .font_weight(weight)
                            .ml(px(after)),
                    )
                    .child(arrow().ml(px(3.))),
            )
            .child(div().flex_1())
            .child(
                group("model")
                    .child(text(12., colours.text, agent.model()))
                    .child(text(12., colours.text_quiet, "High").ml(px(6.)))
                    .child(arrow().ml(px(3.))),
            )
    }
}

impl Render for SessionPart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.session.id;
        div()
            .id(("part", id))
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(colours(cx).background)
            .child(self.header(cx))
            .child(
                div().flex_1().min_h_0().child(
                    self.conversation
                        .clone()
                        .cached(StyleRefinement::default().size_full()),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .px(px(MARGIN))
                    .pt(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(WIDTH))
                            .child(
                                div()
                                    .id(("message-box", id))
                                    .test_support()
                                    .min_h(px(46.))
                                    .child(self.message_box.clone()),
                            )
                            .child(self.choices(cx)),
                    ),
            )
    }
}

/// A terminal that has a tab of its own.
pub struct TerminalPart {
    terminal: Entity<Terminal>,
    focus: FocusHandle,
}

impl TerminalPart {
    pub fn new(start: Start, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            terminal: cx.new(|cx| Terminal::new(start, window, cx)),
            focus: cx.focus_handle(),
        }
    }
}

impl EventEmitter<PanelEvent> for TerminalPart {}

impl Panel for TerminalPart {
    fn panel_name(&self) -> &'static str {
        "terminal"
    }
}

impl Focusable for TerminalPart {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalPart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("terminal-part")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .bg(colours(cx).list_background)
            .child(self.terminal.clone())
    }
}

/// How a view fills its part. It is drawn again only when it has changed.
pub fn filled(view: gpui_kit::AnyView) -> AnyElement {
    view.cached(StyleRefinement::default().size_full())
        .into_any_element()
}
