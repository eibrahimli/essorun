//! Why the form is not saved yet, and what the user can do about it.

use super::{JobFormPage, Plan};
use crate::pages::new_session::{choices::Words, sign_in_status};
use essorun_blocks::{
    button::Button,
    look::{TextStyle, VisibleText, colours},
};
use essorun_core::api::{JobResult, JobSettings, Problem};
use essorun_desktop::{
    clock::Clock,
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
        let reason = |failure: &Failure| match failure {
            // The form has no field for the name.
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
                "Save again. It asks about the same job and never makes a second one.".into()
            } else if away.is_some() {
                "Reconnect, and then save again.".into()
            } else {
                format!("Reconnect {name}, and then save again.")
            };
            let title = "Could not confirm the job";
            return Some(self.message_row(title, format!("{first} {then}"), buttons, cx));
        }
        if let Some(now) = state.job_conflict(&self.key) {
            let began = state.job_draft(&self.key)?.began.as_ref();
            let mut lines = vec!["It has these settings now:".into()];
            lines.extend(began.map_or_else(Vec::new, |began| changed(began, now, state.clock())));
            lines.push("If you keep yours, saving replaces them.".into());
            buttons.extend([
                Button::new("take-job", "Use the new settings")
                    .on_click(cx.listener(|page, _, _, cx| page.settle(true, cx))),
                Button::new("keep-job", "Keep mine")
                    .on_click(cx.listener(|page, _, _, cx| page.settle(false, cx))),
            ]);
            let title = "This job was changed on another device";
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
fn changed(began: &JobSettings, now: &JobSettings, clock: &Clock) -> Vec<String> {
    let when = |job: &JobSettings| {
        let zone = job_words::zone(&job.schedule.zone, clock);
        format!("{}, {zone}", job_words::schedule(&job.schedule))
    };
    let setting = |job: &JobSettings, id: &str| {
        let value = job.settings.get(id).cloned();
        value.unwrap_or_else(|| "Agent default".into())
    };
    let others = |job: &JobSettings| {
        let mut all = job.settings.clone();
        all.retain(|id, _| ![MODEL, REASONING].contains(&id.as_str()));
        let all = all.iter().map(|(id, value)| format!("{id} {value}"));
        all.collect::<Vec<_>>().join(", ")
    };
    let check = |job: &JobSettings| if job.check { "on" } else { "off" }.to_owned();
    let result = |job: &JobSettings| {
        match job.result {
            JobResult::Commit => "Commit on its own branch",
            JobResult::PullRequest => "Pull request",
        }
        .to_owned()
    };
    let rows = [
        ("Name", began.name.clone(), now.name.clone()),
        ("Task", began.message.clone(), now.message.clone()),
        ("Project", began.project.clone(), now.project.clone()),
        ("Agent", began.agent.clone(), now.agent.clone()),
        ("Model", setting(began, MODEL), setting(now, MODEL)),
        (
            "Reasoning",
            setting(began, REASONING),
            setting(now, REASONING),
        ),
        ("Other settings", others(began), others(now)),
        ("When", when(began), when(now)),
        ("Check", check(began), check(now)),
        ("Result", result(began), result(now)),
    ];
    rows.into_iter()
        .filter(|(_, before, after)| before != after)
        .map(|(name, _, after)| format!("{name}: {after}"))
        .collect()
}
