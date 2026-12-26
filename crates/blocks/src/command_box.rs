//! A command and its copy action, or a copy action next to existing text.

use crate::{
    icon_button::IconButton,
    look::{Icon, TextStyle, Theme, VisibleText, colours},
};
use gpui::{
    ClipboardItem, Context, ElementId, InteractiveElement, IntoElement, ParentElement, Render,
    Role, SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, accesskit,
    div, prelude::FluentBuilder as _, px,
};
use std::time::Duration;

/// The appearances of a copyable command.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Box,
    InPanel,
    Large,
    /// The caller uses [VisibleText] to show the text next to this copy action.
    Inline,
}

const FEEDBACK: Duration = Duration::from_secs(2);

/// Copies the command or the words next to the button and confirms the copy.
pub struct CommandBox {
    id: ElementId,
    text: SharedString,
    label: SharedString,
    copied: SharedString,
    kind: Kind,
    disabled: bool,
    copy: usize,
    show_check: bool,
}

impl CommandBox {
    pub fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        label: impl Into<SharedString>,
        copied: impl Into<SharedString>,
        kind: Kind,
    ) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            label: label.into(),
            copied: copied.into(),
            kind,
            disabled: false,
            copy: 0,
            show_check: false,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Changes the displayed and copied text together.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.text = text.into();
        self.show_check = false;
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.text.to_string()));
        self.copy += 1;
        self.show_check = true;
        let copy = self.copy;
        let timer = cx.background_executor().timer(FEEDBACK);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                if this.copy == copy {
                    this.show_check = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for CommandBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let (height, padding, icon, area) = match self.kind {
            Kind::Inline => (20., 0., 14., 20.),
            Kind::Large => (36., 14., 16., 24.),
            Kind::Box | Kind::InPanel => (34., 12., 16., 24.),
        };
        let feedback = self.copied.clone();
        let copy = self.copy;
        let original = self.text.clone();
        let shown = VisibleText::new(&original);
        div()
            .id(self.id.clone())
            .test_support()
            .role(Role::Group)
            .aria_label(shown.accessible().clone())
            .when(self.show_check, |row| {
                row.a11y_synthetic_children(move |builder| {
                    let mut node = accesskit::Node::new(Role::Status);
                    node.set_label(feedback.as_ref());
                    node.set_live(accesskit::Live::Polite);
                    builder.push_child(builder.synthetic_node_id(copy), node);
                })
            })
            .flex()
            .items_center()
            .min_h(px(height))
            .when(self.kind != Kind::Inline, |row| {
                row.w_full()
                    .min_w_0()
                    .rounded(px(8.))
                    .pl(px(padding))
                    .pr(px(if self.kind == Kind::Large { 8. } else { 6. }))
                    .py(px(5.))
                    .gap(px(6.))
                    .bg(if self.kind == Kind::InPanel && c.theme == Theme::Dark {
                        c.background
                    } else {
                        c.raised
                    })
                    .child(shown.element(TextStyle::Code12, c.text, c).flex_1())
            })
            .child(
                IconButton::new(
                    "copy",
                    if self.show_check {
                        self.copied.clone()
                    } else {
                        self.label.clone()
                    },
                    if self.show_check {
                        Icon::Check
                    } else {
                        Icon::Copy
                    },
                )
                .icon_size(icon)
                .size(px(area), px(area))
                .disabled(self.disabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.text == original && !this.disabled {
                        this.copy(cx);
                    }
                })),
            )
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::testing::Hidden;
    use gpui::{AppContext as _, size, test::TestWindowExt as _};

    #[test]
    fn copy_works_with_click_and_return_and_confirms_each_copy() {
        let text = "essorun pair";
        let mut hidden = Hidden::layout(Theme::Dark, 412., 150., |_, cx| {
            cx.new(|_| CommandBox::new("command", text, "Copy command", "Copied", Kind::InPanel))
                .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let command = window.find("command");
            assert_eq!(command.bounds().size, size(px(412.), px(34.)));
            assert_eq!(command.label(), Some(text));
            let copy = window.find("copy");
            assert_eq!(copy.role(), Some(Role::Button));
            assert_eq!(copy.label(), Some("Copy command"));
            assert_eq!(copy.bounds().center().x, px(394.));
            window.click("copy", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(text)
            );
            assert_eq!(window.find("copy").label(), Some("Copied"));
        });
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_secs(1));
        hidden.update(|window, cx| window.press("enter", cx));
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_secs(1));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("copy").label(), Some("Copied"));
        });
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_secs(1));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("copy").label(), Some("Copy command"));
        });
    }

    #[test]
    fn hidden_letters_are_named_but_copy_keeps_the_original() {
        let original = "cp א b\u{202e}";
        let mut hidden = Hidden::layout(Theme::Light, 412., 150., |_, cx| {
            cx.new(|_| CommandBox::new("command", original, "Copy", "Copied", Kind::InPanel))
                .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("command").label(), Some("cp א b⟨U+202E⟩"));
            window.click("copy", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(original)
            );
        });
    }

    #[test]
    fn box_sizes_and_inline_disabled_copy_match_their_uses() {
        for (kind, width, height) in [
            (Kind::Box, 412., 34.),
            (Kind::Large, 480., 36.),
            (Kind::Inline, 20., 20.),
        ] {
            let mut hidden = Hidden::layout(Theme::Light, width, 140., |_, cx| {
                cx.new(|_| {
                    CommandBox::new("command", "essorun project add", "Copy", "Copied", kind)
                        .disabled(kind == Kind::Inline)
                })
                .into()
            });
            hidden.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.find("command").bounds().size,
                    size(px(width), px(height))
                );
                if kind == Kind::Inline {
                    window.click("copy", cx);
                    assert_eq!(window.find("copy").disabled(), Some(true));
                    assert!(cx.read_from_clipboard().is_none());
                }
            });
        }
    }

    #[test]
    fn a_wrapped_command_keeps_its_original_spaces_and_newlines_on_copy() {
        let command = format!("essorun project add\n  {}", "project/".repeat(12));
        let mut hidden = Hidden::layout(Theme::Dark, 230., 150., |_, cx| {
            cx.new(|_| CommandBox::new("command", command.as_str(), "Copy", "Copied", Kind::Box))
                .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("command").bounds().size.height > px(34.));
            window.click("copy", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(command.as_str())
            );
        });
    }
}
