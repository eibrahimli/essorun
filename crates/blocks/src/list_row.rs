//! A selectable line in the left list.

use crate::{
    button::{Click, on_click},
    look::{Colours, Icon, TextStyle, colours, focus_border},
    status::{State, Status},
};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Point, Render, RenderOnce, Rgba, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, base, div,
    prelude::FluentBuilder as _, px, relative,
};
use std::rc::Rc;

pub(crate) type Menu = Rc<dyn Fn(Option<Point<Pixels>>, &mut Window, &mut App)>;
type Drag = Box<dyn FnOnce(base::Button) -> base::Button>;

/// The leading symbol of a row, tab or drag label.
#[derive(Clone)]
pub enum Symbol {
    Mark(State, SharedString),
    Icon(Icon, SharedString),
}

impl Symbol {
    /// Gives a status mark its spoken name.
    pub fn mark(state: State, name: impl Into<SharedString>) -> Self {
        Self::Mark(state, name.into())
    }

    /// Gives an icon its spoken name.
    pub fn icon(icon: Icon, name: impl Into<SharedString>) -> Self {
        Self::Icon(icon, name.into())
    }

    pub(crate) fn draw(self, colour: Rgba) -> AnyElement {
        match self {
            Self::Icon(icon, _) => icon.at(14., colour).into_any_element(),
            Self::Mark(state, name) => Status::new("mark", name, state).into_any_element(),
        }
    }

    pub(crate) fn disabled(self) -> Self {
        match self {
            Self::Mark(_, label) => Self::Mark(State::Quiet, label),
            icon => icon,
        }
    }

    pub(crate) fn name(&self) -> &str {
        match self {
            Self::Icon(_, name) | Self::Mark(_, name) => name,
        }
    }
}

/// A row with a symbol, a title and optional detail at the trailing edge.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    title: SharedString,
    symbol: Symbol,
    detail: Option<SharedString>,
    spoken_detail: Option<SharedString>,
    nested: bool,
    quiet: bool,
    selected: bool,
    outlined: bool,
    disabled: bool,
    expanded: Option<bool>,
    editor: Option<AnyElement>,
    focus: Option<FocusHandle>,
    click: Option<Click>,
    menu: Option<Menu>,
    drag: Option<Drag>,
}

impl ListRow {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>, symbol: Symbol) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            symbol,
            detail: None,
            spoken_detail: None,
            nested: false,
            quiet: false,
            selected: false,
            outlined: false,
            disabled: false,
            expanded: None,
            editor: None,
            focus: None,
            click: None,
            menu: None,
            drag: None,
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Gives the detail a spoken form after the mark's name.
    pub fn spoken_detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.spoken_detail = Some(detail.into());
        self
    }

    pub fn nested(mut self, nested: bool) -> Self {
        self.nested = nested;
        self
    }

    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Shows the border while a menu is open or the row is being dragged.
    pub fn outlined(mut self, outlined: bool) -> Self {
        self.outlined = outlined;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Reports whether the details that this row opens are visible below it.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// Replaces the title and trailing detail with the caller's rename field.
    pub fn editor(mut self, editor: impl IntoElement) -> Self {
        self.editor = Some(editor.into_any_element());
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

    /// The point is absent for keyboard requests (Menu or Shift-F10).
    pub fn on_context_menu(
        mut self,
        menu: impl Fn(Option<Point<Pixels>>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(menu));
        self
    }

    pub fn on_drag<T: 'static, V: Render + 'static>(
        mut self,
        value: T,
        preview: impl Fn(&T, Point<Pixels>, &mut Window, &mut App) -> Entity<V> + 'static,
    ) -> Self {
        self.drag = Some(Box::new(move |row| row.on_drag(value, preview)));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &colours(cx);
        let left = if self.nested { 25. } else { 8. };
        let icon = matches!(self.symbol, Symbol::Icon(..));
        let symbol = if self.disabled {
            self.symbol.clone().disabled().draw(c.text_faint)
        } else {
            self.symbol.clone().draw(c.text)
        };
        if let Some(editor) = self.editor.filter(|_| !self.disabled) {
            return row_shape(div(), left)
                .id(self.id)
                .flex()
                .items_center()
                .bg(c.background)
                .border_1()
                .border_color(c.text)
                .child(symbol)
                .child(div().min_w_0().flex_1().ml(px(7.)).child(editor))
                .into_any_element();
        }
        let title_colour = if self.disabled {
            c.text_faint
        } else if self.quiet {
            c.text_quiet
        } else {
            c.text
        };
        let control = list_button(
            self.id,
            self.title.clone(),
            c,
            left,
            self.selected,
            self.disabled,
        )
        .aria_description(description(
            self.symbol.name(),
            self.spoken_detail.as_ref().or(self.detail.as_ref()),
        ))
        .when(icon, |row| row.pr(px(10.)))
        .when(self.outlined && !self.disabled, |row| {
            row.border_color(c.text_faint)
        })
        .when_some(self.focus, |row, focus| row.track_focus(&focus))
        .when_some(self.expanded, |row, expanded| row.aria_expanded(expanded))
        .child(symbol)
        .children(row_text(
            TextStyle::Text13,
            self.title,
            title_colour,
            self.detail,
            c,
            icon,
        ))
        .when_some(self.menu.filter(|_| !self.disabled), context_menu)
        .when_some(self.drag.filter(|_| !self.disabled), |row, drag| drag(row));
        on_click(control, self.click).into_any_element()
    }
}

fn row_shape<E: Styled>(element: E, left: f32) -> E {
    element
        .w_full()
        .min_w_0()
        .h(px(28.))
        .flex_none()
        .overflow_hidden()
        .rounded(px(6.))
        .pl(px(left - 1.))
        .pr(px(7.))
}

pub(crate) fn list_button(
    id: ElementId,
    label: SharedString,
    c: &Colours,
    left: f32,
    selected: bool,
    disabled: bool,
) -> base::Button {
    row_shape(row_button(id, label, c, disabled), left)
        .aria_selected(selected)
        .when(selected, |row| row.bg(c.selected))
        .when(!disabled, |row| row.cursor_pointer())
        .when(!selected && !disabled, |row| {
            row.hover(|style| style.bg(c.raised))
        })
}

pub(crate) fn row_button(
    id: ElementId,
    label: SharedString,
    c: &Colours,
    disabled: bool,
) -> base::Button {
    base::Button::new(id)
        .justify_start()
        .min_w_0()
        .accessibility_label(label)
        .disabled(disabled)
        .border_1()
        .border_color(c.text.opacity(0.))
        .when(!disabled, |row| focus_border(row, c.text))
}

pub(crate) fn detail_line(detail: SharedString, c: &Colours) -> Div {
    TextStyle::Text12.line(detail, c.text_faint).top(px(-0.5))
}

pub(crate) fn row_text(
    style: TextStyle,
    title: SharedString,
    colour: Rgba,
    detail: Option<SharedString>,
    c: &Colours,
    icon_row: bool,
) -> Vec<impl IntoElement> {
    let mut content = vec![
        style
            .line(title, colour)
            .id("title")
            .test_support()
            .min_w_0()
            .flex_1()
            .ml(px(7.)),
    ];
    if let Some(detail) = detail {
        content.push(
            detail_line(detail, c)
                .id("detail")
                .test_support()
                .when(icon_row, |line| line.top(px(0.5)))
                .flex_none()
                .max_w(relative(0.5))
                .ml(px(6.)),
        );
    }
    content
}

pub(crate) fn description(symbol: &str, detail: Option<&SharedString>) -> SharedString {
    match detail {
        Some(detail) => format!("{symbol}, {detail}").into(),
        None => symbol.to_owned().into(),
    }
}

pub(crate) fn context_menu<E: InteractiveElement>(element: E, menu: Menu) -> E {
    let pointer = menu.clone();
    element
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            pointer(Some(event.position), window, cx);
            cx.stop_propagation();
        })
        .on_key_down(move |event, window, cx| {
            let key = &event.keystroke;
            if key.key == "menu" || (key.modifiers.shift && key.key == "f10") {
                menu(None, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        })
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{drag::DragLabel, icon_button::IconButton, look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Role, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct Rows {
        events: Rc<RefCell<Vec<&'static str>>>,
        focus: Option<FocusHandle>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let focus = self.focus.get_or_insert_with(|| cx.focus_handle());
            let click = self.events.clone();
            let menu = self.events.clone();
            let drag = self.events.clone();
            div()
                .id("rows")
                .tab_group()
                .px(px(6.))
                .child(
                    ListRow::new(
                        "top",
                        "Add PDF invoices",
                        Symbol::mark(State::NeedsYou, "Needs you"),
                    )
                    .detail("2 min")
                    .on_click(|_, _, _| {}),
                )
                .child(
                    ListRow::new(
                        "row",
                        "Translate the checkout page into German and Polish",
                        Symbol::mark(State::Working, "Working"),
                    )
                    .nested(true)
                    .detail("VPS")
                    .selected(true)
                    .track_focus(focus)
                    .on_click(move |_, _, _| click.borrow_mut().push("choose"))
                    .on_context_menu(move |position, _, _| {
                        menu.borrow_mut().push(if position.is_some() {
                            "mouse menu"
                        } else {
                            "key menu"
                        })
                    })
                    .on_drag(
                        "Translate the checkout page",
                        move |title, offset, _, cx| {
                            drag.borrow_mut().push("drag");
                            cx.new(|_| {
                                DragLabel::new(
                                    *title,
                                    Symbol::mark(State::Working, "Working"),
                                    offset,
                                )
                            })
                        },
                    ),
                )
                .child(
                    ListRow::new(
                        "disabled",
                        "Clean up old styles",
                        Symbol::icon(Icon::Terminal, "Local shell"),
                    )
                    .disabled(true)
                    .on_click(|_, _, _| panic!("disabled")),
                )
                .child(
                    ListRow::new(
                        "rename",
                        "Dark colours for emails",
                        Symbol::mark(State::Quiet, "Quiet"),
                    )
                    .nested(true)
                    .editor(IconButton::new("editor", "Rename field", Icon::Edit))
                    .on_click(|_, _, _| panic!("editing")),
                )
        }
    }

    #[test]
    fn disabling_a_list_row_keeps_its_normal_fill() {
        let colours = Colours::new(Theme::Dark);
        for selected in [false, true] {
            let mut active = list_button(
                "active".into(),
                "Active".into(),
                &colours,
                8.,
                selected,
                false,
            );
            let mut disabled = list_button(
                "disabled".into(),
                "Disabled".into(),
                &colours,
                8.,
                selected,
                true,
            );
            assert_eq!(disabled.style().background, active.style().background);
        }
    }

    #[test]
    fn list_rows_keep_the_drawn_insets_and_route_selection_and_menus() {
        let entity = Rc::new(RefCell::new(None));
        let mut hidden = Hidden::layout(Theme::Dark, 264., 120., |_, cx| {
            let rows = cx.new(|_| Rows::default());
            *entity.borrow_mut() = Some(rows.clone());
            rows.into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let row = window.find("row");
            assert_eq!(row.role(), Some(Role::Button));
            assert_eq!(
                row.label(),
                Some("Translate the checkout page into German and Polish")
            );
            assert_eq!(row.bounds().size, size(px(252.), px(28.)));
            assert_eq!(window.find_by_label("Needs you").bounds().origin.x, px(14.));
            assert_eq!(window.find_by_label("Working").bounds().origin.x, px(31.));
            assert_eq!(
                window.find_by_label("Rename field").bounds().origin.x,
                px(52.)
            );
            assert!(
                window
                    .try_find_by_label("Dark colours for emails")
                    .is_none()
            );
            assert_eq!(window.find("disabled").description(), Some("Local shell"));
            let row = window.within("row");
            let title = row.find("title").bounds();
            let detail = row.find("detail").bounds();
            assert_eq!(title.left(), px(52.));
            assert!((detail.left() - px(228.)).abs() <= px(1.));
            assert!(title.right() < detail.left());

            window.click("row", cx);
            window.right_click("row", cx);
            let (focus, events) = {
                let entity = entity.borrow();
                let rows = entity.as_ref().unwrap().read(cx);
                (rows.focus.clone().unwrap(), rows.events.clone())
            };
            focus.focus(window, cx);
            window.press("enter", cx);
            window.press("space", cx);
            window.press("shift-f10", cx);
            window.click("disabled", cx);
            window.drag(point(px(35.), px(42.)), point(px(180.), px(74.)), cx);
            assert_eq!(
                &*events.borrow(),
                &[
                    "choose",
                    "mouse menu",
                    "choose",
                    "choose",
                    "key menu",
                    "drag"
                ]
            );
        });
    }
}
