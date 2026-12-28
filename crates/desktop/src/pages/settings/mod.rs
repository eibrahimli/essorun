//! The Look page in Settings.

use super::{Caption, Page};
use essorun_blocks::{
    list_row::Symbol,
    look::{Icon, TextStyle, colours, text::Spacing},
    look_card::{LookCard, look_group},
    settings_row::SettingsRow,
};
use essorun_desktop::{
    memory::Look,
    state::{AppState, Change},
};
use gpui_kit::{
    App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    Role, ScrollHandle, StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _,
    Window, base, div, px,
};

use std::rc::Rc;

pub struct SettingsPage {
    state: Entity<AppState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _updates: Subscription,
}

impl Page for SettingsPage {
    type Key = ();

    fn new(state: Entity<AppState>, _: (), _: &mut Window, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |_, _, change, cx| {
            if matches!(change, Change::Layout) {
                cx.notify();
            }
        });
        Self {
            state,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            _updates: updates,
        }
    }

    fn caption(_: &(), _: &AppState) -> Caption {
        Caption {
            title: "Settings".into(),
            symbol: Symbol::icon(Icon::Gear, "Settings"),
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let selected = self.state.read(cx).memory().look;
        let nav = div()
            .id("settings-navigation")
            .role(Role::Group)
            .aria_label("Settings pages")
            .w(px(201.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .border_r_1()
            .border_color(c.line)
            .px(px(8.))
            .pt(px(14.))
            .children(
                [
                    ("machines", "Machines", Icon::Server),
                    ("devices", "Devices", Icon::Phone),
                    ("recovery-key", "Recovery key", Icon::Key),
                    ("notifications", "Notifications", Icon::Bell),
                ]
                .map(|(id, name, icon)| SettingsRow::new(id, name, icon).disabled(true)),
            )
            .child(
                SettingsRow::new("look-navigation", "Look", Icon::Contrast)
                    .selected(true)
                    .track_focus(&self.focus)
                    .on_click(|_, _, _| {}),
            );
        let cards = look_group("look-cards", "Appearance").flex_wrap().children(
            [
                ("look-dark", "Dark", Look::Dark),
                ("look-light", "Light", Look::Light),
                ("look-system", "Same as Mac", Look::System),
            ]
            .map(|(id, name, look)| {
                let state = self.state.clone();
                LookCard::new(id, name, look.into())
                    .selected(selected == look)
                    .on_change(move |_, _, cx| {
                        state.update(cx, |state, cx| state.set_look(look, cx))
                    })
            }),
        );
        let viewport = div()
            .id("settings-page")
            .role(Role::Group)
            .aria_label("Settings")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .min_h_full()
                    .child(nav)
                    .child(
                        div()
                            .flex_auto()
                            .flex_basis(px(280.))
                            .min_w_0()
                            .pl(px(35.))
                            .pr(px(24.))
                            .pt(px(28.))
                            .pb(px(24.))
                            .child(
                                div()
                                    .id("look-content")
                                    .role(Role::Group)
                                    .aria_label("Look")
                                    .test_support()
                                    .max_w(px(700.))
                                    .child(TextStyle::Title20.line("Look", c.text))
                                    .child(
                                        TextStyle::Text13.line("On this Mac.", c.text_quiet).mt(px(3.)),
                                    )
                                    .child(div().mt(px(18.)).h(px(1.)).bg(c.line))
                                    .child(div().mt(px(23.)).child(cards))
                                    .child(
                                        TextStyle::Text13.paragraph(
                                            "Essorun changes together with your Mac, for example in the evening.",
                                            c.text_quiet,
                                            Spacing::Normal,
                                        )
                                        .mt(px(25.)),
                                    ),
                            ),
                    ),
            );
        base::Scrollbar::bind_scroll_parent(
            viewport,
            Rc::new(self.scroll.clone()),
            base::ScrollbarAxis::Vertical,
        )
    }
}

#[cfg(all(test, feature = "example"))]
mod tests;
