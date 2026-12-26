//! Text buttons for the main action and its alternatives.

use crate::look::{TextStyle, colours};
use gpui::{
    App, BoxShadow, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels,
    RenderOnce, Rgba, SharedString, Styled, Window, base, prelude::FluentBuilder as _, px,
};

pub(crate) type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A labelled button with the Mac button height and an optional fixed width.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    main: bool,
    disabled: bool,
    small: bool,
    width: Option<Pixels>,
    click: Option<Click>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            main: false,
            disabled: false,
            small: false,
            width: None,
            click: None,
        }
    }

    /// The main action, with a solid fill.
    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    /// A 24-point button for actions inside a row.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (height, radius, padding, minimum, style) = if self.small {
            (24., 6., 10., 0., TextStyle::Text12)
        } else {
            (28., 8., 14., 76., TextStyle::Text12Strong)
        };
        let colour = if self.disabled {
            c.text_faint
        } else if self.main {
            c.main_button_text
        } else {
            c.text
        };

        // GPUI includes a border in its box. Subtract it from the padding so
        // text keeps the same width and position when the border changes.
        let control = base::Button::new(self.id)
            .accessibility_label(self.label.clone())
            .disabled(self.disabled)
            .h(px(height))
            .rounded(px(radius))
            .max_w_full()
            .min_w(px(minimum))
            .px(px(padding - 1.))
            .border_1()
            .border_color(c.text_faint.opacity(0.))
            .when_some(self.width, |button, width| button.w(width).min_w_0())
            .when(!self.main && !self.disabled, |button| {
                button.border_color(c.text_faint)
            })
            .when(self.small, |button| button.bg(c.background))
            .when(!self.main, |button| {
                button.hover(|style| style.bg(c.selected))
            })
            .when(self.main, |button| button.bg(c.main_button))
            .when(self.disabled, |button| button.bg(c.selected))
            .when(!self.disabled, |button| {
                button.cursor_pointer().focus_visible(move |style| {
                    if self.main {
                        style.shadow(vec![
                            BoxShadow::new(px(0.), px(0.), c.background.into())
                                .spread_radius(px(1.)),
                            BoxShadow::new(px(0.), px(0.), c.text.into()).spread_radius(px(2.)),
                        ])
                    } else {
                        style.border_color(c.text)
                    }
                })
            })
            .child(style.line(self.label, colour));
        on_click(control, self.click)
    }
}

pub(crate) fn on_click(control: base::Button, click: Option<Click>) -> base::Button {
    control.when_some(click, |button, click| button.on_click(click))
}

pub(crate) fn focus_border(button: base::Button, text: Rgba) -> base::Button {
    button.focus_visible(move |style| style.border_color(text))
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, Role, div, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Buttons(Rc<Cell<usize>>);

    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0.clone();
            div()
                .id("buttons")
                .tab_group()
                .flex()
                .gap_1()
                .child(
                    Button::new("allow", "Allow")
                        .main()
                        .on_click(move |_, _, _| count.set(count.get() + 1)),
                )
                .child(Button::new("continue", "Continue").small())
                .child(Button::new("archive", "Archive").small())
                .child(Button::new("delete", "Delete").small())
                .child(
                    Button::new("waiting", "Finish")
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
                .child(Button::new("fixed", "Long text that cannot fit").width(px(40.)))
        }
    }

    #[test]
    fn button_matches_the_drawn_boxes_and_responds_to_pointer_and_keys() {
        let count = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 480., 40., |_, cx| {
            cx.new(|_| Buttons(count.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let allow = window.find_by_label("Allow");
            assert_eq!(allow.role(), Some(Role::Button));
            assert_eq!(allow.bounds().size, size(px(76.), px(28.)));
            for (label, width) in [("Continue", 69.), ("Archive", 61.), ("Delete", 56.)] {
                let box_size = window.find_by_label(label).bounds().size;
                assert_eq!(box_size.height, px(24.));
                assert!(
                    (box_size.width - px(width)).abs() <= px(1.),
                    "{label}: {box_size:?}"
                );
            }
            assert_eq!(
                window
                    .find_by_label("Long text that cannot fit")
                    .bounds()
                    .size
                    .width,
                px(40.)
            );
            window.press("tab", cx);
            assert!(window.find_by_label("Allow").focused().unwrap());
            window.press("space", cx);
            window.press("enter", cx);
            window.click("allow", cx);
            window.click("waiting", cx);
            assert_eq!(count.get(), 3);
            window.press("tab", cx);
            assert!(window.find_by_label("Continue").focused().unwrap());
        });
    }
}
