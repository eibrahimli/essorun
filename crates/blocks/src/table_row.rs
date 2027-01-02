//! A row with aligned columns and actions that appear on hover or focus.

use crate::{
    button::{Click, on_click},
    list_row::row_button,
    look::{Colours, TextStyle, colours},
};
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, HoverListenerMode, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Rgba, Role, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt as _, Window, base, div,
    prelude::FluentBuilder as _, px,
};
use std::cell::Cell;

/// The emphasis of the second column.
#[derive(Clone, Copy, Default)]
pub enum Tone {
    #[default]
    Quiet,
    Failed,
    Passed,
}

/// Four columns with a mark at the start and optional actions at the end.
#[derive(IntoElement)]
pub struct TableRow {
    id: ElementId,
    width: Pixels,
    cells: [SharedString; 4],
    mark: Option<AnyElement>,
    tone: Tone,
    actions: Vec<AnyElement>,
    divider: bool,
    disabled: bool,
    expanded: Option<bool>,
    click: Option<Click>,
    primary_focus: Option<FocusHandle>,
}

impl TableRow {
    /// Give every row in the table the same available width.
    pub fn new(
        id: impl Into<ElementId>,
        width: Pixels,
        cells: [impl Into<SharedString>; 4],
    ) -> Self {
        Self {
            id: id.into(),
            width,
            cells: cells.map(Into::into),
            mark: None,
            tone: Tone::Quiet,
            actions: Vec::new(),
            divider: true,
            disabled: false,
            expanded: None,
            click: None,
            primary_focus: None,
        }
    }

    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.actions = actions
            .into_iter()
            .map(IntoElement::into_any_element)
            .collect();
        self
    }

    pub fn divider(mut self, divider: bool) -> Self {
        self.divider = divider;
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

    /// Lets the caller focus the row, for example when returning from a detail pane.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.primary_focus = Some(focus.clone());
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

struct RowState {
    focus: FocusHandle,
    primary: FocusHandle,
    hovered: bool,
    by_key: Cell<bool>,
}

impl RenderOnce for TableRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| RowState {
            focus: cx.focus_handle(),
            primary: cx.focus_handle(),
            hovered: false,
            by_key: Cell::new(false),
        });
        let row_state = state.read(cx);
        let focus = row_state.focus.clone();
        let primary = self
            .primary_focus
            .unwrap_or_else(|| row_state.primary.clone());
        let keyboard = window.last_input_was_keyboard();
        let by_key = focus.contains_focused(window, cx) && (keyboard || row_state.by_key.get());
        row_state.by_key.set(by_key);
        let show_divider = self.divider && !(keyboard && primary.is_focused(window));
        let has_click = self.click.is_some();
        let has_actions = !self.actions.is_empty();
        let show_actions = has_actions && !self.disabled && (row_state.hovered || by_key);
        let active = has_click || has_actions;
        let width = f32::from(self.width);
        // Interpolate the column starts between the two drawings. Below the
        // narrower drawing, scale the columns but keep room for the mark.
        let in_between = ((width - 687.) / (1128. - 687.)).clamp(0., 1.);
        let scale = (width / 687.).clamp(0., 1.);
        let second = (160. + (400. - 160.) * in_between) * scale;
        let third = (520. + (620. - 520.) * in_between) * scale;
        let mark_width = 24.;
        let gap = 8. * scale;
        let label = self
            .cells
            .iter()
            .filter(|cell| !cell.trim().is_empty())
            .map(|cell| cell.as_ref())
            .collect::<Vec<_>>()
            .join(", ");
        let [title, a, b, time] = self.cells;
        let tint = |colour| if self.disabled { c.text_faint } else { colour };
        let emphasis = match self.tone {
            Tone::Quiet => c.text_quiet,
            Tone::Failed => c.failed,
            Tone::Passed => c.passed,
        };
        let body = div()
            .m(px(-1.))
            .h(px(32.))
            .flex_1()
            .overflow_hidden()
            .flex()
            .items_center()
            .child(
                div()
                    .id("mark-slot")
                    .test_support()
                    .w(px(mark_width))
                    .flex_none()
                    .overflow_hidden()
                    .children(self.mark),
            )
            .child(
                TextStyle::Text12Medium
                    .line(title, tint(c.text))
                    .flex_none()
                    .w(px((second - mark_width - gap).max(0.)))
                    .mr(px(gap)),
            )
            .child(
                TextStyle::Text12
                    .line(a, tint(emphasis))
                    .id("second")
                    .test_support()
                    .w(px(third - second - gap))
                    .mr(px(gap))
                    .when(!show_actions, |cell| cell.flex_none()),
            )
            .child(
                TextStyle::Text12
                    .line(b, tint(c.text_quiet))
                    .id("third")
                    .test_support()
                    .flex_1()
                    .min_w(px(if show_actions { 64. * scale } else { 0. }))
                    .mr(px(8.)),
            )
            .when(!show_actions, |row| {
                row.child(
                    TextStyle::Text12
                        .line(time, c.text_faint)
                        .id("time")
                        .test_support()
                        .max_w(gpui::relative(0.22))
                        .flex_none(),
                )
            });
        let hover = if has_actions { c.selected } else { c.raised };
        let control = row_button("row".into(), label.into(), &c, self.disabled)
            .role(if has_click { Role::Button } else { Role::Row })
            .focusable(active || self.disabled)
            .track_focus(&primary)
            .when_some(self.expanded, |row, expanded| row.aria_expanded(expanded))
            .when(has_click && !self.disabled, |row| {
                row.hover(|style| style.bg(hover)).cursor_pointer()
            })
            .flex_1()
            .h_full()
            .child(body);
        div()
            .id(self.id)
            .test_support()
            .track_focus(&focus)
            .w(self.width)
            .h(px(32.))
            .relative()
            .flex()
            .items_center()
            .when(!self.disabled && has_actions, |row| {
                row.hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(move |hovered, _, cx| {
                        state.update(cx, |state, cx| {
                            state.hovered = *hovered;
                            cx.notify();
                        });
                    })
            })
            .when(show_actions, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(-8.))
                        .right(px(-8.))
                        .top_0()
                        .h(px(31.))
                        .rounded(px(6.))
                        .bg(c.selected),
                )
            })
            .child(on_click(control, self.click))
            .when(show_actions, |row| {
                row.child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .max_w_full()
                        .min_w_0()
                        .flex_none()
                        .children(self.actions),
                )
            })
            .when(show_divider, |row| row.child(divider(c.line)))
    }
}

pub(crate) fn divider(colour: Rgba) -> impl IntoElement {
    div()
        .id("divider")
        .test_support()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .h(px(1.))
        .bg(colour)
}

pub(crate) fn page_button(
    id: ElementId,
    label: SharedString,
    c: &Colours,
    disabled: bool,
    click: Option<Click>,
    hover: Rgba,
) -> base::Button {
    let interactive = click.is_some();
    let control = row_button(id, label, c, disabled)
        .role(if interactive || disabled {
            Role::Button
        } else {
            Role::Group
        })
        .focusable(interactive || disabled)
        .when(interactive && !disabled, |row| {
            row.hover(|style| style.bg(hover)).cursor_pointer()
        });
    on_click(control, click)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{button::Button, look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, point, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::{cell::Cell, rc::Rc};

    struct Rows(Rc<Cell<usize>>);

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let press = self.0.clone();
            let cells = ["Dark colours for emails", "Codex", "VPS", "Yesterday"];
            div()
                .id("table")
                .tab_group()
                .child(
                    TableRow::new("wide", px(1128.), cells).actions([
                        Button::new("continue", "Continue")
                            .small()
                            .on_click(move |_, _, _| press.set(press.get() + 1)),
                        Button::new("archive", "Archive").small(),
                        Button::new("delete", "Delete").small(),
                    ]),
                )
                .child(TableRow::new("middle", px(907.5), cells))
                .child(TableRow::new("narrow", px(687.), cells).divider(false))
                .child(Button::new("outside", "New session"))
                .child(
                    TableRow::new(
                        "compact",
                        px(687.),
                        [
                            "Dark colours",
                            "A long second column that must give way",
                            "VPS",
                            "Yesterday",
                        ],
                    )
                    .actions([
                        Button::new("compact-continue", "Continue").small(),
                        Button::new("compact-archive", "Archive").small(),
                        Button::new("compact-delete", "Delete").small(),
                    ]),
                )
                .child(TableRow::new("tiny", px(300.), cells))
        }
    }

    #[test]
    fn columns_align_and_actions_replace_time_on_hover_and_focus() {
        let pressed = Rc::new(Cell::new(0));
        let mut hidden = Hidden::layout(Theme::Dark, 1150., 240., |_, cx| {
            cx.new(|_| Rows(pressed.clone())).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            window.hover("outside", cx);
            for (id, second, third) in [
                ("wide", 400., 620.),
                ("middle", 280., 570.),
                ("narrow", 160., 520.),
            ] {
                let row = window.find(id).bounds();
                let scope = window.within(id);
                assert_eq!(
                    scope.find("second").bounds().origin.x - row.origin.x,
                    px(second)
                );
                assert_eq!(
                    scope.find("third").bounds().origin.x - row.origin.x,
                    px(third)
                );
                let time = scope.find("time").bounds();
                assert!((time.right() - row.right()).abs() <= px(1.));
                assert!((time.size.width - px(54.)).abs() <= px(1.));
            }
            assert_eq!(
                window.within("wide").find("divider").bounds().origin,
                point(px(0.), px(31.))
            );
            assert!(window.within("narrow").try_find("divider").is_none());
            assert!(window.try_find("continue").is_none());
            let name = "Dark colours for emails, Codex, VPS, Yesterday";
            assert_eq!(
                window.within("wide").find_by_label(name).role(),
                Some(Role::Row)
            );
            assert_eq!(
                window.within("middle").find_by_label(name).role(),
                Some(Role::Row)
            );

            let compact = window.within("compact");
            let second = compact.find("second").bounds().size.width;
            window.hover("compact", cx);
            let compact = window.within("compact");
            assert!(compact.find("second").bounds().size.width < second);
            assert!(compact.find("third").bounds().size.width >= px(60.));
            assert_eq!(
                window.within("tiny").find("mark-slot").bounds().size.width,
                px(24.)
            );

            window.hover("wide", cx);
            assert!(window.within("wide").try_find("time").is_none());
            let actions = window.find_by_label("Continue");
            assert_eq!(actions.role(), Some(Role::Button));
            assert_eq!(actions.bounds().size.height, px(24.));
            assert!((actions.bounds().origin.x - px(930.)).abs() <= px(2.));
            assert_eq!(actions.bounds().origin.y, px(4.));
            window.hover("outside", cx);
            assert!(window.try_find("continue").is_none());

            window.press("tab", cx);
            assert_eq!(
                window.within("wide").find_by_label(name).focused(),
                Some(true)
            );
            assert!(window.within("wide").try_find("divider").is_none());
            window.press("tab", cx);
            assert_eq!(window.find_by_label("Continue").focused(), Some(true));
            assert!(window.within("wide").try_find("divider").is_some());
            window.hover("wide", cx);
            window.hover("outside", cx);
            assert_eq!(window.find_by_label("Continue").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(pressed.get(), 1);
            assert!(window.try_find("continue").is_some());
            window.press("tab", cx);
            window.press("tab", cx);
            window.press("tab", cx);
            assert!(window.find_by_label("New session").focused().unwrap());
            assert!(window.try_find("continue").is_none());

            window.click("wide", cx);
            assert!(window.try_find("continue").is_some());
            window.click("continue", cx);
            assert_eq!(pressed.get(), 2);
            window.hover("outside", cx);
            assert!(window.try_find("continue").is_none());
            assert!(window.within("wide").try_find("time").is_some());
            assert_eq!(
                window.within("wide").find("divider").bounds().size,
                size(px(1128.), px(1.))
            );
        });
    }

    struct Plain;

    impl Render for Plain {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TableRow::new("plain", px(320.), ["Dark colours", "Codex", "VPS", "Today"])
                .on_click(|_, _, _| {})
        }
    }

    #[test]
    #[ignore = "requires Metal to check pixels"]
    fn keyboard_focus_paints_only_the_edge_of_a_clear_row() {
        let mut hidden = Hidden::open(Theme::Dark, 320., 60., |_, cx| cx.new(|_| Plain).into());
        let before = hidden.picture("table-row-before-focus");
        hidden.update(|window, cx| {
            window.press("tab", cx);
            assert!(window.within("plain").find("row").focused().unwrap());
        });
        let after = hidden.picture("table-row-after-focus");
        let scale = after.width() / 320;
        assert_ne!(
            before.get_pixel(120 * scale, 0),
            after.get_pixel(120 * scale, 0)
        );
        assert_eq!(
            before.get_pixel(120 * scale, 16 * scale),
            after.get_pixel(120 * scale, 16 * scale),
        );
    }
}
