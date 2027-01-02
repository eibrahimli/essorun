//! The shared shape of the pages inside a part.

mod changed_files;
mod conversation;
mod jobs;
mod new_job;
mod new_session;
mod project;
mod settings;

use essorun_blocks::{list_row::Symbol, look::Icon, status::State};
use essorun_core::api::SessionState;
use essorun_desktop::{
    memory::JobDraftKey,
    state::{AppState, Machine},
    tabs::Tab,
};
use gpui_kit::{AnyView, App, AppContext as _, Context, Entity, FocusHandle, Render, Window};

pub struct Caption {
    pub title: String,
    pub symbol: Symbol,
}

pub trait Page: Render + Sized + 'static {
    type Key;

    fn new(
        state: Entity<AppState>,
        key: Self::Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self;
    fn caption(key: &Self::Key, state: &AppState) -> Caption;
    fn focus(&self, cx: &App) -> FocusHandle;
}

pub struct PageView {
    pub view: AnyView,
    pub focus: FocusHandle,
}

impl PageView {
    fn new<P: Page>(
        state: Entity<AppState>,
        key: P::Key,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let entity = cx.new(|cx| P::new(state, key, window, cx));
        Self {
            focus: entity.read(cx).focus(cx),
            view: entity.into(),
        }
    }

    pub fn from_tab(state: Entity<AppState>, tab: &Tab, window: &mut Window, cx: &mut App) -> Self {
        match tab {
            Tab::ChangedFiles(key) => {
                Self::new::<changed_files::ChangedFiles>(state, key.clone(), window, cx)
            }
            Tab::Session(key) => {
                Self::new::<conversation::ConversationPage>(state, key.clone(), window, cx)
            }
            Tab::NewSession(id) => {
                Self::new::<new_session::NewSessionPage>(state, id.clone(), window, cx)
            }
            Tab::Project(name) => {
                Self::new::<project::ProjectPage>(state, name.clone(), window, cx)
            }
            Tab::Jobs => Self::new::<jobs::JobsPage>(state, (), window, cx),
            Tab::NewJob(id) => {
                let key = JobDraftKey::New(id.clone());
                Self::new::<new_job::JobFormPage>(state, key, window, cx)
            }
            Tab::EditJob(key) => {
                let key = JobDraftKey::Edit(key.clone());
                Self::new::<new_job::JobFormPage>(state, key, window, cx)
            }
            Tab::Look => Self::new::<settings::SettingsPage>(state, (), window, cx),
        }
    }
}

pub fn caption(tab: &Tab, state: &AppState) -> Caption {
    match tab {
        Tab::ChangedFiles(key) => changed_files::ChangedFiles::caption(key, state),
        Tab::Session(key) => conversation::ConversationPage::caption(key, state),
        Tab::NewSession(id) => new_session::NewSessionPage::caption(id, state),
        Tab::Project(name) => project::ProjectPage::caption(name, state),
        Tab::Jobs => jobs::JobsPage::caption(&(), state),
        Tab::NewJob(id) => new_job::JobFormPage::caption(&JobDraftKey::New(id.clone()), state),
        Tab::EditJob(key) => new_job::JobFormPage::caption(&JobDraftKey::Edit(key.clone()), state),
        Tab::Look => settings::SettingsPage::caption(&(), state),
    }
}

pub fn machine_icon(machine: Option<&Machine>) -> Icon {
    if machine.is_some_and(Machine::is_mac) {
        Icon::Laptop
    } else {
        Icon::Server
    }
}

pub fn mark(state: SessionState) -> Symbol {
    let (state, name) = match state {
        SessionState::Working => (State::Working, "Working"),
        SessionState::Preparing => (State::Quiet, "Preparing"),
        SessionState::Waiting => (State::Quiet, "Waiting"),
        SessionState::NeedsYou => (State::NeedsYou, "Needs you"),
        SessionState::Interrupted => (State::NeedsYou, "Interrupted"),
        SessionState::Failed => (State::Failed, "Failed"),
        SessionState::Ready => (State::Quiet, "Ready"),
    };
    Symbol::mark(state, name)
}
