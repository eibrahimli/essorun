//! A session review stays attached to its own session even if its tab moves.
mod comment;
mod model;
mod view;

use super::{Caption, Page};
use essorun_blocks::{list_row::Symbol, look::Icon, menu::MenuState};
use essorun_core::api::{FileDiff, Reply, SessionState};
use essorun_desktop::{
    daemon::{Failure, Key},
    memory::DraftKey,
    state::{AppState, Change},
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, ListAlignment, ListOffset,
    ListState, Pixels, ScrollHandle, Subscription, Task, Window, px,
};
use model::{Line, Scope, Scopes};
use std::collections::BTreeMap;

pub struct ChangedFiles {
    state: Entity<AppState>,
    key: Key,
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    files: Vec<FileDiff>,
    scopes: Scopes,
    scope: Scope,
    visible: Vec<usize>,
    selected: Option<usize>,
    show_files: bool,
    rows: Vec<Line>,
    files_scroll: ScrollHandle,
    code: ListState,
    positions: BTreeMap<String, ListOffset>,
    menu: Entity<MenuState>,
    comment: Option<comment::Comment>,
    failure: Option<Failure>,
    loading: Option<Task<()>>,
    again: bool,
    revision: Option<(SessionState, Option<u32>, u64)>,
    _menu: Subscription,
    _updates: Subscription,
}

impl Page for ChangedFiles {
    type Key = Key;

    fn new(state: Entity<AppState>, key: Key, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let menu = cx.new(|cx| MenuState::new(cx));
        let updates = cx.subscribe_in(&state, window, |page, _, change, window, cx| {
            match change {
                Change::Draft(DraftKey::Comment(key, _)) if *key == page.key => {
                    page.sync_comment(window, cx)
                }
                Change::History(key, _) if *key == page.key => {
                    // Do not run Git on each piece of streaming output.
                    if page
                        .revision
                        .is_some_and(|(state, _, _)| state == SessionState::Working)
                    {
                        return;
                    }
                    page.update_scopes(cx);
                }
                Change::Session(key) if *key == page.key => page.refresh_if_needed(cx),
                Change::Catalogue => page.refresh_if_needed(cx),
                _ => return,
            }
            cx.notify();
        });
        let mut page = Self {
            state,
            key,
            focus: cx.focus_handle().tab_stop(true),
            bounds: Bounds::default(),
            files: Vec::new(),
            scopes: Scopes::default(),
            scope: Scope::All,
            visible: Vec::new(),
            selected: None,
            show_files: true,
            rows: Vec::new(),
            files_scroll: ScrollHandle::new(),
            code: ListState::new(0, ListAlignment::Top, px(160.)),
            positions: BTreeMap::new(),
            _menu: cx.observe(&menu, |_, _, cx| cx.notify()),
            menu,
            comment: None,
            failure: None,
            loading: None,
            again: false,
            revision: None,
            _updates: updates,
        };
        page.restore_comment(window, cx);
        page.refresh(cx);
        page
    }

    fn caption(_: &Key, _: &AppState) -> Caption {
        Caption {
            title: "Changed files".into(),
            symbol: Symbol::icon(Icon::Files, "Changed files"),
        }
    }

    fn focus(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChangedFiles {
    fn revision(&self, cx: &App) -> Option<(SessionState, Option<u32>, u64)> {
        let state = self.state.read(cx);
        if !state.machine(&self.key.machine)?.connected {
            return None;
        }
        let row = &state.session(&self.key)?.session;
        let info = &row.info;
        Some((
            info.state,
            row.changed_files,
            if info.state == SessionState::Working {
                0
            } else {
                info.newest
            },
        ))
    }

    fn refresh_if_needed(&mut self, cx: &mut Context<Self>) {
        let revision = self.revision(cx);
        if revision.is_none() {
            // Keep the last snapshot and the draft while disconnected.
            self.revision = None;
            self.loading = None;
            self.again = false;
            self.update_scopes(cx);
        } else if self.revision != revision {
            self.refresh(cx);
        } else if self
            .state
            .read(cx)
            .conversation(&self.key)
            .is_some_and(|view| view.failure.is_some())
        {
            self.update_scopes(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.revision = self.revision(cx);
        if self.loading.is_some() {
            self.again = true;
            return;
        }
        let task = self.state.update(cx, |state, cx| {
            state.read_history(self.key.clone(), cx);
            state.changed_files(&self.key, cx)
        });
        self.loading = Some(cx.spawn(async move |page, cx| {
            let result = task.await.and_then(|reply| match reply {
                Reply::ChangedFiles(files) => Ok(files),
                _ => Err(Failure::UnexpectedReply),
            });
            let _ = page.update(cx, |page, cx| {
                page.loading = None;
                if std::mem::take(&mut page.again) {
                    page.refresh(cx);
                    return;
                }
                let files = match result {
                    Ok(files) => files,
                    Err(error) => {
                        // A failed read says nothing about the previous snapshot.
                        page.failure = Some(error);
                        cx.notify();
                        return;
                    }
                };
                let mut wanted = page.file().map(|file| file.path.clone());
                if wanted.is_none() {
                    wanted = page.comment.as_ref().map(|c| c.line.path.clone());
                }
                page.remember_position();
                page.selected = None;
                page.files = files;
                page.failure = None;
                page.update_scopes(cx);
                if let Some(path) = wanted
                    && let Some(&id) = page.visible.iter().find(|&&id| page.files[id].path == path)
                {
                    page.select(Some(id));
                }
                page.relocate_comment(cx);
                page.reveal_comment();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn update_scopes(&mut self, cx: &App) {
        let state = self.state.read(cx);
        self.scopes = match (state.session(&self.key), state.conversation(&self.key)) {
            (Some(row), Some(view))
                if self.revision.is_some()
                    && view.failure.is_none()
                    && row.session.info.state != SessionState::Working =>
            {
                let info = &row.session.info;
                Scopes::from_history(&view.history, &info.workspace, info.newest)
            }
            _ => Scopes::default(),
        };
        self.filter(self.scope);
    }

    fn filter(&mut self, scope: Scope) {
        self.scope = if self.scopes.available(&self.files) {
            scope
        } else {
            Scope::All
        };
        self.visible = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(id, file)| self.scopes.includes(self.scope, &file.path).then_some(id))
            .collect();
        let id = self
            .selected
            .filter(|i| self.visible.contains(i))
            .or_else(|| self.visible.first().copied());
        self.select(id);
    }

    fn file(&self) -> Option<&FileDiff> {
        self.files.get(self.selected?)
    }

    fn remember_position(&mut self) {
        if let Some(file) = self.file() {
            self.positions
                .insert(file.path.clone(), self.code.logical_scroll_top());
        }
    }

    fn select(&mut self, id: Option<usize>) {
        if let Some(index) = self.visible.iter().position(|&i| Some(i) == id) {
            self.files_scroll.scroll_to_item(index);
        }
        if self.selected == id {
            return;
        }
        self.remember_position();
        self.selected = id;
        self.rows = self
            .file()
            .and_then(|f| f.patch.as_deref())
            .map(model::lines)
            .unwrap_or_default();
        self.code
            .reset_with_uniform_height(self.rows.len(), px(20.));
        let offset = self
            .file()
            .and_then(|file| self.positions.get(&file.path))
            .copied()
            .filter(|pos| pos.item_ix < self.rows.len())
            .unwrap_or_default();
        self.code.scroll_to(offset);
    }
}

#[cfg(all(test, feature = "example"))]
mod tests;
