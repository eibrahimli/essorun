//! The form of a new job, or of one that is edited. Its content is not built yet.

use super::{Caption, Page};
use essorun_blocks::{
    list_row::Symbol,
    look::{Icon, TextStyle, colours},
};
use essorun_desktop::{
    memory::JobDraftKey,
    state::{AppState, Change},
};
use gpui_kit::{
    App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render,
    Role, StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _, Window, div, px,
};

pub struct JobFormPage {
    state: Entity<AppState>,
    key: JobDraftKey,
    focus: FocusHandle,
    _updates: Subscription,
}

impl Page for JobFormPage {
    type Key = JobDraftKey;

    fn new(
        state: Entity<AppState>,
        key: JobDraftKey,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let updates = cx.subscribe(&state, |page, _, change, cx| {
            let mine = matches!(change, Change::JobDraft(key) if *key == page.key);
            if mine || matches!(change, Change::Catalogue | Change::Settings(..)) {
                cx.notify();
            }
        });
        Self {
            state,
            key,
            focus: cx.focus_handle().tab_stop(true),
            _updates: updates,
        }
    }

    fn caption(key: &JobDraftKey, state: &AppState) -> Caption {
        let title = match key {
            JobDraftKey::New(_) => "New job".into(),
            JobDraftKey::Edit(job) => {
                let began = || state.job_draft(key)?.began.as_ref();
                let job = state.job(job).map(|job| &job.info.job).or_else(began);
                job.map_or_else(|| "Edit job".into(), |job| format!("Edit “{}”", job.name))
            }
        };
        Caption {
            symbol: Symbol::icon(Icon::Clock, title.clone()),
            title,
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for JobFormPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colours(cx);
        let title = Self::caption(&self.key, self.state.read(cx)).title;
        div()
            .id("job-form-page")
            .role(Role::Group)
            .aria_label(title.clone())
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p(px(24.))
            .child(TextStyle::Text12Strong.line(title, c.text))
    }
}
