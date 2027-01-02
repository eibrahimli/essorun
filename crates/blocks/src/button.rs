//! Text buttons for the main action and its alternatives.

use crate::look::{Icon, TextStyle, TextTooltip, colours, focus_border, focus_ring};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, base,
    prelude::FluentBuilder as _, px,
};

pub(crate) type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A labelled button with the Mac button height and an optional fixed width.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<Icon>,
    icon_only: bool,
    description: Option<SharedString>,
    main: bool,
    disabled: bool,
    small: bool,
    width: Option<Pixels>,
    min_width: Option<Pixels>,
    label_tooltip: bool,
    click: Option<Click>,
    focus: Option<FocusHandle>,
    focusable: bool,
    open: Option<bool>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            icon_only: false,
            description: None,
            main: false,
            disabled: false,
            small: false,
            width: None,
            min_width: None,
            label_tooltip: false,
            click: None,
            focus: None,
            focusable: true,
            open: None,
        }
    }

    /// Adds context for the screen reader.
    pub(crate) fn description(mut self, description: SharedString) -> Self {
        self.description = Some(description);
        self
    }

    /// Draws an icon before the name.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Draws only the icon. The name is there for the screen reader and on hover.
    pub fn icon_only(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self.icon_only = true;
        self.label_tooltip = true;
        self.width = Some(px(30.));
        self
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

    /// Reserves a minimum width and grows to fit the label.
    pub fn min_width(mut self, width: Pixels) -> Self {
        self.min_width = Some(width);
        self
    }

    /// Shows the full name on hover when space limits the label.
    pub fn label_tooltip(mut self) -> Self {
        self.label_tooltip = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Reports whether the menu or panel opened by this button is visible.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    /// Shares the focus handle with the caller.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub(crate) fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let (height, radius, padding, minimum, style) = if self.small {
            (24., 6., 10., 0., TextStyle::Text12)
        } else {
            let minimum = if self.icon.is_some() { 0. } else { 76. };
            (28., 8., 14., minimum, TextStyle::Text12Strong)
        };
        let padding = if self.icon_only { 8. } else { padding };
        let colour = if self.disabled {
            c.text_faint
        } else if self.main {
            c.main_button_text
        } else {
            c.text
        };

        let focus = self.focus.or_else(|| {
            self.focusable.then(|| {
                window
                    .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                    .read(cx)
                    .clone()
            })
        });

        // The plain button's padding includes the border.
        let label = self.label.clone();
        let control = base::Button::new(self.id)
            .accessibility_label(self.label.clone())
            .when_some(self.description, |button, description| {
                button.aria_description(description)
            })
            .focusable(self.focusable)
            .when_some(focus.as_ref(), |button, focus| button.track_focus(focus))
            .when_some(self.open, |button, open| button.aria_expanded(open))
            .relative()
            .disabled(self.disabled)
            .h(px(height))
            .rounded(px(radius))
            .max_w_full()
            .min_w(self.min_width.unwrap_or(px(minimum)))
            .px(px(if self.main { padding } else { padding - 1. }))
            .when(!self.main, |button| {
                button.border_1().border_color(c.text_faint.opacity(0.))
            })
            .when_some(self.width, |button, width| button.w(width).min_w_0())
            .when(!self.main && !self.disabled, |button| {
                button.border_color(c.text_faint)
            })
            .when(self.small, |button| button.bg(c.background))
            .when(!self.main, |button| {
                button.hover(|style| style.bg(c.selected))
            })
            .when(self.main, |button| button.bg(c.main_button))
            .when(
                self.open == Some(true) && !self.main || self.disabled,
                |button| button.bg(c.selected),
            )
            .when(!self.disabled, |button| button.cursor_pointer())
            .when(self.focusable && !self.disabled && !self.main, |button| {
                focus_border(button, c.text)
            })
            .when(self.label_tooltip, |button| {
                button.tooltip(move |_, cx| TextTooltip::view(label.clone(), cx))
            })
            .when(self.icon.is_some(), |button| button.gap(px(4.)))
            .children(self.icon.map(|icon| icon.at(14., colour).flex_none()))
            .when(!self.icon_only, |button| {
                button.child(style.line(self.label, colour).min_w_0())
            })
            .when_some(
                focus.filter(|_| self.main && !self.disabled),
                |button, focus| button.child(focus_ring(px(radius), px(2.), c.text, &focus)),
            );
        on_click(control, self.click)
    }
}

pub(crate) fn on_click(control: base::Button, click: Option<Click>) -> base::Button {
    control.when_some(click, |button, click| button.on_click(click))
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

    struct WithIcons;

    impl Render for WithIcons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .child(Button::new("pause", "Pause").icon(Icon::Pause))
                .child(Button::new("edit", "Edit").icon(Icon::Edit))
                .child(Button::new("run", "Run now").icon(Icon::Play).main())
                .child(Button::new("more", "More actions").icon_only(Icon::More))
        }
    }

    #[test]
    fn an_icon_stands_before_the_name_and_a_button_without_a_name_has_one_to_speak() {
        let mut hidden =
            Hidden::layout(Theme::Dark, 400., 40., |_, cx| cx.new(|_| WithIcons).into());
        hidden.update(|window, cx| {
            window.render_frame(cx);
            for (id, name, width) in [
                ("pause", "Pause", 80.),
                ("edit", "Edit", 69.),
                ("run", "Run now", 95.),
                ("more", "More actions", 30.),
            ] {
                let button = window.find(id);
                assert_eq!(button.label(), Some(name));
                let size = button.bounds().size;
                assert!((size.width - px(width)).abs() <= px(1.), "{id} {size:?}");
                assert_eq!(size.height, px(28.));
            }
        });
    }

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
