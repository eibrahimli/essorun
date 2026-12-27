//! A disclosure row for a group of items.

use crate::{
    list_row::{Menu, context_menu, list_button},
    look::{Icon, TextStyle, colours},
};
use gpui::{
    App, ElementId, FocusHandle, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement, Styled, Window, prelude::FluentBuilder as _, px,
};
use std::rc::Rc;

type Change = Rc<dyn Fn(&bool, &mut Window, &mut App)>;
type Click = Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;

/// A group title with a chevron. The caller owns the expanded state.
#[derive(IntoElement)]
pub struct ProjectRow {
    id: ElementId,
    label: SharedString,
    open: bool,
    disabled: bool,
    focus: Option<FocusHandle>,
    change: Option<Change>,
    activate: Option<Click>,
    menu: Option<Menu>,
}

impl ProjectRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            open: false,
            disabled: false,
            focus: None,
            change: None,
            activate: None,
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

    pub fn on_change(mut self, change: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.change = Some(Rc::new(change));
        self
    }

    /// Opens a project on activation. Left and Right still fold and unfold it.
    pub fn on_open(
        mut self,
        open: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.activate = Some(Box::new(open));
        self
    }

    /// The point is absent for keyboard requests (Menu or Shift-F10).
    pub fn on_context_menu(
        mut self,
        menu: impl Fn(Option<gpui::Point<gpui::Pixels>>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(menu));
        self
    }
}

impl RenderOnce for ProjectRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let open = self.open;
        let (icon_colour, title_colour) = if self.disabled {
            (c.text_faint, c.text_faint)
        } else {
            (c.text_quiet, c.text)
        };
        let chevron = if open { Icon::Down } else { Icon::Right };
        let activate = self.activate.filter(|_| !self.disabled);
        let change = self.change.filter(|_| !self.disabled);
        let click = change.clone();
        list_button(self.id, self.label.clone(), c, 6., false, self.disabled)
            .aria_expanded(open)
            .when_some(self.focus, |row, focus| row.track_focus(&focus))
            .child(chevron.draw(icon_colour))
            .child(
                TextStyle::Text13Medium
                    .line(self.label, title_colour)
                    .min_w_0()
                    .ml(px(5.)),
            )
            .when_some(self.menu.filter(|_| !self.disabled), context_menu)
            .when(activate.is_some() || click.is_some(), |row| {
                row.on_click(move |event, window, cx| {
                    if let Some(activate) = &activate {
                        activate(event, window, cx);
                    } else if let Some(click) = &click {
                        click(&!open, window, cx);
                    }
                })
            })
            .when_some(change, |row, change| {
                row.on_key_down(move |event, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let next = match event.keystroke.key.as_str() {
                        "left" => false,
                        "right" => true,
                        _ => return,
                    };
                    if next != open {
                        change(&next, window, cx);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                })
            })
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, ParentElement, Render, Role, div, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Project(bool);

    impl Render for Project {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().id("projects").tab_group().px(px(6.)).child(
                ProjectRow::new("shop", "shop")
                    .open(self.0)
                    .on_change(cx.listener(|view, open, _, cx| {
                        view.0 = *open;
                        cx.notify();
                    })),
            )
        }
    }

    #[test]
    fn the_project_discloses_with_click_space_and_arrow_keys() {
        let mut hidden = Hidden::layout(Theme::Dark, 264., 40., |_, cx| {
            cx.new(|_| Project(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let project = window.find_by_label("shop");
            assert_eq!(project.role(), Some(Role::Button));
            assert_eq!(project.bounds().size, size(px(252.), px(28.)));
            window.click("shop", cx);
            assert_eq!(window.find("shop").expanded(), Some(true));
            window.press("cmd-left", cx);
            assert_eq!(window.find("shop").expanded(), Some(true));
            window.press("left", cx);
            assert_eq!(window.find("shop").expanded(), Some(false));
            window.press("right", cx);
            assert_eq!(window.find("shop").expanded(), Some(true));
            window.press("space", cx);
            assert_eq!(window.find("shop").expanded(), Some(false));
        });
    }
}
