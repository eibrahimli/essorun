//! What a user can do with one session, in the list and on the project page.

use essorun_blocks::{
    look::Icon,
    menu::{Menu, MenuRow},
};
use essorun_desktop::{
    daemon::Key,
    state::{AppState, Delivery, Operation, SessionRow},
    tabs::{Place, Tab},
};
use gpui_kit::{App, Entity};

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Continue,
    Archive,
    Restore,
    Delete,
}

impl Action {
    /// Puts a session into the archive, or brings it back.
    pub fn archive(archived: bool) -> Self {
        if archived {
            Self::Restore
        } else {
            Self::Archive
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Continue => "Continue",
            Self::Archive => "Archive",
            Self::Restore => "Bring back",
            Self::Delete => "Delete",
        }
    }

    pub fn enabled(self, row: &SessionRow, state: &AppState) -> bool {
        let archived = row.session.info.archived;
        match self {
            Self::Continue => return true,
            Self::Archive if archived => return false,
            Self::Restore if !archived => return false,
            _ => {}
        }
        let key = &row.key;
        answers(state, key)
            && [
                Operation::Archive(key.clone()),
                Operation::Restore(key.clone()),
                Operation::Delete(key.clone()),
            ]
            .into_iter()
            .all(|operation| state.operation(&operation) != Some(&Delivery::Sending))
    }

    pub fn run(self, key: &Key, state: &Entity<AppState>, cx: &mut App) {
        state.update(cx, |state, cx| {
            if !state
                .session(key)
                .is_some_and(|row| self.enabled(row, state))
            {
                return;
            }
            match self {
                Self::Continue => state.open_tab(Tab::Session(key.clone()), Place::Current, cx),
                Self::Archive => state.archive(key.clone(), cx),
                Self::Restore => state.restore(key.clone(), cx),
                Self::Delete => state.ask_delete(key.clone(), cx),
            }
        });
    }
}

/// Whether the machine of this session can do something with it now.
pub(crate) fn answers(state: &AppState, key: &Key) -> bool {
    state.session(key).is_some()
        && state
            .machine(&key.machine)
            .is_some_and(|machine| machine.connected)
}

/// Adds the rows that put a session away.
pub(crate) fn session_rows(menu: Menu, key: &Key, state: &Entity<AppState>, cx: &App) -> Menu {
    let current = state.read(cx);
    let session = current.session(key);
    let archive = Action::archive(session.is_some_and(|row| row.session.info.archived));
    let row = |id, label, icon, action: Action| {
        let state = state.clone();
        let key = key.clone();
        MenuRow::new(id, label)
            .icon(icon, 14.)
            .disabled(!session.is_some_and(|row| action.enabled(row, current)))
            .on_click(move |_, _, cx| action.run(&key, &state, cx))
    };
    menu.row(row(
        "archive-session",
        archive.label(),
        Icon::Archive,
        archive,
    ))
    .divider()
    .row(row(
        "delete-session-menu",
        "Delete…",
        Icon::Trash,
        Action::Delete,
    ))
}
