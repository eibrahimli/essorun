//! A checkbox with an optional clickable label.

use crate::{
    look::{Icon, TextStyle, colours, focus_ring},
    switch::Change,
};
use gpui::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, TestSupportExt as _, Window, base, div, prelude::FluentBuilder as _, px,
};

/// A checkbox for an independent choice. Its label takes part in the same click target.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: SharedString,
    selected: bool,
    show_label: bool,
    disabled: bool,
    change: Option<Change<bool>>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: false,
            show_label: true,
            disabled: false,
            change: None,
        }
    }

    /// Keep the name for assistive technology while showing only the box.
    pub fn icon_only(mut self) -> Self {
        self.show_label = false;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, change: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.change = Some(Box::new(change));
        self
    }
}

impl RenderOnce for Checkbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (edge, fill, check, text) = if self.disabled {
            (c.text_faint, c.selected, c.text_faint, c.text_faint)
        } else if self.selected {
            (c.main_button, c.main_button, c.main_button_text, c.text)
        } else {
            (
                c.text_faint,
                c.background.opacity(0.),
                c.main_button_text,
                c.text,
            )
        };
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        base::Checkbox::new(self.id)
            .accessibility_label(self.label.clone())
            .track_focus(&focus)
            .checked(self.selected)
            .disabled(self.disabled)
            .flex()
            .items_center()
            .max_w_full()
            .min_w_0()
            .h(px(if self.show_label { 24. } else { 14. }))
            .gap(px(7.))
            .rounded(px(4.))
            .when(self.disabled, |b| b.bg(c.selected))
            .when(!self.disabled, |b| {
                b.cursor_pointer().hover(move |style| style.bg(c.selected))
            })
            .when_some(self.change, |b, change| {
                b.on_change(move |state, _, window, cx| {
                    change(&(state == base::CheckboxState::Checked), window, cx);
                })
            })
            .child(
                div()
                    .id("box")
                    .test_support()
                    .size(px(14.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(edge)
                    .bg(fill)
                    .when(self.selected, |b| {
                        b.child(Icon::Check.at(11., check).flex_none())
                    }),
            )
            .when(self.show_label, |b| {
                b.child(
                    TextStyle::Text12
                        .line(self.label, text)
                        .id("caption")
                        .test_support(),
                )
            })
            .when(!self.disabled, |b| {
                b.relative()
                    .child(focus_ring(px(4.), px(2.), c.text, &focus))
            })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Worktree(bool);

    impl Render for Worktree {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div()
                .id("checkboxes")
                .tab_group()
                .flex()
                .gap(px(8.))
                .child(
                    Checkbox::new("worktree", "New worktree")
                        .selected(self.0)
                        .on_change(move |checked, _, cx| {
                            owner.update(cx, |state, cx| {
                                state.0 = *checked;
                                cx.notify();
                            })
                        }),
                )
                .child(
                    Checkbox::new("other", "Other folder")
                        .icon_only()
                        .selected(true),
                )
        }
    }

    #[test]
    fn both_checked_checkboxes_have_a_gap_around_their_keyboard_outline() {
        for theme in [Theme::Dark, Theme::Light] {
            let mut hidden =
                Hidden::layout(theme, 150., 40., |_, cx| cx.new(|_| Worktree(true)).into());
            hidden.update(|window, cx| {
                for label in ["New worktree", "Other folder"] {
                    window.press("tab", cx);
                    let checkbox = window.find_by_label(label);
                    assert_eq!(checkbox.checked(), Some(true));
                    assert_eq!(checkbox.focused(), Some(true));
                    let scale = window.scale_factor();
                    let outline = checkbox.bounds().dilate(px(2.)).scale(scale);
                    assert!(window.painted_quads().iter().any(|quad| {
                        quad.bounds == outline
                            && quad.border_color == colours(cx).text.into()
                            && quad.border_widths.top == px(1.).scale(scale)
                    }));
                }
            });
        }
    }

    #[test]
    fn checkbox_label_is_part_of_the_click_target() {
        let mut hidden = Hidden::layout(Theme::Light, 150., 40., |_, cx| {
            cx.new(|_| Worktree(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let checkbox = window.find_by_label("New worktree");
            let mark = window.within("worktree").find("box").bounds();
            let caption = window.within("worktree").find("caption").bounds();
            assert_eq!(checkbox.role(), Some(Role::CheckBox));
            assert_eq!(checkbox.checked(), Some(false));
            assert_eq!(
                mark.origin - checkbox.bounds().origin,
                point(px(0.), px(5.))
            );
            assert_eq!(mark.size, size(px(14.), px(14.)));
            assert_eq!(caption.left() - mark.right(), px(7.));
            assert_eq!(
                window.find_by_label("Other folder").bounds().size,
                mark.size
            );
            window.press("tab", cx);
            assert_eq!(window.find("worktree").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(window.find("worktree").checked(), Some(true));
            window.click("caption", cx);
            assert_eq!(window.find("worktree").checked(), Some(false));
            window.within("worktree").click("box", cx);
            assert_eq!(window.find("worktree").checked(), Some(true));
        });
    }
}
