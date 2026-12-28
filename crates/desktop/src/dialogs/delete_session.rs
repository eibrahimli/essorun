//! Confirms permanent removal of one session and its workspace.

use essorun_blocks::{
    dialog::{Dialog, DialogButton, DialogState, DialogWidth},
    look::{TextStyle, VisibleText, colours},
};
use essorun_core::api::{Problem, Reply, SessionInfo, SessionState};
use essorun_desktop::{
    daemon::{Failure, Key},
    state::{AppState, Change, Delivery, Operation},
    tabs::Tab,
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};
use std::time::Duration;

const CLOSE_AFTER: Duration = Duration::from_secs(3);

struct Review {
    key: Key,
    info: SessionInfo,
    machine: String,
    work: Option<String>,
    changed_files: Option<u32>,
}

#[derive(PartialEq)]
enum Step {
    Ask,
    Deleting,
    Busy,
    Stopping,
    Changed(String),
    Checking,
    Failed(String),
    Deleted(String),
}

/// The one delete window. It opens when a page asks the state to delete a session.
pub(crate) struct DeleteSession {
    state: Entity<AppState>,
    overlay: Entity<DialogState>,
    review: Option<Review>,
    step: Step,
    close_delay: Option<Task<()>>,
    checking: Option<Task<()>>,
    updated: bool,
    _updates: Subscription,
}

impl DeleteSession {
    pub(crate) fn new(
        state: Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let updates = cx.subscribe_in(&state, window, |this, _, change, window, cx| match change {
            Change::Layout if this.review.is_none() => this.open(window, cx),
            Change::Operation(Operation::Delete(key))
                if matches!(this.step, Step::Deleting | Step::Failed(_)) =>
            {
                this.answered(key, window, cx)
            }
            Change::Operation(Operation::Stop(key)) if this.step == Step::Stopping => {
                this.stopped(key, window, cx);
            }
            Change::Catalogue | Change::Session(_) if this.review.is_some() => {
                this.session_changed(window, cx);
            }
            _ => {}
        });
        Self {
            state,
            overlay: cx.new(|cx| DialogState::new(cx)),
            review: None,
            step: Step::Ask,
            close_delay: None,
            checking: None,
            updated: false,
            _updates: updates,
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(row) = state.deleting().and_then(|key| state.session(key)) else {
            return;
        };
        self.review = Some(Review {
            key: row.key.clone(),
            info: row.session.info.clone(),
            machine: state
                .machine(&row.key.machine)
                .map_or_else(String::new, |machine| machine.name.clone()),
            work: None,
            changed_files: row.session.changed_files,
        });
        self.updated = false;
        self.step = Step::Ask;
        self.show(window, cx);
    }

    /// Shows a text the user has not read yet, and ignores a click that came too early for it.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay.update(cx, |dialog, cx| {
            dialog.close(window, cx);
            dialog.open(window, cx);
        });
        cx.notify();
    }

    fn answered(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut().filter(|review| review.key == *key) else {
            return;
        };
        let operation = Operation::Delete(key.clone());
        match self.state.read(cx).operation(&operation).cloned() {
            Some(Delivery::Sent) => {
                self.overlay
                    .update(cx, |dialog, cx| dialog.close(window, cx));
                self.finish(cx);
            }
            Some(Delivery::DeletedExceptAgentCopy) => {
                self.step = Step::Deleted(format!(
                    "The session is deleted here, but the agent could not delete its own copy \
                     of the conversation. That copy stays on {}.",
                    review.machine
                ));
                self.show(window, cx);
            }
            Some(Delivery::DeletedWithWarning(warning)) => {
                self.step = Step::Deleted(warning.to_string());
                self.show(window, cx);
            }
            Some(Delivery::NotSent(Failure::Refused(Problem::UnmergedWork { what }))) => {
                review.work = Some(what);
                self.step = Step::Ask;
                self.show(window, cx);
            }
            Some(Delivery::NotSent(Failure::Refused(Problem::Busy))) => {
                self.step = Step::Busy;
                self.show(window, cx);
            }
            Some(Delivery::NotSent(Failure::Refused(Problem::Other { text })))
                if text == "The session changed. Open Delete again to review it." =>
            {
                self.step = Step::Changed(
                    "Not deleted. The session changed. Look again before deleting it.".into(),
                );
                self.show(window, cx);
            }
            Some(Delivery::NotSent(failure)) => {
                self.step = Step::Failed(format!(
                    "{} {}",
                    failure.delete_title(),
                    self.state.read(cx).failure_words(&key.machine, &failure)
                ));
                cx.notify();
            }
            Some(Delivery::Sending) | None => {}
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.review = None;
        self.close_delay.take();
        self.checking.take();
        self.state.update(cx, |state, cx| state.close_delete(cx));
        cx.notify();
    }

    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = &self.review else { return };
        let state = self.state.read(cx);
        if !matches!(
            self.step,
            Step::Deleting | Step::Failed(_) | Step::Deleted(_)
        ) && state.is_gone(&Tab::Session(review.key.clone()))
        {
            self.overlay
                .update(cx, |dialog, cx| dialog.close(window, cx));
            self.finish(cx);
        } else if self.step == Step::Stopping
            && state
                .session(&review.key)
                .is_some_and(|row| !working(row.session.info.state))
        {
            self.refresh(window, cx);
        } else if self.step == Step::Stopping
            && let Some(failure) = state
                .machine(&review.key.machine)
                .and_then(|machine| machine.failure.as_ref())
        {
            let reason = state.failure_words(&review.key.machine, failure);
            self.step = Step::Changed(format!("The stop was not confirmed. {reason}"));
            self.show(window, cx);
        } else {
            cx.notify();
        }
    }

    fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_ref().filter(|_| self.step == Step::Busy) else {
            return;
        };
        let key = review.key.clone();
        if !self.can_stop(review, cx) {
            self.refresh(window, cx);
            return;
        }
        self.step = Step::Stopping;
        self.state.update(cx, |state, cx| state.stop(key, cx));
        cx.notify();
    }

    fn can_stop(&self, review: &Review, cx: &Context<Self>) -> bool {
        let state = self.state.read(cx);
        state
            .session(&review.key)
            .is_some_and(|row| working(row.session.info.state))
            && state
                .machine(&review.key.machine)
                .is_some_and(|machine| machine.connected)
    }

    fn stopped(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.as_ref().is_none_or(|review| review.key != *key) {
            return;
        }
        let state = self.state.read(cx);
        match state.operation(&Operation::Stop(key.clone())) {
            Some(Delivery::Sent)
                if state
                    .session(key)
                    .is_some_and(|row| !working(row.session.info.state)) =>
            {
                self.refresh(window, cx);
            }
            Some(Delivery::NotSent(failure)) => {
                let reason = state.failure_words(&key.machine, failure);
                self.step = Step::Changed(format!("The stop was not confirmed. {reason}"));
                self.show(window, cx);
            }
            _ => {}
        }
    }

    /// Gets a fresh review without asking to delete anything.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = &self.review else { return };
        let key = review.key.clone();
        let task = self
            .state
            .update(cx, |state, cx| state.read_delete_review(&key, cx));
        self.step = Step::Checking;
        self.checking = Some(cx.spawn_in(window, async move |entity, cx| {
            let result = task.await;
            let _ = entity.update_in(cx, |this, window, cx| {
                let Some(review) = this.review.as_mut().filter(|review| review.key == key) else {
                    return;
                };
                this.checking.take();
                match result {
                    Ok(Reply::History { session, .. }) if session.id == key.id => {
                        review.changed_files = this
                            .state
                            .read(cx)
                            .session(&key)
                            .filter(|row| row.session.info == session)
                            .and_then(|row| row.session.changed_files);
                        review.info = session;
                        review.work = None;
                        this.updated = true;
                        this.step = Step::Ask;
                    }
                    Err(failure) => {
                        let reason = this.state.read(cx).failure_words(&key.machine, &failure);
                        this.step = Step::Changed(format!("Could not check the session. {reason}"))
                    }
                    _ => this.step = Step::Changed("The machine sent an unexpected reply.".into()),
                }
                this.show(window, cx);
            });
        }));
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_ref().filter(|_| self.step == Step::Ask) else {
            return;
        };
        self.step = Step::Deleting;
        let timer = cx.background_executor().timer(CLOSE_AFTER);
        self.close_delay = Some(cx.spawn(async move |entity, cx| {
            timer.await;
            let _ = entity.update(cx, |dialog, cx| {
                dialog.close_delay.take();
                cx.notify();
            });
        }));
        self.state.update(cx, |state, cx| {
            state.delete_checked(
                review.key.clone(),
                review.info.clone(),
                review.work.clone(),
                cx,
            );
        });
        cx.notify();
    }

    fn dialog(&self, review: &Review, cx: &Context<Self>) -> Dialog {
        let c = colours(cx);
        let close = cx.weak_entity();
        let waiting = self.step == Step::Deleting;
        let done = matches!(self.step, Step::Deleted(_));
        let can_stop = self.step == Step::Busy && self.can_stop(review, cx);
        let locked = waiting && self.close_delay.is_some();
        let close_only = done
            || matches!(
                self.step,
                Step::Deleting | Step::Stopping | Step::Checking | Step::Failed(_)
            );
        let detail = match &self.step {
            Step::Failed(problem) | Step::Changed(problem) => Some(problem.clone()),
            Step::Busy if can_stop => Some(
                "Not deleted. The agent is still working. Stop it, then review the session again."
                    .into(),
            ),
            Step::Busy => {
                let state = self.state.read(cx);
                let reason = state
                    .machine(&review.key.machine)
                    .and_then(|machine| machine.failure.as_ref())
                    .map(|failure| state.failure_words(&review.key.machine, failure));
                Some(reason.map_or_else(
                    || "Not deleted. Review the current session to try again.".into(),
                    |reason| format!("Not deleted. {reason}"),
                ))
            }
            Step::Stopping => Some("Waiting for the agent to stop…".into()),
            Step::Checking => Some("Checking the current session…".into()),
            _ => review.work.as_deref().map(unmerged_warning),
        };
        let label = if waiting {
            "Deleting…"
        } else if review.work.is_some() {
            "Delete anyway"
        } else {
            "Delete"
        };
        let (title, text) = match &self.step {
            Step::Deleted(warning) => ("Session deleted", warning.clone()),
            _ => (
                "Delete session?",
                "This deletes the conversation and its workspace for good.".into(),
            ),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .when(self.updated && self.step == Step::Ask, |body| {
                let status = state_words(review.info.state);
                let text = review.changed_files.map_or_else(
                    || status.to_owned(),
                    |count| {
                        let files = if count == 1 { "file" } else { "files" };
                        format!("{status} {count} changed {files}.")
                    },
                );
                body.child(
                    VisibleText::new(&text)
                        .labelled("delete-state", TextStyle::Text13, c.text_quiet, c)
                        .test_support(),
                )
            })
            .when_some(detail.filter(|_| !done), |body, detail| {
                body.child(
                    VisibleText::new(&detail)
                        .labelled("delete-detail", TextStyle::Text13, c.text, c)
                        .test_support(),
                )
            })
            .child(
                VisibleText::new(&review.info.title)
                    .labelled("delete-subject", TextStyle::Text12, c.text_quiet, c)
                    .test_support(),
            );
        Dialog::new("delete-session", title, DialogWidth::Compact)
            .text(text)
            .content(body)
            .dismiss_on_shade(false)
            .dismiss_on_escape(!locked)
            .button(
                DialogButton::new(
                    "cancel-delete",
                    if close_only && !locked {
                        "Close"
                    } else {
                        "Cancel"
                    },
                )
                .main()
                .cancel()
                .disabled(locked),
            )
            .when(!done && self.step != Step::Busy, |dialog| {
                dialog.button(
                    DialogButton::new("confirm-delete", label)
                        .disabled(self.step != Step::Ask)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                )
            })
            .when(can_stop, |dialog| {
                dialog.button(
                    DialogButton::new("stop-for-delete", "Stop the agent")
                        .on_click(cx.listener(|this, _, window, cx| this.stop(window, cx))),
                )
            })
            .when(
                matches!(self.step, Step::Changed(_)) || self.step == Step::Busy && !can_stop,
                |dialog| {
                    dialog.button(
                        DialogButton::new("review-delete-again", "Look again")
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    )
                },
            )
            .on_cancel(move |_, cx| {
                let _ = close.update(cx, |this, cx| this.finish(cx));
            })
    }
}

fn working(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Preparing
            | SessionState::Waiting
            | SessionState::Working
            | SessionState::NeedsYou
    )
}

fn state_words(state: SessionState) -> &'static str {
    match state {
        SessionState::Preparing => "Preparing the workspace.",
        SessionState::Waiting => "Waiting for a free place.",
        SessionState::Working => "The agent is working.",
        SessionState::NeedsYou => "The agent is waiting for an answer.",
        SessionState::Ready => "The agent is at rest.",
        SessionState::Interrupted => "The agent was interrupted.",
        SessionState::Failed => "The agent failed.",
    }
}

impl Render for DeleteSession {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dialog = self
            .review
            .as_ref()
            .map(|review| self.dialog(review, cx).overlay(&self.overlay));
        div().absolute().size_0().children(dialog)
    }
}

fn unmerged_warning(work: &str) -> String {
    let work = work.trim_end_matches('.');
    format!("This work is not merged yet and will be lost: {work}.")
}

#[cfg(test)]
#[test]
fn the_delete_warning_names_the_work_that_would_be_lost() {
    assert_eq!(
        unmerged_warning("1 changed file."),
        "This work is not merged yet and will be lost: 1 changed file."
    );
}
