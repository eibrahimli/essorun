//! A single tab, also usable inside a dock.

use crate::{
    button::{Click, on_click},
    list_row::{Menu, Symbol, context_menu},
    look::{Colours, Icon, TextStyle, colours, focus_border},
};
use gpui::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, Point, RenderOnce, Role, SharedString, StatefulInteractiveElement,
    Styled, TestSupportExt as _, Window, base, div, prelude::FluentBuilder as _, px, relative,
};
use std::rc::Rc;

pub(crate) const HEIGHT: f32 = 34.;
// Leave space for neighbouring tabs and the strip's actions.
const TITLE_LIMIT: f32 = 192.;
type Close = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A tab with space for a leading symbol, one line of text and an optional close button.
#[derive(IntoElement)]
pub struct Tab {
    pub(crate) id: ElementId,
    pub(crate) open: bool,
    pub(crate) disabled: bool,
    pub(crate) in_strip: bool,
    pub(crate) focus: Option<FocusHandle>,
    pub(crate) close_focus: Option<FocusHandle>,
    title: SharedString,
    symbol: Option<Symbol>,
    click: Option<Click>,
    close: Option<(SharedString, Close)>,
    menu: Option<Menu>,
}

impl Tab {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        symbol: impl Into<Option<Symbol>>,
    ) -> Self {
        Self {
            id: id.into(),
            open: false,
            disabled: false,
            in_strip: false,
            focus: None,
            close_focus: None,
            title: title.into(),
            symbol: symbol.into(),
            click: None,
            close: None,
            menu: None,
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    pub fn on_click(
        mut self,
        click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(click));
        self
    }

    /// Adds a named close button and lets a middle click close the tab.
    pub fn on_close(
        mut self,
        label: impl Into<SharedString>,
        close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((label.into(), Rc::new(close)));
        self
    }

    /// The point is absent for keyboard requests (Menu or Shift-F10).
    pub fn on_context_menu(
        mut self,
        menu: impl Fn(Option<Point<Pixels>>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(menu));
        self
    }
}

impl RenderOnce for Tab {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let keyboard_focus = window.last_input_was_keyboard()
            && self
                .focus
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window));
        let style = if self.open {
            TextStyle::Text12Medium
        } else {
            TextStyle::Text12
        };
        let colour = if self.disabled {
            c.text_faint
        } else if self.open {
            c.text
        } else {
            c.text_quiet
        };
        let symbol_name = self.symbol.as_ref().map(|symbol| symbol.name().to_owned());
        let symbol = match self.symbol {
            Some(symbol) if self.disabled => symbol.disabled().draw(c.text_faint),
            Some(symbol) => symbol.draw(c.text),
            None => div().size(px(14.)).flex_none().into_any_element(),
        };
        let button = base::Button::new(self.id.clone())
            .role(Role::Tab)
            .aria_selected(self.open)
            .accessibility_label(self.title.clone())
            .when_some(symbol_name, |button, name| button.aria_description(name))
            .disabled(self.disabled)
            .min_w_0()
            .h_full()
            .border_1()
            .border_color(c.text.opacity(0.))
            .pl(px(12.))
            .pr(px(if self.close.is_some() { 5.5 } else { 12. }))
            .gap(px(7.))
            .when(!self.disabled, |button| {
                focus_border(button.cursor_pointer(), c.text)
            })
            .when_some(self.focus, |button, focus| button.track_focus(&focus))
            .child(symbol)
            .child(
                style
                    .line(self.title, colour)
                    .min_w_0()
                    .max_w(px(TITLE_LIMIT))
                    .id("title")
                    .test_support(),
            );
        div()
            .id(self.id)
            .relative()
            .flex()
            .flex_none()
            .max_w(relative(1.))
            .items_center()
            .h(px(HEIGHT))
            .border_r_1()
            .border_color(c.line)
            .when(self.open, |tab| tab.bg(c.background))
            .when(self.disabled, |tab| tab.bg(c.selected))
            .when(!self.open && !self.disabled, |tab| {
                tab.hover(|style| style.bg(c.selected))
            })
            .when_some(self.menu.filter(|_| !self.disabled), context_menu)
            .child(on_click(button, self.click))
            .when_some(self.close, |tab, (label, close)| {
                let middle = close.clone();
                tab.pr(px(6.5))
                    .child(close_button(label, self.disabled, self.close_focus, self.open, c)
                        .on_click(move |event, window, cx| {
                            cx.stop_propagation();
                            close(event, window, cx);
                        }))
                    .when(!self.disabled, |tab| {
                        tab.on_aux_click(move |event, window, cx| {
                            if matches!(event, ClickEvent::Mouse(mouse) if mouse.up.button == MouseButton::Middle) {
                                middle(event, window, cx);
                                cx.stop_propagation();
                            }
                        })
                    })
            })
            .when(!self.open && self.in_strip && !keyboard_focus, |tab| {
                tab.child(
                    div()
                        .id("baseline")
                        .test_support()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(1.))
                        .bg(c.line),
                )
            })
    }
}

fn close_button(
    label: SharedString,
    disabled: bool,
    focus: Option<FocusHandle>,
    open: bool,
    c: Colours,
) -> base::Button {
    let hover = if open { c.selected } else { c.raised };
    base::Button::new("close")
        .accessibility_label(label)
        .disabled(disabled)
        .flex_none()
        .size(px(16.))
        .rounded(px(6.))
        .border_1()
        .border_color(c.text.opacity(0.))
        .hover(|style| style.bg(hover))
        .when(!disabled, |button| {
            focus_border(button.cursor_pointer(), c.text)
        })
        .when_some(focus, |button, focus| button.track_focus(&focus))
        .child(Icon::Close.draw(c.text_faint))
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{drag::DragLabel, look::Theme, status::State, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, point, size,
        test::{ClickOptions, TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, rc::Rc};

    struct SingleTab(Rc<RefCell<Vec<&'static str>>>);

    impl Render for SingleTab {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let select = self.0.clone();
            let close = self.0.clone();
            let menu = self.0.clone();
            let drag = self.0.clone();
            div()
                .id("dock-tab")
                .tab_group()
                .flex()
                .on_drag("Fix the login bug", move |title, offset, _, cx| {
                    drag.borrow_mut().push("drag");
                    cx.new(|_| {
                        DragLabel::new(*title, Symbol::icon(Icon::Terminal, "Terminal"), offset)
                    })
                })
                .child(
                    Tab::new(
                        "tab",
                        "Fix the login bug",
                        Symbol::mark(State::NeedsYou, "Needs you"),
                    )
                    .open(true)
                    .on_click(move |_, _, _| select.borrow_mut().push("select"))
                    .on_close("Close Fix the login bug", move |_, _, _| {
                        close.borrow_mut().push("close")
                    })
                    .on_context_menu(move |at, _, _| {
                        menu.borrow_mut().push(if at.is_some() {
                            "mouse menu"
                        } else {
                            "key menu"
                        })
                    }),
                )
        }
    }

    #[test]
    fn standalone_tab_places_its_close_button_and_keeps_activation_separate() {
        let events = Rc::new(RefCell::new(Vec::new()));
        let mut hidden = Hidden::layout(Theme::Dark, 300., 40., |_, cx| {
            cx.new(|_| SingleTab(events.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let tab = window.find_by_label("Fix the login bug");
            assert_eq!(tab.role(), Some(Role::Tab));
            assert_eq!(tab.selected(), Some(true));
            assert_eq!(tab.bounds().size.height, px(34.));
            assert!(
                (window
                    .find_by_label("Close Fix the login bug")
                    .bounds()
                    .center()
                    .x
                    - px(139.5))
                .abs()
                    <= px(1.)
            );
            assert_eq!(window.find_by_label("Needs you").bounds().origin.x, px(13.));
            assert_eq!(window.find("close").bounds().size, size(px(16.), px(16.)));

            window.press("tab", cx);
            window.press("enter", cx);
            window.press("shift-f10", cx);
            window.press("tab", cx);
            window.press("space", cx);
            window.click_at("tab", point(px(34.), px(17.)), cx);
            window.right_click("tab", cx);
            window.click("close", cx);
            window.click_with_options(
                "tab",
                ClickOptions::new().with_button(MouseButton::Middle),
                cx,
            );
            window.drag(point(px(35.), px(17.)), point(px(200.), px(17.)), cx);
            assert_eq!(
                &*events.borrow(),
                &[
                    "select",
                    "key menu",
                    "close",
                    "select",
                    "mouse menu",
                    "close",
                    "close",
                    "drag"
                ]
            );
        });
    }

    #[test]
    fn hovering_the_close_button_of_a_closed_tab_has_its_own_fill() {
        struct ClosedTab;
        impl Render for ClosedTab {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                Tab::new("tab", "Changed files", None).on_close("Close Changed files", |_, _, _| {})
            }
        }

        for theme in [Theme::Dark, Theme::Light] {
            let mut hidden = Hidden::layout(theme, 180., 40., |_, cx| cx.new(|_| ClosedTab).into());
            hidden.update(|window, cx| {
                window.render_frame(cx);
                window.hover("close", cx);
                let c = colours(cx);
                let bounds = window.find("close").bounds().scale(window.scale_factor());
                assert!(
                    window.painted_quads().iter().any(|quad| {
                        quad.bounds == bounds && quad.background == c.raised.into()
                    })
                );
            });
        }
    }
}
