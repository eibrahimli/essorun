//! The page with all jobs and the details of one. Its content is not built yet.

use super::{Caption, Page};
use essorun_blocks::{
    list_row::Symbol,
    look::{Icon, TextStyle, colours},
};
use essorun_desktop::state::{AppState, Change};
use gpui_kit::{
    App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    Role, StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _, Window, div, px,
};

pub struct JobsPage {
    focus: FocusHandle,
    _updates: Subscription,
}

impl Page for JobsPage {
    type Key = ();

    fn new(state: Entity<AppState>, _: (), _: &mut Window, cx: &mut Context<Self>) -> Self {
        let updates = cx.subscribe(&state, |_, _, change, cx| {
            if matches!(
                change,
                Change::Catalogue | Change::Jobs | Change::Operation(_) | Change::Time
            ) {
                cx.notify();
            }
        });
        Self {
            focus: cx.focus_handle().tab_stop(true),
            _updates: updates,
        }
    }

    fn caption(_: &(), _: &AppState) -> Caption {
        Caption {
            title: "Jobs".into(),
            symbol: Symbol::icon(Icon::Clock, "Jobs"),
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for JobsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        div()
            .id("jobs-page")
            .role(Role::Group)
            .aria_label("Jobs")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p(px(24.))
            .child(TextStyle::Text12Strong.line("Jobs", c.text))
    }
}
