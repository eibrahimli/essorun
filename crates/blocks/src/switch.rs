//! A switch for a choice that takes effect immediately.

use crate::look::{colours, focus_ring};
use gpui::{
    App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, TestSupportExt as _, Window, base, div, prelude::FluentBuilder as _, px,
};

pub(crate) type Change<T> = Box<dyn Fn(&T, &mut Window, &mut App)>;

/// A 40-point switch whose state is supplied by its caller.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    selected: bool,
    disabled: bool,
    change: Option<Change<bool>>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: false,
            disabled: false,
            change: None,
        }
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

impl RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (track, knob) = if self.disabled {
            (c.selected, c.text_faint)
        } else if self.selected {
            (c.main_button, c.background)
        } else {
            (c.band_off, c.background)
        };
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        base::Switch::new(self.id)
            .track_focus(&focus)
            .accessibility_label(self.label)
            .checked(self.selected)
            .disabled(self.disabled)
            .w(px(40.))
            .h(px(24.))
            .flex()
            .flex_none()
            .items_center()
            .when(self.selected, |s| s.justify_end())
            .rounded_full()
            .border_1()
            .border_color(track)
            .px(px(2.))
            .bg(track)
            .when(!self.disabled, |s| {
                s.relative()
                    .cursor_pointer()
                    .child(focus_ring(px(12.), px(3.), c.text, &focus))
            })
            .when_some(self.change, |s, change| {
                s.on_change(move |checked, _, window, cx| change(&checked, window, cx))
            })
            .child(
                div()
                    .id("knob")
                    .test_support()
                    .size(px(18.))
                    .rounded_full()
                    .bg(knob),
            )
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

    struct Switches(bool);

    impl Render for Switches {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div()
                .id("switches")
                .tab_group()
                .flex()
                .gap(px(8.))
                .child(
                    Switch::new("ask", "An agent asks a question")
                        .selected(self.0)
                        .on_change(move |checked, _, cx| {
                            owner.update(cx, |state, cx| {
                                state.0 = *checked;
                                cx.notify();
                            })
                        }),
                )
                .child(
                    Switch::new("job", "A job has failed")
                        .selected(true)
                        .disabled(true)
                        .on_change(|_, _, _| panic!("disabled")),
                )
        }
    }

    #[test]
    fn the_on_switch_has_a_gap_around_its_keyboard_outline() {
        for theme in [Theme::Dark, Theme::Light] {
            let mut hidden =
                Hidden::layout(theme, 120., 40., |_, cx| cx.new(|_| Switches(true)).into());
            hidden.update(|window, cx| {
                window.press("tab", cx);
                let switch = window.find_by_label("An agent asks a question");
                assert_eq!(switch.checked(), Some(true));
                assert_eq!(switch.focused(), Some(true));
                let scale = window.scale_factor();
                let outline = switch.bounds().dilate(px(2.)).scale(scale);
                assert!(window.painted_quads().iter().any(|quad| {
                    quad.bounds == outline
                        && quad.border_color == colours(cx).text.into()
                        && quad.border_widths.top == px(1.).scale(scale)
                }));
            });
        }
    }

    #[test]
    fn switch_moves_its_knob_and_accepts_mouse_and_keyboard() {
        let mut hidden = Hidden::layout(Theme::Dark, 120., 40., |_, cx| {
            cx.new(|_| Switches(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let switch = window.find_by_label("An agent asks a question");
            let knob = window.within("ask").find("knob").bounds();
            assert_eq!(switch.role(), Some(Role::Switch));
            assert_eq!(switch.checked(), Some(false));
            assert_eq!(switch.bounds().size, size(px(40.), px(24.)));
            assert_eq!(knob.origin - switch.bounds().origin, point(px(3.), px(3.)));
            assert_eq!(knob.size, size(px(18.), px(18.)));
            window.press("tab", cx);
            assert_eq!(window.find("ask").focused(), Some(true));
            window.press("space", cx);
            let switch = window.find("ask");
            assert_eq!(switch.checked(), Some(true));
            let knob = window.within("ask").find("knob").bounds();
            assert_eq!(knob.origin - switch.bounds().origin, point(px(19.), px(3.)));
            window.click("ask", cx);
            assert_eq!(window.find("ask").checked(), Some(false));
            window.click("job", cx);
            assert_eq!(window.find("job").disabled(), Some(true));
        });
    }
}
