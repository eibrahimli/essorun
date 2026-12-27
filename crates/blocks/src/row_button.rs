//! Plain buttons and values for a compact row of controls.

use crate::{
    button::{Click, on_click},
    choice::{control_icon, menu_trigger, tight_icon},
    look::{Icon, TextStyle, TextTooltip, colours, focus_ring},
};
use gpui::{
    App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Role,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, base,
    prelude::FluentBuilder as _, px,
};

/// A short label with an optional icon, second label, or menu.
#[derive(IntoElement)]
pub struct RowButton {
    id: ElementId,
    label: SharedString,
    detail: Option<SharedString>,
    icon: Option<Icon>,
    icon_only: bool,
    prioritise_detail: bool,
    strong: bool,
    open: Option<bool>,
    disabled: bool,
    click: Option<Click>,
}

impl RowButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: None,
            icon: None,
            icon_only: false,
            prioritise_detail: false,
            strong: false,
            open: None,
            disabled: false,
            click: None,
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// With an icon, show only the icon and keep the full name for hover and speech.
    pub fn icon_only(mut self, icon_only: bool) -> Self {
        self.icon_only = icon_only;
        self
    }

    /// Give the detail room before the label when space is tight.
    pub fn prioritise_detail(mut self, prioritise: bool) -> Self {
        self.prioritise_detail = prioritise;
        self
    }

    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// Shows a menu arrow and reports whether the caller's menu is open.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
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

impl RenderOnce for RowButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = colours(cx);
        let style = if self.strong {
            TextStyle::Text12Strong
        } else {
            TextStyle::Text12
        };
        let (text, quiet) = if self.disabled {
            (c.text_faint, c.text_faint)
        } else {
            (c.text, c.text_quiet)
        };
        let name = self.detail.as_ref().map_or_else(
            || self.label.clone(),
            |detail| format!("{}, {detail}", self.label).into(),
        );
        let icon_only = self.icon_only && self.icon.is_some();
        let prioritise_detail = self.prioritise_detail && self.detail.is_some();
        let passive = self.click.is_none() && self.open.is_none() && !self.disabled;
        let focus = (!passive).then(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let button = base::Button::new(self.id)
            .when_some(focus.as_ref(), |b, focus| b.track_focus(focus))
            .accessibility_label(name.clone())
            .disabled(self.disabled)
            .when(passive, |b| b.role(Role::Label).focusable(false))
            .h(px(24.))
            .min_w_0()
            .max_w_full()
            .gap(px(6.))
            .rounded(px(6.))
            .when(icon_only, |b| {
                // A wider place for the mouse that moves nothing beside it.
                b.flex_none()
                    .px(px(6.))
                    .mx(px(-6.))
                    .tooltip(move |_, cx| TextTooltip::view(name.clone(), cx))
            })
            .when_some(focus.filter(|_| !self.disabled), |b, focus| {
                b.relative()
                    .cursor_pointer()
                    .hover(move |style| style.bg(c.selected))
                    .child(focus_ring(px(6.), px(3.), c.text, &focus))
            })
            .when_some(self.icon, |b, icon| {
                b.child(control_icon(icon, if self.strong { text } else { quiet }))
            })
            .when(!icon_only, |b| {
                b.child(
                    style
                        .line(self.label, text)
                        .id("row-label")
                        .test_support()
                        .when(prioritise_detail, |label| {
                            label.flex_1().min_w(style.size())
                        }),
                )
            })
            .when_some(self.detail.filter(|_| !icon_only), |b, detail| {
                b.child(
                    TextStyle::Text12
                        .line(detail, quiet)
                        .id("row-detail")
                        .test_support(),
                )
            })
            .when_some(self.open, |b, open| {
                menu_trigger(b, open).when(!icon_only, |b| {
                    b.child(tight_icon(Icon::Down, 11., 5.5, quiet))
                })
            });
        on_click(button, self.click)
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use crate::{look::Theme, testing::Hidden};
    use gpui::{
        AppContext as _, Context, Render, div,
        test::{TestQueryExt as _, TestWindowExt as _},
    };
    use std::time::Duration;

    struct Row(bool);

    impl Render for Row {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let toggle = cx.listener(|state, _: &ClickEvent, _, cx| {
                state.0 = !state.0;
                cx.notify();
            });
            div()
                .id("row")
                .tab_group()
                .flex()
                .gap(px(18.))
                .child(RowButton::new("vps", "VPS").icon(Icon::Server))
                .child(
                    RowButton::new("model", "GPT-6.3-Astra")
                        .detail("High")
                        .open(self.0)
                        .on_click(toggle),
                )
        }
    }

    #[test]
    fn row_reads_both_labels_and_tabs_past_a_passive_value() {
        let mut hidden = Hidden::layout(Theme::Dark, 220., 40., |_, cx| {
            cx.new(|_| Row(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let place = window.find_by_label("VPS");
            let model = window.find_by_label("GPT-6.3-Astra, High");
            assert_eq!(place.role(), Some(Role::Label));
            assert_eq!(model.role(), Some(Role::Button));
            assert_eq!(model.expanded(), Some(false));
            assert_eq!(model.bounds().left() - place.bounds().right(), px(18.));
            assert_eq!(model.bounds().size.height, px(24.));
            assert!((place.bounds().size.width - px(37.33)).abs() <= px(1.));
            assert!((model.bounds().size.width - px(120.5)).abs() <= px(1.));
            window.press("tab", cx);
            assert_eq!(window.find("model").focused(), Some(true));
            window.press("space", cx);
            assert_eq!(window.find("model").expanded(), Some(true));
            window.click("model", cx);
            assert_eq!(window.find("model").expanded(), Some(false));
        });
    }
    #[test]
    fn the_keyboard_outline_leaves_room_for_the_label_and_arrow() {
        let mut hidden = Hidden::layout(Theme::Dark, 220., 40., |_, cx| {
            cx.new(|_| Row(false)).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let bounds = window.find("model").bounds();
            window.press("tab", cx);
            let button = window.find("model");
            assert_eq!(button.focused(), Some(true));
            assert_eq!(button.bounds(), bounds);
            let scale = window.scale_factor();
            let outline = bounds.dilate(px(3.)).scale(scale);
            assert!(window.painted_quads().iter().any(|quad| {
                quad.bounds == outline
                    && quad.border_color == colours(cx).text.into()
                    && quad.border_widths.top == px(1.).scale(scale)
            }));
        });
    }

    struct CompactRow;

    impl Render for CompactRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .gap(px(18.))
                .child(
                    RowButton::new("locked", "Workspace access")
                        .icon(Icon::Lock)
                        .open(false)
                        .icon_only(true)
                        .disabled(true)
                        .on_click(|_, _, _| panic!("disabled")),
                )
                .child(RowButton::new("model", "Model").open(false).icon_only(true))
        }
    }

    #[test]
    fn the_icon_keeps_its_name_and_shows_it_on_hover_even_when_disabled() {
        let mut hidden = Hidden::layout(Theme::Dark, 220., 80., |_, cx| {
            cx.new(|_| CompactRow).into()
        });
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let lock = window.find_by_label("Workspace access");
            assert_eq!(lock.role(), Some(Role::Button));
            assert_eq!(lock.disabled(), Some(true));
            assert_eq!(lock.expanded(), Some(false));
            assert!(window.within("locked").try_find("row-label").is_none());
            assert!(window.within("model").find("row-label").bounds().size.width > px(20.));
            window.click("locked", cx);
            window.hover("locked", cx);
        });
        hidden
            .cx
            .background_executor()
            .advance_clock(Duration::from_secs(1));
        hidden.update(|window, cx| {
            window.render_frame(cx);
            let tooltip = window.find("text-tooltip");
            assert_eq!(tooltip.role(), Some(Role::Tooltip));
            assert_eq!(tooltip.label(), Some("Workspace access"));
        });
    }
}
