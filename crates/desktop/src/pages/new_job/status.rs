//! Why the form is not saved yet, and what the user can do about it.

use super::{JobFormPage, Plan};
use crate::pages::new_session::{
    choices::{Choices, Words},
    sign_in_status,
};
use essorun_blocks::{
    button::Button,
    look::{TextStyle, VisibleText, colours},
};
use essorun_core::{
    api::{JobResult, JobSettings, Problem},
    schedule::Repeat,
};
use essorun_desktop::{
    daemon::{Failure, MAC_NOT_RUNNING},
    job_words,
    state::{AppState, Delivery, MODEL, Machine, REASONING},
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, TestSupportExt as _, div, px,
};

const WORDS: Words = Words {
    project: "A project is needed for a job.",
    starts: "The job runs",
    sending: "saving",
};

impl JobFormPage {
    pub(super) fn status(
        &self,
        plan: Option<&Plan>,
        state: &AppState,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let Some(plan) = plan else {
            let machine = self.edited().and_then(|key| state.machine(&key.machine));
            let away = machine.filter(|machine| machine.not_running());
            return Some(self.message_row(
                "Waiting for the job…",
                away.map_or_else(String::new, |_| MAC_NOT_RUNNING.into()),
                self.reconnect(away, cx).into_iter().collect(),
                cx,
            ));
        };
        let machine = plan.choices.machine;
        let name = machine.map_or("the machine", |machine| &machine.name);
        let away = machine.filter(|machine| machine.not_running());
        let delivery = state.job_delivery(&self.key);
        let failure = match delivery {
            Some(Delivery::Sending) => {
                return Some(self.message_row("Saving the job…", String::new(), vec![], cx));
            }
            Some(Delivery::NotSent(failure)) => Some(failure),
            _ => None,
        };
        let edited = self.edited().is_some();
        let reason = |failure: &Failure| match failure {
            // The form has no field for the name.
            Failure::Refused(Problem::Exists { what, name }) if what == "job" && edited => format!(
                "There is another job with the name “{name}”, and this form cannot change the name."
            ),
            Failure::Refused(Problem::Exists { what, name }) if what == "job" => format!(
                "There is already a job with the name “{name}”. The name comes from the first \
                 words of the task, so begin the task with other words."
            ),
            failure => machine.map_or_else(
                || failure.to_string(),
                |machine| state.failure_words(&machine.id, failure),
            ),
        };
        let mut buttons: Vec<_> = self.reconnect(away, cx).into_iter().collect();
        if plan.held {
            let first = failure.map_or_else(
                || "The earlier request to save this job may have arrived.".into(),
                reason,
            );
            let then = if machine.is_some_and(|machine| machine.connected) {
                if edited {
                    "Save again to send the same changes.".into()
                } else {
                    "Save again. It asks about the same job and never makes a second one.".into()
                }
            } else if away.is_some() {
                "Reconnect, and then save again.".into()
            } else {
                format!("Reconnect {name}, and then save again.")
            };
            let title = if edited {
                "Could not confirm the changes"
            } else {
                "Could not confirm the job"
            };
            return Some(self.message_row(title, format!("{first} {then}"), buttons, cx));
        }
        if let Some(now) = state.job_conflict(&self.key) {
            let began = state.job_draft(&self.key)?.began.as_ref();
            let mut lines = vec!["It has these settings now:".into()];
            lines.extend(
                began.map_or_else(Vec::new, |began| changed(began, now, &plan.choices, state)),
            );
            lines.push("If you keep yours, saving replaces them.".into());
            buttons.extend([
                Button::new("take-job", "Use the new settings")
                    .on_click(cx.listener(|page, _, _, cx| page.settle(true, cx))),
                Button::new("keep-job", "Keep mine")
                    .on_click(cx.listener(|page, _, _, cx| page.settle(false, cx))),
            ]);
            let title = "This job was changed somewhere else";
            return Some(self.message_row(title, lines.join("\n"), buttons, cx));
        }
        if failure.is_none()
            && let Some(sign_in) = sign_in_status(&plan.choices, cx)
        {
            return Some(sign_in.into_any_element());
        }
        let note = plan.choices.note(state, &WORDS);
        let not_sent = state.job_draft(&self.key)?.not_sent;
        let (title, detail) = match (failure, note) {
            (None, None) if not_sent => ("Not saved", "Look at the form and save it again.".into()),
            (None, note) => note?,
            (Some(failure), None) => ("Not saved", reason(failure)),
            (Some(failure), Some((_, note))) => {
                let reason = reason(failure);
                // Both can say that the machine is away.
                let note = if reason == note { String::new() } else { note };
                ("Not saved", format!("{reason} {note}").trim_end().into())
            }
        };
        Some(self.message_row(title, detail, buttons, cx))
    }

    fn reconnect(&self, machine: Option<&Machine>, cx: &Context<Self>) -> Option<Button> {
        let id = machine?.id.clone();
        Some(
            Button::new("job-reconnect", "Try again").on_click(cx.listener(
                move |page, _, _, cx| {
                    page.state.update(cx, |state, cx| state.try_again(&id, cx));
                },
            )),
        )
    }

    fn message_row(
        &self,
        title: &'static str,
        detail: String,
        buttons: Vec<Button>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let c = colours(cx);
        let detail = VisibleText::lines(&detail);
        let label = detail.accessible().clone();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .id("job-status")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(title)
                    .aria_description(label)
                    .min_w_0()
                    .flex_1()
                    .flex_basis(px(190.))
                    .child(TextStyle::Text12Strong.line(title, c.text))
                    .child(detail.element(TextStyle::Text12, c.text_quiet, c)),
            )
            .child(div().flex().flex_wrap().gap(px(8.)).children(buttons))
            .into_any_element()
    }
}

/// The settings that are not what they were, in words.
fn changed(
    began: &JobSettings,
    now: &JobSettings,
    choices: &Choices,
    state: &AppState,
) -> Vec<String> {
    let when = || {
        let (schedule, clock) = (&now.schedule, state.clock());
        let words = job_words::schedule(schedule);
        let zone = job_words::zone(&schedule.zone, clock);
        match schedule.repeat {
            Repeat::Hours { start, .. } => {
                format!("{words}, and the count began {}", clock.day_at_time(start))
            }
            _ => format!("{words}, {zone}"),
        }
    };
    let agent = |id: &String| {
        let known = choices.agents.iter().find(|agent| agent.id == *id);
        known.map_or(id, |agent| &agent.name).clone()
    };
    let default = || "Agent default".to_owned();
    let setting = |id| now.settings.get(id).cloned().unwrap_or_else(default);
    let others = |job: &JobSettings| {
        let mut all = job.settings.clone();
        all.retain(|id, _| ![MODEL, REASONING].contains(&id.as_str()));
        all
    };
    let other_words = || {
        let all = others(now)
            .into_iter()
            .map(|(id, value)| format!("{id} {value}"));
        let all: Vec<_> = all.collect();
        if all.is_empty() {
            "none".into()
        } else {
            all.join(", ")
        }
    };
    let result = match now.result {
        JobResult::Commit => "Commit on its own branch",
        JobResult::PullRequest => "Pull request",
    };
    let is_new = |id| began.settings.get(id) != now.settings.get(id);
    let check = if now.check { "on" } else { "off" };
    let rows = [
        ("Name", began.name != now.name, now.name.clone()),
        ("Task", began.message != now.message, now.message.clone()),
        ("Project", began.project != now.project, now.project.clone()),
        ("Agent", began.agent != now.agent, agent(&now.agent)),
        ("Model", is_new(MODEL), setting(MODEL)),
        ("Reasoning", is_new(REASONING), setting(REASONING)),
        (
            "Other settings",
            others(began) != others(now),
            other_words(),
        ),
        ("When", began.schedule != now.schedule, when()),
        ("Check", began.check != now.check, check.into()),
        ("Result", began.result != now.result, result.into()),
    ];
    rows.into_iter()
        .filter(|(_, changed, _)| *changed)
        .map(|(name, _, now)| format!("{name}: {now}"))
        .collect()
}
