//! Confirms permanent removal of one session and its workspace.

use essorun_blocks::{
    dialog::{Dialog, DialogButton, DialogState, DialogWidth},
    look::{TextStyle, VisibleText, colours},
};
use essorun_core::api::{Problem, SessionInfo};
use essorun_desktop::{
    daemon::{Failure, Key},
    state::{AppState, Change, Delivery, Operation},
};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Task, TestSupportExt as _, Window, div, prelude::FluentBuilder as _,
};
use std::time::Duration;

const CLOSE_AFTER: Duration = Duration::from_secs(3);

struct Review {
    key: Key,
    info: SessionInfo,
    machine: String,
    work: Option<String>,
}

#[derive(PartialEq)]
enum Step {
    Ask,
    Deleting,
    Failed(String),
    AgentCopyStays,
}

/// The one delete window. It opens when a page asks the state to delete a session.
pub(crate) struct DeleteSession {
    state: Entity<AppState>,
    overlay: Entity<DialogState>,
    review: Option<Review>,
    step: Step,
    close_delay: Option<Task<()>>,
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
            _ => {}
        });
        Self {
            state,
            overlay: cx.new(|cx| DialogState::new(cx)),
            review: None,
            step: Step::Ask,
            close_delay: None,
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
        });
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
                self.step = Step::AgentCopyStays;
                self.show(window, cx);
            }
            Some(Delivery::NotSent(Failure::Refused(Problem::UnmergedWork { what })))
                if review.work.is_none() =>
            {
                review.work = Some(what);
                self.step = Step::Ask;
                self.show(window, cx);
            }
            Some(Delivery::NotSent(failure)) => {
                self.step = Step::Failed(format!("Deletion could not be confirmed. {failure}"));
                cx.notify();
            }
            Some(Delivery::Sending) | None => {}
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.review = None;
        self.close_delay.take();
        self.state.update(cx, |state, cx| state.close_delete(cx));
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
        let done = self.step == Step::AgentCopyStays;
        let locked = waiting && self.close_delay.is_some();
        let detail = match &self.step {
            Step::Failed(problem) => Some(problem.clone()),
            _ => review.work.as_ref().map(|work| {
                let work = work.trim_end_matches('.');
                format!("This work is not merged yet and will be lost: {work}.")
            }),
        };
        let label = if waiting {
            "Deleting…"
        } else if review.work.is_some() {
            "Delete anyway"
        } else {
            "Delete"
        };
        let (title, text) = if done {
            (
                "Session deleted",
                format!(
                    "The session is deleted here, but the agent could not delete its own copy \
                     of the conversation. That copy stays on {}.",
                    review.machine
                ),
            )
        } else {
            (
                "Delete session?",
                "This deletes the conversation and its workspace for good.".into(),
            )
        };
        Dialog::new("delete-session", title, DialogWidth::Compact)
            .text(text)
            .quiet(review.info.title.clone())
            .when_some(detail.filter(|_| !done), |dialog, detail| {
                dialog.content(
                    VisibleText::new(&detail)
                        .labelled("delete-detail", TextStyle::Text13, c.text, c)
                        .test_support(),
                )
            })
            .dismiss_on_shade(false)
            .dismiss_on_escape(!locked)
            .button(
                DialogButton::new(
                    "cancel-delete",
                    if done || waiting && !locked {
                        "Close"
                    } else {
                        "Cancel"
                    },
                )
                .main()
                .cancel()
                .disabled(locked),
            )
            .when(!done, |dialog| {
                dialog.button(
                    DialogButton::new("confirm-delete", label)
                        .disabled(self.step != Step::Ask)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm(cx))),
                )
            })
            .on_cancel(move |_, cx| {
                let _ = close.update(cx, |this, cx| this.finish(cx));
            })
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
