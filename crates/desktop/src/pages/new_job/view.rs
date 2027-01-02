//! What the form of a job looks like.

use super::{ChoiceRow, JobFormPage, MENUS, Plan, Spot, when};
use crate::dialogs::full_access::save_with_full_access;
use crate::pages::{
    Page as _, machine_icon,
    new_session::{
        menus::{agent_menu, machine_menu, offered, project_menu, toggle},
        refuse_files,
    },
    project::settings::quoted,
};
use essorun_blocks::{
    button::Button,
    choice::Choice,
    command_box::{CommandBox, Kind},
    dialog::{Dialog, DialogButton, DialogOverlay, DialogWidth},
    look::{Colours, Icon, TextStyle, VisibleText, colours, text::Spacing},
    menu::{Menu, MenuOverlay, MenuRow},
    option::{OptionButton, option_group},
    switch::Switch,
};
use essorun_core::{
    api::JobResult,
    permission::Permission,
    schedule::{Day, Wrong},
};
use essorun_desktop::{
    job_words,
    memory::{JobDraftKey, Repeats},
    state::{MODEL, REASONING},
};
use gpui_kit::{
    AnyElement, App, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, Modifiers,
    ParentElement, Render, RenderOnce, Rgba, Role, Stateful, StatefulInteractiveElement, Styled,
    TestSupportExt as _, Window,
    base::{ObservedElement, input::Paste},
    div,
    prelude::FluentBuilder as _,
    px, relative,
};

const WEEK: [(Day, &str, &str); 7] = [
    (Day::Mon, "job-day-mon", "Mon"),
    (Day::Tue, "job-day-tue", "Tue"),
    (Day::Wed, "job-day-wed", "Wed"),
    (Day::Thu, "job-day-thu", "Thu"),
    (Day::Fri, "job-day-fri", "Fri"),
    (Day::Sat, "job-day-sat", "Sat"),
    (Day::Sun, "job-day-sun", "Sun"),
];
const MENU_SPOTS: [Spot; MENUS] = [
    Spot::Project,
    Spot::Machine,
    Spot::Agent,
    Spot::Model,
    Spot::Reasoning,
    Spot::Permission,
];

impl Render for ChoiceRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.0.update(cx, |page, cx| page.choice_row(cx));
        div().children(row.ok().flatten())
    }
}

impl JobFormPage {
    /// Measures a control, so that the keyboard can bring it into view.
    fn place(&self, spot: Spot, child: impl IntoElement) -> Div {
        let (focus, bounds) = self.places[spot as usize].clone();
        div().min_w_0().child(
            div()
                .track_focus(&focus)
                .on_children_prepainted(move |children, _, _| {
                    if let Some(child) = children.first() {
                        bounds.set(*child);
                    }
                })
                .child(child),
        )
    }

    fn choice_row(&self, cx: &Context<Self>) -> Option<Div> {
        let plan = self.plan(self.state.read(cx))?;
        let (choices, form) = (&plan.choices, &plan.form);
        let held = plan.held;
        let connected = choices.machine.is_some_and(|machine| machine.connected);
        let agent = choices.agent.map(|agent| agent.name.as_str());
        let agent = agent.or(form.choices.agent.as_deref()).unwrap_or("Agent");
        // A model that cannot be looked up now still has its own name.
        let wanted = |kind| {
            let agent = form.choices.agent.as_ref()?;
            let values = form.choices.settings.get(agent)?;
            values.get(kind).map(String::as_str)
        };
        let model = match &choices.model {
            Some(model) => model.name,
            None if choices.loading => "Loading models…",
            None if choices.failure.is_some() => wanted(MODEL).unwrap_or("Models unavailable"),
            None => wanted(MODEL).unwrap_or("Agent default"),
        };
        let reasoning = (choices.reasoning.as_ref().map(|value| value.name))
            .or_else(|| wanted(REASONING).filter(|_| choices.catalogue.is_empty()));
        let no_models = held || choices.pair().is_none() || choices.loading;
        let project = form.project.as_deref().unwrap_or("Project");
        let project = choices.project.unwrap_or(project).to_owned();
        let machine = choices.machine.map_or("Machine", |machine| &machine.name);
        let choice = |spot: Spot, id, label: &str, icon, disabled| {
            let menu = &self.menus[spot as usize];
            let choice = Choice::new(id, label.to_owned())
                .icon(icon)
                .open(menu.read(cx).is_open())
                .disabled(disabled)
                .on_click(toggle(menu));
            let anchor = menu.read(cx).anchor(choice).min_w_0().max_w_full();
            self.place(spot, anchor).max_w_full()
        };
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .child(choice(
                    Spot::Project,
                    "job-project",
                    &project,
                    Icon::Folder,
                    held || choices.projects.is_empty(),
                ))
                .child(choice(
                    Spot::Machine,
                    "job-machine",
                    machine,
                    machine_icon(choices.machine),
                    held || choices.fixed || choices.machines.is_empty(),
                ))
                .child(choice(
                    Spot::Agent,
                    "job-agent",
                    agent,
                    Icon::Agent,
                    held || choices.agents.is_empty() || !connected,
                ))
                .child(choice(
                    Spot::Model,
                    "job-model",
                    model,
                    Icon::Cube,
                    no_models,
                ))
                .children(reasoning.map(|name| {
                    choice(
                        Spot::Reasoning,
                        "job-reasoning",
                        name,
                        Icon::Effort,
                        no_models || choices.reasoning.is_none(),
                    )
                }))
                .children(plan.permission().map(|mode| {
                    let free = mode == Permission::FullAccess;
                    let menu = &self.menus[Spot::Permission as usize];
                    let choice = Choice::new("job-permission", mode.name())
                        .icon(if free { Icon::Unlock } else { Icon::Lock })
                        .when(free, Choice::full_access)
                        .open(menu.read(cx).is_open())
                        .disabled(held || !connected)
                        .on_click(toggle(menu));
                    let anchor = menu.read(cx).anchor(choice).min_w_0().max_w_full();
                    self.place(Spot::Permission, anchor).max_w_full()
                })),
        )
    }

    fn permission_menu(&self, plan: &Plan, cx: &Context<Self>) -> Menu {
        let menu = Menu::new("job-permission-menu", "Permission", px(264.));
        let Some(agent) = plan.choices.agent else {
            return menu;
        };
        let heading = format!("What {} may do without asking", agent.name);
        let current = plan.permission();
        let modes = agent.permissions.iter();
        modes.fold(menu.heading(heading), |menu, &mode| {
            let (page, agent) = (cx.weak_entity(), agent.id.clone());
            let row = MenuRow::new(format!("job-mode-{}", mode.word()), mode.name())
                .explanation(job_words::explain(mode))
                .selected(current == Some(mode))
                .when(mode == Permission::FullAccess, MenuRow::full_access)
                .on_click(move |_, _, cx| {
                    let agent = agent.clone();
                    let _ = page.update(cx, |page, cx| page.choose_mode(agent, mode, cx));
                });
            menu.row(row)
        })
    }

    fn name(&self, plan: &Plan, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let (note, colour) = match &plan.name_problem {
            Some(problem) => (problem.as_str(), c.text),
            None => (
                "Empty: the name comes from the first sentence.",
                c.text_faint,
            ),
        };
        div()
            .child(self.place(Spot::Name, self.name.clone()))
            .child(spoken("job-name-note", note, colour, c).mt(px(12.)))
    }

    fn overlays(&self, plan: &Plan, cx: &Context<Self>) -> Vec<MenuOverlay> {
        let choices = &plan.choices;
        let open = MENU_SPOTS.into_iter().zip(&self.menus);
        open.filter(|(_, state)| state.read(cx).is_open())
            .map(|(spot, state)| {
                let menu = match spot {
                    Spot::Project => project_menu(choices, cx),
                    Spot::Machine => machine_menu(choices, cx),
                    Spot::Agent => agent_menu(choices, cx),
                    Spot::Model => {
                        let menu = Menu::new("job-model-menu", "Model", px(264.));
                        offered(menu, choices, &[MODEL], cx)
                    }
                    Spot::Permission => self.permission_menu(plan, cx),
                    _ => {
                        let menu = Menu::new("job-reasoning-menu", "Reasoning", px(264.));
                        offered(menu, choices, &[REASONING], cx)
                    }
                };
                menu.overlay(state)
            })
            .collect()
    }

    fn when(&self, plan: &Plan, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let when = &plan.form.when;
        let kinds = option_group("job-when", "When").flex_wrap().children(
            [
                (Repeats::Once, "job-once", "Once"),
                (Repeats::Daily, "job-daily", "Every day"),
                (Repeats::Days, "job-days", "Days"),
                (Repeats::Hours, "job-every", "Hours"),
            ]
            .map(|(repeats, id, label)| {
                OptionButton::new(id, label)
                    .radio()
                    .selected(when.repeats == repeats)
                    .disabled(plan.held)
                    .on_change(cx.listener(move |page, _, _, cx| page.choose_kind(repeats, cx)))
            }),
        );
        let fields = div().flex().flex_wrap().items_center();
        let fields = match when.repeats {
            Repeats::Once => fields
                .gap(px(6.))
                .child(self.date.clone())
                .child(self.time.clone()),
            Repeats::Daily => fields.child(self.time.clone()),
            Repeats::Days => fields
                .gap_x(px(14.))
                .gap_y(px(6.))
                .child(
                    div()
                        .id("job-week")
                        .role(Role::Group)
                        .aria_label("Days")
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(WEEK.map(|(day, id, label)| {
                            OptionButton::new(id, label)
                                .width(px(42.))
                                .selected(when.days.contains(&day))
                                .disabled(plan.held)
                                .on_change(cx.listener(move |page, on: &bool, _, cx| {
                                    page.choose_day(day, *on, cx)
                                }))
                        })),
                )
                .child(self.time.clone()),
            Repeats::Hours => fields
                .gap(px(8.))
                .child(TextStyle::Text12.line("Every", c.text))
                .child(self.hours.clone())
                .child(TextStyle::Text12.line(
                    if when.every.trim() == "1" {
                        "hour"
                    } else {
                        "hours"
                    },
                    c.text,
                )),
        };
        let (note, colour) = match &plan.when {
            Ok(when) => {
                let clock = self.state.read(cx).clock();
                (when::whose(when, clock), c.text_faint)
            }
            Err(wrong) => (when::wrong(wrong), c.text),
        };
        div()
            .child(self.place(Spot::Kind, kinds))
            .child(self.place(Spot::Time, fields).mt(px(12.)))
            .child(spoken("job-when-note", &note, colour, c).mt(px(10.)))
    }

    fn check(&self, plan: &Plan, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let on = plan.checks();
        let machine = plan.choices.machine.map_or("", |machine| &machine.name);
        let known = plan.choices.project.zip(plan.choices.machine);
        let (words, label) = match (plan.command, known) {
            (Some(command), _) => {
                let command = VisibleText::new(command);
                let label = format!("Run {} when the work is done", command.accessible());
                let words = div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(4.))
                    .child(TextStyle::Text12.line("Run", c.text).flex_none())
                    .child(command.element(TextStyle::Code12, c.text, c).max_w_full())
                    .child(TextStyle::Text12.line("when the work is done", c.text));
                (words, label)
            }
            (None, Some((project, _))) => {
                let text = format!("{project} has no check command on {machine}.");
                let words = VisibleText::new(&text);
                let words = words.element(TextStyle::Text12, c.text, c);
                (words, format!("Check. {text}"))
            }
            (None, None) => {
                let text = "Run the check of the project when the work is done";
                (TextStyle::Text12.line(text, c.text), text.into())
            }
        };
        let note = match plan.command {
            // The third failed check is the last one, so the agent tries twice more.
            Some(_) if on => {
                "If it fails, the agent gets the error and tries again. 3 failed checks end the run."
            }
            None if known.is_none() => "",
            None if plan.form.check == Some(true) => {
                "This job asks for a check, and saving turns it off. To set a command, run this there:"
            }
            None => "To set one, run this there with your own command:",
            Some(_) => "Without a check, finished work is shown as “Finished, not checked”.",
        };
        let help = plan.command.is_none().then_some(known).flatten();
        div()
            .flex()
            .items_start()
            .gap(px(16.))
            .child(
                div()
                    .id("job-check-words")
                    .test_support()
                    .role(Role::Group)
                    .aria_label(format!("{label}. {note}"))
                    .flex_1()
                    .min_w_0()
                    .pt(px(4.))
                    .child(words)
                    .child(
                        TextStyle::Text12
                            .paragraph(note, c.text_faint, Spacing::Normal)
                            .mt(px(6.)),
                    )
                    .children(help.map(|(project, _)| CheckHelp(project.into()))),
            )
            .child(
                self.place(
                    Spot::Check,
                    Switch::new("job-check", label)
                        .selected(on)
                        .disabled(plan.held || plan.command.is_none())
                        .on_change(cx.listener(|page, on: &bool, _, cx| {
                            page.change(cx, |form| form.check = Some(*on));
                        })),
                )
                .flex_none(),
            )
    }

    fn result(&self, plan: &Plan, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let chosen = plan.form.result();
        let options = option_group("job-result", "Result").flex_wrap().children(
            [
                (JobResult::Commit, "job-commit", "Commit on its own branch"),
                (JobResult::PullRequest, "job-pull-request", "Pull request"),
            ]
            .map(|(result, id, label)| {
                OptionButton::new(id, label)
                    .radio()
                    .selected(chosen == result)
                    .disabled(plan.held)
                    .on_change(cx.listener(move |page, _, _, cx| {
                        page.change(cx, |form| {
                            form.pull_request = result == JobResult::PullRequest;
                        });
                    }))
            }),
        );
        let machine = plan.choices.machine;
        let machine = machine.map_or("the machine", |machine| &machine.name);
        let note = match chosen {
            JobResult::Commit => "Your main branch never changes by itself.".into(),
            // The app cannot look at this. The daemon does it when the job is saved.
            JobResult::PullRequest => format!(
                "Essorun pushes the branch and opens a pull request. {machine} needs GitHub’s \
                 program gh for that, signed in. Essorun looks at this when you save."
            ),
        };
        div()
            .child(self.place(Spot::Result, options))
            .child(spoken("job-result-note", &note, c.text_faint, c).mt(px(12.)))
    }

    /// The sentence about the next run, and the two buttons.
    fn end(&self, plan: &Plan, cx: &Context<Self>) -> Div {
        let c = colours(cx);
        let state = self.state.read(cx);
        let new = plan.job.is_none();
        let mut words: String = match &plan.when {
            Ok(when) => when::sentence(when, new, state.clock()),
            Err(Wrong::Over) => "It would never run.".into(),
            Err(_) => "Essorun does not know yet when it runs.".into(),
        };
        if plan.job.is_some_and(|job| job.info.active_run.is_some()) {
            words += " The run that is not over keeps the old settings.";
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                spoken("job-next", &words, c.text_quiet, c)
                    .min_w_0()
                    .flex_1()
                    .flex_basis(px(190.)),
            )
            .child(
                self.place(
                    Spot::End,
                    div()
                        .flex()
                        .gap(px(8.))
                        // A held key presses a button once.
                        .capture_key_down(|event, window, cx| {
                            if event.is_held
                                && matches!(event.keystroke.key.as_str(), "enter" | "space")
                            {
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        })
                        .child(
                            Button::new("cancel-job", "Cancel")
                                .disabled(plan.held)
                                .on_click(
                                    cx.listener(|page, _, window, cx| page.cancel(window, cx)),
                                ),
                        )
                        .child(
                            Button::new("save-job", "Save job")
                                .main()
                                .min_width(px(84.))
                                .disabled(plan.request.is_none())
                                .on_click(cx.listener(|page, _, window, cx| page.save(window, cx))),
                        ),
                )
                .flex_none(),
            )
    }

    fn question(&self, cx: &Context<Self>) -> DialogOverlay {
        let page = cx.weak_entity();
        let state = self.discard.clone();
        let title = match self.key {
            JobDraftKey::New(_) => "Discard this job?",
            JobDraftKey::Edit(_) => "Discard your changes?",
        };
        Dialog::new("discard-job", title, DialogWidth::Compact)
            .text("What you wrote and chose here will be gone.")
            .quiet("To keep it for later, close the tab instead.")
            .button(DialogButton::new("discard-job-now", "Discard").on_click(
                move |_, window, cx| {
                    state.update(cx, |dialog, cx| dialog.close(window, cx));
                    let _ = page.update(cx, |page, cx| page.put_away(cx));
                },
            ))
            .button(
                DialogButton::new("keep-job-form", "Keep editing")
                    .main()
                    .cancel(),
            )
            .overlay(&self.discard)
    }

    fn save_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "enter" || event.keystroke.modifiers != Modifiers::command() {
            return;
        }
        if self.menus.iter().any(|menu| menu.read(cx).is_open()) {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        let asks = self.discard.read(cx).is_open() || self.full_access.read(cx).is_open();
        if !event.is_held && !asks {
            self.save(window, cx);
        }
    }

    fn full_access_question(&self, plan: &Plan, cx: &Context<Self>) -> DialogOverlay {
        let page = cx.weak_entity();
        let agent = plan.choices.agent.map_or("The agent", |agent| &agent.name);
        save_with_full_access(agent, plan.choices.machine, move |window, cx| {
            let _ = page.update(cx, |page, cx| page.save_with_full_access(window, cx));
        })
        .overlay(&self.full_access)
    }
}

/// A text that the screen reader says again when it changes.
fn spoken(
    id: &'static str,
    text: &str,
    colour: Rgba,
    c: Colours,
) -> ObservedElement<Stateful<Div>> {
    let text = VisibleText::new(text);
    let label = text.accessible().clone();
    text.element(TextStyle::Text12, colour, c)
        .id(id)
        .test_support()
        .role(Role::Status)
        .aria_label(label)
}

/// A part of the form with its name on the left, or above it in a narrow part.
fn section(name: &'static str, down: f32, content: Div, cx: &App) -> Div {
    let c = colours(cx);
    div()
        .w_full()
        .flex()
        .flex_wrap()
        .gap_y(px(8.))
        .pb(px(20.))
        .border_b_1()
        .border_color(c.line)
        .child(
            div()
                .w(px(150.))
                .flex_none()
                .pt(px(down))
                .child(TextStyle::Text13Strong.line(name, c.text)),
        )
        .child(content.flex_1().flex_basis(px(280.)).min_w_0())
}

/// The command that gives a project its check.
#[derive(IntoElement)]
struct CheckHelp(String);

impl RenderOnce for CheckHelp {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let text = format!(
            "essorun project change {} --check \"npm test\"",
            quoted(&self.0)
        );
        let id = format!("job-check-{text}");
        let command = window.use_keyed_state(id, cx, |_, _| {
            CommandBox::new(
                "job-check-command",
                text,
                "Copy command",
                "Command copied",
                Kind::Box,
            )
        });
        div().mt(px(10.)).w_full().max_w(px(412.)).child(command)
    }
}

impl Render for JobFormPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_focus(window, cx);
        let next = self
            .plan(self.state.read(cx))
            .and_then(|plan| match plan.when.ok()?.next {
                when::Next::At(at) => Some(at),
                _ => None,
            });
        self.watch_time(next, cx);

        let state = self.state.read(cx);
        let c = colours(cx);
        let title = Self::caption(&self.key, state).title;
        let plan = self.plan(state);
        let status = self.status(plan.as_ref(), state, cx);
        let status = status.map(|status| self.place(Spot::Status, status).pt(px(15.)));
        let overlays = plan.as_ref().map(|plan| self.overlays(plan, cx));
        let body: Option<[AnyElement; 5]> = plan.as_ref().map(|plan| {
            [
                self.place(Spot::Task, self.message.clone())
                    .mt(px(14.))
                    .into_any_element(),
                section("Name", 5., self.name(plan, cx), cx)
                    .mt(px(26.))
                    .into_any_element(),
                section("When", 5., self.when(plan, cx), cx)
                    .pt(px(15.))
                    .into_any_element(),
                section("Check", 3., self.check(plan, cx), cx)
                    .pt(px(15.))
                    .into_any_element(),
                section("Result", 5., self.result(plan, cx), cx)
                    .pt(px(15.))
                    .into_any_element(),
            ]
        });
        let end = plan.as_ref().map(|plan| self.end(plan, cx).pt(px(15.)));
        let question = plan
            .as_ref()
            .filter(|_| self.full_access.read(cx).is_open())
            .map(|plan| self.full_access_question(plan, cx));
        div()
            .key_context("JobForm")
            .capture_key_down(cx.listener(Self::save_key))
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().h(relative(64. / 866.)).max_h(px(64.)).flex_none())
            .child(
                div()
                    .id("job-form-page")
                    .test_support()
                    .role(Role::ScrollView)
                    .aria_label(title.clone())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .items_center()
                    .px(px(14.))
                    .pb(px(14.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .capture_action(cx.listener(|page, _: &Paste, window, cx| {
                        refuse_files(&page.focus(cx), window, cx);
                    }))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(640.))
                            .flex_none()
                            .child(
                                div()
                                    .id("job-form-title")
                                    .test_support()
                                    .role(Role::Heading)
                                    .aria_label(title.clone())
                                    .child(TextStyle::Title20.line(title, c.text)),
                            )
                            .children(body.into_iter().flatten())
                            .children(status)
                            .children(end),
                    ),
            )
            .children(overlays.into_iter().flatten())
            .children(question)
            .when(self.discard.read(cx).is_open(), |page| {
                page.child(self.question(cx))
            })
    }
}
