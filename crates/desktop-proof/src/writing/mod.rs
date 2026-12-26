//! The message box.

mod attachments;
#[cfg(test)]
mod pictures;
#[cfg(test)]
mod tests;

use crate::look::{TEXT_FONT, Theme, colours};
use attachments::{Attachment, Content};
use gpui_kit::{
    App, ClipboardEntry, Context, Entity, EntityInputHandler, EventEmitter, Focusable, Image,
    IntoElement, KeyBinding, MouseButton, Render, Role, SharedString, Subscription, Window,
    base::{
        Button, TestSupportExt as _,
        input::{Enter, InputAccessibility, InputEditorStyle, Paste, Textarea, TextareaState},
    },
    div,
    prelude::*,
    px, svg,
};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = writing, no_json)]
struct NextFocus;

#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = writing, no_json)]
struct PreviousFocus;

pub fn init(cx: &mut App) {
    let context = Some("Writing > Input");
    cx.bind_keys([
        KeyBinding::new(
            "alt-enter",
            Enter {
                secondary: false,
                shift: true,
            },
            context,
        ),
        KeyBinding::new("tab", NextFocus, context),
        KeyBinding::new("shift-tab", PreviousFocus, context),
    ]);
}

/// What the user sent. The box tells it to whoever subscribes to it.
#[derive(Clone, Debug)]
#[allow(dead_code, reason = "The proof page has no message recipient")]
pub struct Message {
    pub text: String,
    pub pictures: Vec<Arc<Image>>,
    pub files: Vec<PathBuf>,
}

pub struct MessageBox {
    text: Entity<TextareaState>,
    attachments: Vec<Attachment>,
    next_id: usize,
    _observe_text: Subscription,
}

impl EventEmitter<Message> for MessageBox {}

impl MessageBox {
    pub fn new(
        placeholder: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = placeholder.into();
        let colours = colours(cx);
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .context_menu(true)
                .placeholder(placeholder.clone());
            state.set_accessibility(
                InputAccessibility::new(Some(Role::MultilineTextInput))
                    .with_label(Some("Message".into()))
                    .with_placeholder(Some(placeholder)),
            );
            state.set_editor_style(InputEditorStyle {
                foreground: colours.text.into(),
                muted_foreground: colours.text_faint.into(),
                caret: colours.text.into(),
                selection: colours.band_middle.opacity(0.45).into(),
                ..Default::default()
            });
            state
        });
        Self {
            _observe_text: cx.observe(&text, |_, _, cx| cx.notify()),
            text,
            attachments: Vec::new(),
            next_id: 0,
        }
    }

    fn can_send(&self, cx: &App) -> bool {
        !self.attachments.is_empty()
            || self
                .text
                .read(cx)
                .text()
                .chars()
                .any(|ch| !ch.is_whitespace())
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }

        let text = self.text.update(cx, |state, cx| {
            if state.is_composing() {
                state.unmark_text(window, cx);
            }
            let text = state.value().to_string();
            state.set_value("", window, cx);
            state.focus(window, cx);
            text
        });
        let mut message = Message {
            text,
            pictures: Vec::new(),
            files: Vec::new(),
        };
        for item in self.attachments.drain(..) {
            item.drop_preview(window);
            match item.content {
                Content::Picture { original, .. } => message.pictures.push(original),
                Content::File(path) => message.files.push(path),
            }
        }
        cx.emit(message);
        cx.notify();
    }

    fn enter(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if !self.text.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        if self.text.read(cx).is_composing() {
            cx.stop_propagation();
        } else if !action.secondary && !action.shift {
            cx.stop_propagation();
            self.send(window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if !self.text.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };

        // Finder can supply names as text alongside its paths.
        let mut paths = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
                _ => None,
            })
            .flatten()
            .peekable();
        if paths.peek().is_some() {
            for path in paths {
                self.attachments.push(Attachment {
                    id: self.next_id,
                    content: Content::File(path.clone()),
                });
                self.next_id += 1;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // Match the native pasteboard when a provider supplies both.
        // Leave text paste to the textarea, including its undo transaction.
        if item
            .entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::String(text) if !text.text.is_empty()))
        {
            return;
        }
        for entry in item.into_entries() {
            if let ClipboardEntry::Image(image) = entry {
                let item = Attachment::picture(self.next_id, Arc::new(image), cx);
                self.next_id += 1;
                self.attachments.push(item);
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    fn remove(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.attachments.iter().position(|item| item.id == id) {
            self.attachments.remove(index).drop_preview(window);
            self.text.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = colours(cx);
        let active = self.can_send(cx);
        let focused = self.text.read(cx).focus_handle(cx).is_focused(window);
        let back = match palette.theme {
            Theme::Dark => palette.raised,
            Theme::Light => palette.background,
        };

        div()
            .id("message-box")
            .test_support()
            .key_context("Writing")
            .capture_action(cx.listener(Self::enter))
            .capture_action(cx.listener(Self::paste))
            .on_action(|_: &NextFocus, window, cx| window.focus_next(cx))
            .on_action(|_: &PreviousFocus, window, cx| window.focus_prev(cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if !window.default_prevented() {
                        this.text.read(cx).focus_handle(cx).focus(window, cx);
                        window.prevent_default();
                    }
                }),
            )
            .w_full()
            .max_w(px(710.))
            .mx_auto()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(9.))
            .py(px(10.))
            .border_1()
            .border_color(if focused {
                palette.text_faint
            } else {
                palette.line
            })
            .rounded(px(12.))
            .bg(back)
            .font_family(TEXT_FONT)
            .text_size(px(13.))
            .text_color(palette.text)
            .line_height(px(18.))
            .when(!self.attachments.is_empty(), |element| {
                element.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(14.))
                        .pl(px(4.))
                        .pt(px(3.))
                        .pb(px(7.))
                        .children(
                            self.attachments
                                .iter()
                                .enumerate()
                                .map(|(index, item)| item.render(index + 1, cx)),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        Button::new("add-attachment")
                            .accessibility_label("Add attachment")
                            .disabled(true)
                            .size(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("icons/plus.svg")
                                    .size(px(14.))
                                    .text_color(palette.text_quiet),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py(px(3.))
                            .child(Textarea::new(&self.text)),
                    )
                    .child(
                        Button::new("send-message")
                            .accessibility_label("Send message")
                            .disabled(!active)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
                            .w(px(26.))
                            .h(px(24.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .bg(if active {
                                palette.main_button
                            } else {
                                palette.selected
                            })
                            .child(svg().path("icons/arrow-up.svg").size(px(16.)).text_color(
                                if active {
                                    palette.main_button_text
                                } else {
                                    palette.text_faint
                                },
                            )),
                    ),
            )
    }
}
