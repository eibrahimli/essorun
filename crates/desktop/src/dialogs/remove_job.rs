//! Asks before a job is removed, and says afterwards what stayed.

use essorun_blocks::{
    checkbox::Checkbox,
    dialog::{Dialog, DialogButton, DialogState, DialogWidth},
    look::{TextStyle, VisibleText, colours},
};
use essorun_core::api::{JobRemoval, Problem};
use essorun_desktop::{
    daemon::{Failure, Key},
    state::{AppState, Change, Delivery, Machine, Operation, Removal},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Rgba, Styled,
    Subscription, TestSupportExt as _, Window, div, prelude::FluentBuilder as _, px,
};

/// What the user has in front of them.
#[derive(PartialEq)]
struct Shown {
    key: Key,
    warnings: Vec<String>,
    gone: bool,
}

/// The one window for removing a job. It opens when a page asks the state.
pub(crate) struct RemoveJob {
    state: Entity<AppState>,
    overlay: Entity<DialogState>,
    shown: Option<Shown>,
    _updates: Subscription,
}

impl RemoveJob {
    pub(crate) fn new(
        state: Entity<AppState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let updates = cx.subscribe_in(&state, window, |this, _, change, window, cx| {
            if matches!(
                change,
                Change::Jobs | Change::Catalogue | Change::Operation(Operation::RemoveJob(_))
            ) {
                this.sync(window, cx);
            }
        });
        Self {
            state,
            overlay: cx.new(|cx| DialogState::new(cx)),
            shown: None,
            _updates: updates,
        }
    }

    /// New words to read open the window again, so that a click which was meant
    /// for the old ones does nothing.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let busy = is_busy(window, cx);
        let state = self.state.read(cx);
        let removal = state.removal().filter(|removal| {
            let here = self
                .shown
                .as_ref()
                .is_some_and(|old| old.key == removal.key);
            here || !removal.unasked || !busy
        });
        let now = removal.map(|removal| Shown {
            key: removal.key.clone(),
            warnings: removal.warnings.clone(),
            gone: is_gone(state, removal),
        });
        if now != self.shown {
            let fresh = match (&self.shown, &now) {
                (Some(old), Some(now)) => {
                    old.key != now.key
                        || now.gone && !old.gone
                        || !now.warnings.is_empty() && now.warnings != old.warnings
                }
                _ => true,
            };
            let open = now.is_some();
            self.shown = now;
            if fresh {
                self.overlay.update(cx, |dialog, cx| {
                    dialog.close(window, cx);
                    if open {
                        dialog.open(window, cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn dialog(&self, removal: &Removal, cx: &Context<Self>) -> Dialog {
        let c = colours(cx);
        let state = self.state.read(cx);
        let machine = state.machine(&removal.key.machine);
        let place = machine.map_or("its machine", |machine| &machine.name);
        let name = VisibleText::new(&removal.name).display();
        let gone = is_gone(state, removal);
        let result = state.operation(&Operation::RemoveJob(removal.key.clone()));
        let sending = result == Some(&Delivery::Sending);
        let mut body = div().flex().flex_col().gap(px(7.));
        let mut number = 0usize;
        let mut line = |text: &str, colour: Rgba| {
            number += 1;
            VisibleText::lines(text)
                .labelled(("removal-line", number), TextStyle::Text13, colour, c)
                .test_support()
        };
        let dialog = if gone {
            let lines = match &removal.report {
                Some(report) => report_lines(report, removal.delete_pushed, place),
                None => vec![format!("{place} has not said what stayed there.")],
            };
            body = body.children(lines.iter().map(|text| line(text, c.text)));
            Dialog::new("remove-job", "Job deleted", DialogWidth::Medium).quiet_line(name)
        } else {
            let (here, pushed) = (removal.delete_here, removal.delete_pushed);
            let choice = |id, label: String, selected, change: fn(bool, bool, bool) -> _| {
                Checkbox::new(id, label)
                    .selected(selected)
                    .disabled(sending)
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        let (here, pushed): (bool, bool) = change(*on, here, pushed);
                        this.state
                            .update(cx, |state, cx| state.set_removal(here, pushed, cx));
                    }))
            };
            let job = state.job(&removal.key);
            let works = job.is_some_and(|job| job.info.active_run.is_some());
            body = body
                .child(choice(
                    "remove-here",
                    format!("Also delete its sessions, workspaces and branches on {place}"),
                    here,
                    |on, _, pushed| (on, pushed),
                ))
                .child(choice(
                    "remove-pushed",
                    "Also delete the branches that Essorun pushed to GitHub".into(),
                    pushed,
                    |on, here, _| (here, on),
                ))
                .when(works, |body| {
                    body.child(line("A run of this job is not over. It will stop.", c.text))
                })
                .children(removal.warnings.iter().map(|text| line(text, c.text)));
            if let Some(Delivery::NotSent(failure)) = result {
                let lost = matches!(failure, Failure::NoAnswer | Failure::UnexpectedReply);
                let first = if lost {
                    "It is not confirmed that the job was deleted."
                } else {
                    "The job was not deleted."
                };
                let why = state.failure_words(&removal.key.machine, failure);
                body = body.child(line(&format!("{first} {why}"), c.failed));
                if let Failure::Refused(Problem::JobRemovalIncomplete { removal, .. }) = failure {
                    let done = done_lines(removal, place);
                    body = body.children(done.iter().map(|text| line(text, c.text)));
                }
            } else if let Some(away) = machine.and_then(Machine::away) {
                body = body.child(line(&away, c.failed));
            }
            Dialog::new(
                "remove-job",
                format!("Delete “{name}”?"),
                DialogWidth::Medium,
            )
            .text("It never runs again. The work of its runs stays, unless you choose more here.")
        };
        let label = if sending {
            "Deleting…"
        } else if removal.warnings.is_empty() {
            "Delete"
        } else {
            "Delete anyway"
        };
        let away = machine.is_none_or(|machine| !machine.connected);
        let close = self.state.clone();
        dialog
            .content(body)
            .dismiss_on_shade(false)
            .button(
                DialogButton::new(
                    "cancel-remove-job",
                    if gone || sending { "Close" } else { "Cancel" },
                )
                .main()
                .cancel(),
            )
            .when(!gone, |dialog| {
                dialog.button(
                    DialogButton::new("confirm-remove-job", label)
                        .disabled(sending || away)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.update(cx, |state, cx| state.remove_job(cx));
                        })),
                )
            })
            .on_cancel(move |_, cx| close.update(cx, |state, cx| state.close_removal(cx)))
    }
}

impl Render for RemoveJob {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Another focus draws the window again, so this sees when the user is free.
        let waits = self.shown.is_none() && self.state.read(cx).removal().is_some();
        if waits && !is_busy(window, cx) {
            cx.defer_in(window, Self::sync);
        }
        let dialog = self
            .state
            .read(cx)
            .removal()
            .map(|removal| self.dialog(removal, cx).overlay(&self.overlay));
        div().absolute().size_0().children(dialog)
    }
}

/// A window that comes by itself would take the keyboard from a text field or from
/// another question.
fn is_busy(window: &Window, cx: &App) -> bool {
    let mut contexts = window.context_stack().into_iter();
    contexts.any(|context| context.contains("Input")) || DialogState::is_open_in(window, cx)
}

/// Only the machine can say that a job is gone.
fn is_gone(state: &AppState, removal: &Removal) -> bool {
    let operation = Operation::RemoveJob(removal.key.clone());
    state.operation(&operation) == Some(&Delivery::Sent) || state.job(&removal.key).is_none()
}

fn sessions(count: usize) -> String {
    match count {
        1 => "1 session".into(),
        count => format!("{count} sessions"),
    }
}

/// What is done already, also when the rest did not work.
fn done_lines(removal: &JobRemoval, place: &str) -> Vec<String> {
    let mut lines = Vec::new();
    if removal.stopped.is_some() {
        lines.push("Its run was stopped.".into());
    }
    if removal.deleted_here > 0 {
        let count = sessions(removal.deleted_here);
        lines.push(format!(
            "Deleted on {place}: {count}, with workspace and branch."
        ));
    }
    if !removal.deleted_pushed.is_empty() {
        let branches = removal.deleted_pushed.join(", ");
        lines.push(format!("Deleted on GitHub: {branches}"));
    }
    lines
}

/// `pushed` is what the user chose for the branches on GitHub.
fn report_lines(removal: &JobRemoval, pushed: bool, place: &str) -> Vec<String> {
    let mut lines = done_lines(removal, place);
    if removal.kept_here > 0 {
        let count = sessions(removal.kept_here);
        lines.push(format!(
            "Still on {place}: {count}, with workspace and branch."
        ));
    }
    for pending in &removal.pending_here {
        lines.push(format!(
            "Session {} could not be deleted completely. Its folder is {}. Essorun tries again \
             when it starts the next time.",
            pending.session.short(),
            pending.folder.display()
        ));
    }
    match removal.kept_agent_copy.len() {
        0 => {}
        1 => lines.push("The agent keeps its own copy of 1 conversation.".into()),
        count => lines.push(format!(
            "The agent keeps its own copy of {count} conversations."
        )),
    }
    if !removal.kept_pushed.is_empty() {
        let branches = removal.kept_pushed.join(", ");
        let why = if pushed {
            "Still on GitHub, because somebody changed it there"
        } else {
            "Still on GitHub"
        };
        lines.push(format!("{why}: {branches}"));
    }
    for one in &removal.unverified_pushed {
        let name = match &one.branch {
            Some(name) => format!("the branch {name}"),
            None => format!("the branch of run {}", one.run.short()),
        };
        let more = one.pull_request.as_ref();
        let more = more.map_or_else(String::new, |url| format!(" Its pull request: {url}"));
        lines.push(format!(
            "Essorun could not check {name}. It may still be on GitHub.{more}"
        ));
    }
    if lines.is_empty() {
        lines.push("Its runs left nothing behind.".into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use essorun_core::{
        api::{PendingSessionDeletion, UnverifiedBranch},
        id::Id,
    };

    #[test]
    fn the_report_names_what_stayed_and_what_nobody_could_check() {
        let id = || Id::try_from("0000000000000220".to_owned()).unwrap();
        let report = JobRemoval {
            stopped: Some(id()),
            deleted_here: 1,
            kept_here: 2,
            pending_here: vec![PendingSessionDeletion {
                session: id(),
                folder: "/work/220".into(),
                reason: "in use".into(),
            }],
            kept_agent_copy: vec![id()],
            deleted_pushed: vec!["a".into(), "b".into()],
            kept_pushed: vec!["c".into()],
            unverified_pushed: vec![UnverifiedBranch {
                run: id(),
                branch: None,
                pull_request: Some("https://github.com/example/shop/pull/1".into()),
            }],
        };
        assert_eq!(
            report_lines(&report, false, "VPS"),
            [
                "Its run was stopped.",
                "Deleted on VPS: 1 session, with workspace and branch.",
                "Deleted on GitHub: a, b",
                "Still on VPS: 2 sessions, with workspace and branch.",
                "Session 000000 could not be deleted completely. Its folder is /work/220. \
                 Essorun tries again when it starts the next time.",
                "The agent keeps its own copy of 1 conversation.",
                "Still on GitHub: c",
                "Essorun could not check the branch of run 000000. It may still be on GitHub. \
                 Its pull request: https://github.com/example/shop/pull/1",
            ]
        );
        assert_eq!(
            report_lines(&JobRemoval::default(), true, "VPS"),
            ["Its runs left nothing behind."]
        );
    }
}
