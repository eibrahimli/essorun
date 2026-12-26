//! Small options for choosing one value or toggling several values.

use crate::{
    look::{TextStyle, colours, focus_ring},
    switch::Change,
};
use gpui::{
    App, Axis, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, base,
    prelude::FluentBuilder, px,
};

/// A horizontal group with one tab stop. Its radio options wrap on arrow keys.
pub fn option_group(id: impl Into<ElementId>, label: impl Into<SharedString>) -> base::RadioGroup {
    base::RadioGroup::new(id)
        .axis(Axis::Horizontal)
        .aria_label(label)
        .flex()
        .min_w_0()
        .max_w_full()
        .gap(px(4.))
}

/// A small option. It is an independent checkbox unless used as a radio.
#[derive(IntoElement)]
pub struct OptionButton {
    id: ElementId,
    label: SharedString,
    selected: bool,
    radio: bool,
    width: Option<Pixels>,
    disabled: bool,
    change: Option<Change<bool>>,
}

impl OptionButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: false,
            radio: false,
            width: None,
            disabled: false,
            change: None,
        }
    }

    /// Use inside an option group when only one choice can be checked.
    pub fn radio(mut self) -> Self {
        self.radio = true;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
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

    fn style<E: Styled + InteractiveElement + ParentElement + FluentBuilder>(
        &self,
        element: E,
        cx: &App,
        focus: &FocusHandle,
    ) -> E {
        let c = colours(cx);
        let (fill, edge, text) = if self.disabled {
            (c.selected, c.line, c.text_faint)
        } else if self.selected {
            (c.selected, c.text, c.text)
        } else {
            (c.background.opacity(0.), c.line, c.text_quiet)
        };
        element
            .flex()
            .items_center()
            .justify_center()
            .min_w_0()
            .max_w_full()
            .h(px(28.))
            .rounded(px(7.))
            .border_1()
            .border_color(edge)
            .bg(fill)
            .px(px(if self.width.is_some() { 2. } else { 10. }))
            .when_some(self.width, |b, width| b.w(width))
            .when(!self.disabled, |b| {
                b.relative()
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.selected))
                    .child(focus_ring(px(7.), px(2.), c.text, focus))
            })
            .child(TextStyle::Text12Medium.line(self.label.clone(), text))
    }
}

impl RenderOnce for OptionButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        if self.radio {
            self.style(
                base::Radio::new(self.id.clone())
                    .accessibility_label(self.label.clone())
                    .track_focus(&focus)
                    .checked(self.selected)
                    .disabled(self.disabled),
                cx,
                &focus,
            )
            .when_some(self.change, |b, change| {
                b.on_change(move |checked, _, window, cx| change(&checked, window, cx))
            })
            .into_any_element()
        } else {
            self.style(
                base::Checkbox::new(self.id.clone())
                    .accessibility_label(self.label.clone())
                    .track_focus(&focus)
                    .checked(self.selected)
                    .disabled(self.disabled),
                cx,
                &focus,
            )
            .when_some(self.change, |b, change| {
                b.on_change(move |state, _, window, cx| {
                    change(&(state == base::CheckboxState::Checked), window, cx);
                })
            })
            .into_any_element()
        }
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, div, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Schedule {
        frequency: usize,
        monday: bool,
    }

    impl Render for Schedule {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let owner = cx.entity();
            div()
                .id("schedule")
                .tab_group()
                .flex()
                .gap(px(14.))
                .child(
                    option_group("frequency", "When").children(
                        ["Once", "Every day", "Days", "Hours"]
                            .into_iter()
                            .enumerate()
                            .map(|(index, label)| {
                                let owner = owner.clone();
                                OptionButton::new(label, label)
                                    .selected(index == self.frequency)
                                    .radio()
                                    .disabled(index == 1)
                                    .on_change(move |_, _, cx| {
                                        owner.update(cx, |state, cx| {
                                            state.frequency = index;
                                            cx.notify();
                                        })
                                    })
                            }),
                    ),
                )
                .child(
                    OptionButton::new("mon", "Mon")
                        .selected(self.monday)
                        .width(px(42.))
                        .on_change(move |checked, _, cx| {
                            owner.update(cx, |state, cx| {
                                state.monday = *checked;
                                cx.notify();
                            })
                        }),
                )
        }
    }

    #[test]
    fn arrows_select_a_frequency_and_weekdays_toggle_independently() {
        let mut hidden = Hidden::layout(Theme::Dark, 380., 40., |_, cx| {
            cx.new(|_| Schedule {
                frequency: 2,
                monday: true,
            })
            .into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let days = window.find_by_label("Days");
            let every_day = window.find_by_label("Every day");
            assert_eq!(days.role(), Some(Role::RadioButton));
            assert_eq!(days.checked(), Some(true));
            assert!((every_day.bounds().size.width - px(76.)).abs() <= px(1.));
            assert_eq!(days.bounds().left() - every_day.bounds().right(), px(4.));
            let mon = window.find_by_label("Mon");
            assert_eq!(mon.role(), Some(Role::CheckBox));
            assert_eq!(mon.bounds().size, size(px(42.), px(28.)));
            window.press("tab", cx);
            assert_eq!(window.find("Days").focused(), Some(true));
            window.press("left", cx);
            assert_eq!(window.find("Once").checked(), Some(true));
            window.press("left", cx);
            assert_eq!(window.find("Hours").checked(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("mon").focused(), Some(true));
            window.press("space", cx);
            assert_eq!(window.find("mon").checked(), Some(false));
            window.click("Days", cx);
            assert_eq!(window.find("Days").checked(), Some(true));
            assert_eq!(window.find("mon").checked(), Some(false));
            window.click("mon", cx);
            assert_eq!(window.find("mon").checked(), Some(true));
        });
    }
}
