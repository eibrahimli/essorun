//! The session menu and the name being edited in the list.

use super::{List, Notice, Row};
use crate::{dialogs::session_menu, pages};
use essorun_blocks::{
    field::{Field, FieldEvent},
    icon_button::IconButton,
    list_row::Symbol,
    look::{Icon, TextStyle, VisibleText, colours},
    menu::{Menu, MenuOverlay, MenuRow},
    status::Status,
};
use essorun_core::api::RunState;
use essorun_desktop::{
    daemon::Key,
    state::{Delivery, Need, Operation},
    tabs::{Place, Tab},
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, Role,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt as _, WeakEntity, Window, div,
    point, prelude::FluentBuilder as _, px,
};

pub(super) struct Rename {
    pub row: Row,
    field: Entity<Field>,
    original: String,
    retry: bool,
    owner: WeakEntity<List>,
    _events: Subscription,
}

impl Rename {
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }

    pub fn element(&self) -> AnyElement {
        let owner = self.owner.clone();
        div()
            .child(self.field.clone())
            .on_mouse_down_out(move |event, window, cx| {
                if event.button == MouseButton::Left {
                    let _ = owner.update(cx, |list, cx| list.save_name(window, cx, false));
                }
            })
            .into_any_element()
    }
}

impl List {
    pub(super) fn open_menu(
        &mut self,
        row: &Row,
        position: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = position.or_else(|| {
            let at = self.rows.iter().position(|item| item == row)?;
            let bounds = self.scroll.bounds_for_item(at)?;
            Some(point(bounds.center().x, bounds.bottom() - px(8.)))
        });
        let Some(anchor) = anchor else { return };
        self.focus[row].focus(window, cx);
        self.menu_row = Some(row.clone());
        self.menu
            .update(cx, |menu, cx| menu.open_at(anchor, window, cx));
        cx.notify();
    }

    pub(super) fn session_menu(&self, cx: &mut Context<Self>) -> Option<MenuOverlay> {
        if !self.menu.read(cx).is_open() {
            return None;
        }
        let row = self.menu_row.as_ref()?.clone();
        let key = row.session()?.clone();
        let state = self.state.read(cx);
        let renaming = state.operation(&Operation::Rename(key.clone())) == Some(&Delivery::Sending);
        let menu = Menu::new("session-menu", "Session menu", px(184.)).row(
            MenuRow::new("rename-session", "Rename")
                .icon(Icon::Edit, 14.)
                .disabled(renaming || !session_menu::answers(state, &key))
                .on_click(cx.listener(move |list, _, window, cx| {
                    list.edit_name(row.clone(), window, cx);
                })),
        );
        Some(session_menu::session_rows(menu, &key, &self.state, cx).overlay(&self.menu))
    }

    fn edit_name(&mut self, mut row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = row.session().cloned() else {
            return;
        };
        if !self.rows.contains(&row) {
            row = Row::Session(key.clone());
            let Some(index) = self.rows.iter().position(|item| item == &row) else {
                return;
            };
            self.scroll.scroll_to_reveal_item(index);
        }
        let Some(session) = self.state.read(cx).session(&key) else {
            return;
        };
        let info = &session.session.info;
        let retry = self.rename_drafts.contains_key(&key);
        let value = self.rename_drafts.get(&key).unwrap_or(&info.title).clone();
        let symbol = pages::mark(info.state);
        let field = cx.new(|cx| {
            Field::new("session-name", "Session name", value.clone(), window, cx)
                .inline()
                .leading(move |cx| match &symbol {
                    Symbol::Mark(state, name) => {
                        Status::new("mark", name.clone(), *state).into_any_element()
                    }
                    Symbol::Icon(icon, _) => icon.draw(colours(cx).text).into_any_element(),
                })
        });
        let events = cx.subscribe_in(&field, window, |list, field, event, window, cx| {
            let Some(rename) = list.rename.as_ref().filter(|rename| rename.field == *field) else {
                return;
            };
            match event {
                FieldEvent::Change(value) if !value.trim().is_empty() => {
                    field.update(cx, |field, cx| field.set_error(None, cx));
                }
                FieldEvent::Change(_) => {}
                FieldEvent::Submit(_) | FieldEvent::Blur(_) => {
                    list.save_name(window, cx, matches!(event, FieldEvent::Submit(_)));
                }
                FieldEvent::Cancel => {
                    if let Some(key) = rename.row.session() {
                        list.rename_drafts.remove(key);
                    }
                    list.finish_edit(window, cx, true);
                }
            }
        });
        self.rename = Some(Rename {
            row,
            field: field.clone(),
            original: value,
            retry,
            owner: cx.weak_entity(),
            _events: events,
        });
        self.refresh_rows = true;
        field.update(cx, |field, cx| field.focus_and_select_all(window, cx));
        cx.notify();
    }

    fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>, restore_focus: bool) {
        let Some(rename) = &self.rename else { return };
        let current = rename.field.read(cx).value(cx);
        let value = current.trim();
        if value.is_empty() {
            rename.field.update(cx, |field, cx| {
                field.set_error(Some("Enter a name.".into()), cx)
            });
            return;
        }
        let Some(key) = rename.row.session().cloned() else {
            return;
        };
        if value == rename.original.trim() && !(rename.retry && restore_focus) {
            self.finish_edit(window, cx, restore_focus);
            return;
        }
        let value = value.to_owned();
        if self
            .state
            .read(cx)
            .session(&key)
            .is_none_or(|row| row.session.info.title != value)
        {
            self.rename_drafts.insert(key.clone(), value.clone());
            self.state
                .update(cx, |state, cx| state.rename(key, value, cx));
        } else {
            self.rename_drafts.remove(&key);
        }
        self.finish_edit(window, cx, restore_focus);
    }

    fn finish_edit(&mut self, window: &mut Window, cx: &mut Context<Self>, restore_focus: bool) {
        if let Some(rename) = self.rename.take()
            && restore_focus
            && let Some(focus) = self.focus.get(&rename.row)
        {
            focus.focus(window, cx);
        }
        self.refresh_rows = true;
        cx.notify();
    }

    pub(super) fn operation(&mut self, operation: &Operation, cx: &App) {
        let state = self.state.read(cx);
        if let Operation::Delete(key) = operation {
            if state.deleting() != Some(key) {
                self.notice = match state.operation(operation) {
                    Some(
                        Delivery::Sent
                        | Delivery::DeletedExceptAgentCopy
                        | Delivery::DeletedWithWarning(_),
                    ) => Some(Notice::Deleted(operation.clone())),
                    Some(Delivery::NotSent(_)) => Some(Notice::Failed(operation.clone())),
                    _ => self.notice.take(),
                };
            }
            return;
        }
        if !matches!(
            operation,
            Operation::Rename(_)
                | Operation::Archive(_)
                | Operation::Restore(_)
                | Operation::SeeRun(_)
        ) {
            return;
        }
        match (operation, state.operation(operation)) {
            (_, Some(Delivery::NotSent(_))) => {
                self.notice = Some(Notice::Failed(operation.clone()));
                return;
            }
            (Operation::Rename(key), Some(Delivery::Sent)) => {
                self.rename_drafts.remove(key);
            }
            _ => {}
        }
        if matches!(&self.notice, Some(Notice::Failed(old)) if old == operation) {
            self.notice = None;
        }
    }

    /// Drops names and failures that the news from the machines made old.
    pub(super) fn forget_old_actions(&mut self, cx: &App) {
        let state = self.state.read(cx);
        let session = |key: &Key| state.session(key).map(|row| &row.session.info);
        self.rename_drafts
            .retain(|key, title| session(key).is_some_and(|info| info.title != *title));
        let Some(Notice::Failed(operation)) = &self.notice else {
            return;
        };
        let done = match operation {
            Operation::Rename(key) => !self.rename_drafts.contains_key(key),
            Operation::Archive(key) => session(key).is_none_or(|info| info.archived),
            Operation::Restore(key) => session(key).is_none_or(|info| !info.archived),
            Operation::SeeRun(key) => !state.needs_you().iter().any(
                |need| matches!(need, Need::Run { machine, run, .. } if machine.id == key.machine && run.id == key.id),
            ),
            _ => false,
        };
        if done {
            self.notice = None;
        }
    }

    /// Opens the conversation of a job result, or tells why there is none.
    pub(super) fn open_run(&mut self, row: &Row, cx: &mut Context<Self>) {
        let Row::Run { key, job } = row else { return };
        let state = self.state.read(cx);
        let Some((job, run)) = state
            .machine(&key.machine)
            .and_then(|machine| machine.run(job, &key.id))
        else {
            return;
        };
        let session = run.session.clone().map(|id| Key {
            machine: key.machine.clone(),
            id,
        });
        let session = session.filter(|key| state.session(key).is_some());
        if session.is_none() {
            let end = match run.state {
                RunState::Failed => "failed",
                RunState::NeedsYou | RunState::Interrupted => "was interrupted",
                _ => "finished",
            };
            self.notice = Some(Notice::Run {
                title: format!("“{}” {end}.", job.info.job.name),
                detail: run
                    .reason
                    .clone()
                    .unwrap_or_else(|| "It has no conversation.".into()),
            });
            cx.notify();
        }
        self.state.update(cx, |state, cx| {
            if let Some(session) = session {
                state.open_tab(Tab::Session(session), Place::Current, cx);
            }
            state.mark_run_seen(key.clone(), cx);
        });
    }

    fn close_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Notice::Failed(operation)) = self.notice.take()
            && !matches!(operation, Operation::Delete(_))
        {
            self.state
                .update(cx, |state, cx| state.forget(operation, cx));
        }
        let selected = self.selected.clone().map(Row::Session);
        let focus = [self.menu_row.as_ref(), selected.as_ref()]
            .into_iter()
            .flatten()
            .chain(&self.rows)
            .find_map(|row| self.focus.get(row));
        if let Some(focus) = focus {
            focus.clone().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn notice(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let state = self.state.read(cx);
        if let Some(action) = state.pending_list_action() {
            let text = match action {
                Operation::Rename(_) => "Renaming session…",
                Operation::Archive(_) => "Archiving session…",
                Operation::Restore(_) => "Bringing back session…",
                Operation::Delete(_) => "Deleting session…",
                Operation::SeeRun(_) => "Marking run as seen…",
                _ => return None,
            };
            let c = colours(cx);
            return Some(
                div()
                    .id("list-waiting")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(text)
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .bg(c.raised)
                    .border_t_1()
                    .border_color(c.line)
                    .child(TextStyle::Text12.line(text, c.text_quiet))
                    .into_any_element(),
            );
        }
        let (title, detail) = match self.notice.as_ref()? {
            Notice::Run { title, detail } => (title.clone(), Some(detail.clone())),
            Notice::Deleted(operation) => {
                let detail = match state.operation(operation) {
                    Some(Delivery::DeletedExceptAgentCopy) => {
                        Some("The agent kept its own copy.".into())
                    }
                    Some(Delivery::DeletedWithWarning(warning)) => Some(warning.to_string()),
                    _ => None,
                };
                ("Session deleted.".into(), detail)
            }
            Notice::Failed(operation) => {
                let Some(Delivery::NotSent(failure)) = state.operation(operation) else {
                    return None;
                };
                let title = match operation {
                    Operation::SeeRun(_) => "Could not mark the run as seen.".into(),
                    Operation::Delete(_) => failure.delete_title().into(),
                    Operation::Rename(key) | Operation::Archive(key) | Operation::Restore(key) => {
                        let action = match operation {
                            Operation::Rename(_) => "rename",
                            Operation::Archive(_) => "archive",
                            _ => "bring back",
                        };
                        let name = &state.session(key)?.session.info.title;
                        format!("Could not {action} “{name}”.")
                    }
                    _ => return None,
                };
                (
                    title,
                    Some(state.failure_words(&operation.key().machine, failure)),
                )
            }
        };
        let c = colours(cx);
        let title = VisibleText::new(&title);
        let detail = detail.as_deref().map(VisibleText::new);
        Some(
            div()
                .id("list-notice")
                .test_support()
                .role(Role::Alert)
                .aria_label(title.accessible().clone())
                .when_some(detail.as_ref(), |notice, detail| {
                    notice.aria_description(detail.accessible().clone())
                })
                .flex()
                .flex_none()
                .items_start()
                .gap(px(8.))
                .px(px(14.))
                .py(px(10.))
                .bg(c.raised)
                .border_t_1()
                .border_color(c.line)
                .when(!matches!(self.notice, Some(Notice::Deleted(_))), |notice| {
                    notice.child(Icon::Warn.at(16., c.text))
                })
                .child(
                    div()
                        .id("list-notice-text")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .child(title.element(TextStyle::Text12Strong, c.text, c))
                        .children(
                            detail.map(|detail| detail.element(TextStyle::Text12, c.text_quiet, c)),
                        ),
                )
                .child(
                    IconButton::new("close-list-notice", "Close message", Icon::Close)
                        .on_click(cx.listener(|list, _, window, cx| list.close_notice(window, cx))),
                )
                .into_any_element(),
        )
    }
}
