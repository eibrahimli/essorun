//! The menus that sit below the choices of a new session.

use super::{
    NewSessionPage,
    choices::{Choices, machine_problem, setting},
};
use essorun_blocks::{
    menu::{Menu, MenuOverlay, MenuRow, MenuSide},
    row_button::RowButton,
};
use essorun_desktop::{
    daemon::MachineId,
    state::{MODEL, REASONING},
};
use gpui_kit::{Context, Div, ParentElement, Styled, div, prelude::FluentBuilder as _, px};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Picker {
    Project,
    Machine,
    Agent,
    Model,
}

impl Picker {
    const ALL: [Self; 4] = [Self::Project, Self::Machine, Self::Agent, Self::Model];
}

pub(super) enum Pick {
    Project(String),
    Machine(MachineId),
    Agent(String),
    Setting(MachineId, String, &'static str, String),
    RetrySettings(MachineId, String),
}

impl NewSessionPage {
    pub(super) fn trigger(
        &self,
        picker: Picker,
        button: RowButton,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let menu = &self.menus[picker as usize];
        let menu_state = menu.clone();
        let button = button
            .open(menu.read(cx).is_open())
            .disabled(disabled)
            .on_click(move |_, window, cx| {
                menu_state.update(cx, |menu, cx| {
                    if menu.is_open() {
                        menu.close(window, cx);
                    } else {
                        menu.open_below(MenuSide::Left, px(6.), window, cx);
                    }
                });
            });
        let anchor = div().min_w_0().child(button);
        // The model menu starts to the left of the text in the drawing.
        menu.read(cx)
            .anchor(anchor.when(picker == Picker::Model, |anchor| {
                anchor.pl(px(18.)).min_w(px(138.5))
            }))
            .min_w_0()
            .when(picker == Picker::Model, |anchor| anchor.ml(px(-18.)))
    }

    pub(super) fn overlays(&self, choices: &Choices, cx: &Context<Self>) -> Vec<MenuOverlay> {
        Picker::ALL
            .into_iter()
            .filter_map(|picker| {
                let state = &self.menus[picker as usize];
                if !state.read(cx).is_open() {
                    return None;
                }
                let menu = match picker {
                    Picker::Project => self.project_menu(choices, cx),
                    Picker::Machine => self.machine_menu(choices, cx),
                    Picker::Agent => self.agent_menu(choices, cx),
                    Picker::Model => self.model_menu(choices, cx),
                };
                Some(menu.overlay(state))
            })
            .collect()
    }

    fn option(row: MenuRow, pick: Pick, cx: &Context<Self>) -> MenuRow {
        let page = cx.weak_entity();
        row.on_click(move |_, _, cx| {
            let _ = page.update(cx, |page, cx| page.pick(&pick, cx));
        })
    }

    fn project_menu(&self, choices: &Choices, cx: &Context<Self>) -> Menu {
        let mut menu =
            Menu::new("new-session-project-menu", "Projects", px(264.)).heading("Projects");
        for project in &choices.projects {
            let name = project.name.to_owned();
            let row = MenuRow::new(format!("new-project-{name}"), name.clone())
                .selected(Some(project.name) == choices.project);
            menu = menu.row(Self::option(row, Pick::Project(name), cx));
        }
        menu
    }

    fn machine_menu(&self, choices: &Choices, cx: &Context<Self>) -> Menu {
        let mut menu = Menu::new("new-session-machine-menu", "Machines", px(264.))
            .heading("Machines with this project");
        for machine in &choices.machines {
            let mut row = MenuRow::new(
                format!("new-machine-{}", machine.id.0),
                machine.name.clone(),
            )
            .selected(
                choices
                    .machine
                    .is_some_and(|current| current.id == machine.id),
            );
            if let Some(reason) = machine_problem(machine) {
                row = row.detail(reason).disabled(true);
            }
            menu = menu.row(Self::option(row, Pick::Machine(machine.id.clone()), cx));
        }
        menu
    }

    fn agent_menu(&self, choices: &Choices, cx: &Context<Self>) -> Menu {
        let mut menu = Menu::new("new-session-agent-menu", "Agents", px(264.))
            .heading("Agents on this machine");
        for agent in choices.agents {
            let mut row = MenuRow::new(format!("new-agent-{}", agent.id), agent.name.clone())
                .selected(choices.agent.is_some_and(|current| current.id == agent.id));
            if let Some(problem) = &agent.problem {
                row = row.detail(problem.clone()).disabled(true);
            }
            menu = menu.row(Self::option(row, Pick::Agent(agent.id.clone()), cx));
        }
        menu
    }

    fn model_menu(&self, choices: &Choices, cx: &Context<Self>) -> Menu {
        let mut menu = Menu::new("new-session-model-menu", "Model and reasoning", px(264.));
        let Some((machine, agent)) = choices.pair() else {
            return menu;
        };
        if choices.loading {
            return menu.heading("Loading models…");
        }
        if choices.failure.is_some() {
            return menu.heading("Models unavailable").row(Self::option(
                MenuRow::new("retry-models", "Try again"),
                Pick::RetrySettings(machine.id.clone(), agent.id.clone()),
                cx,
            ));
        }
        menu = menu.heading(format!(
            "Models that {} offers on {}",
            agent.name, machine.name
        ));
        if let Some(models) = setting(choices.catalogue, MODEL) {
            for model in &models.choices {
                let row = MenuRow::new(format!("new-model-{}", model.id), model.name.clone())
                    .selected(
                        choices
                            .model
                            .as_ref()
                            .is_some_and(|value| value.id == model.id),
                    );
                menu = menu.row(Self::option(
                    row,
                    Pick::Setting(
                        machine.id.clone(),
                        agent.id.clone(),
                        MODEL,
                        model.id.clone(),
                    ),
                    cx,
                ));
            }
        }
        if let Some(reasoning) =
            setting(choices.catalogue, REASONING).filter(|s| !s.choices.is_empty())
        {
            menu = menu.divider().heading("How much it thinks first");
            for level in &reasoning.choices {
                let mut row =
                    MenuRow::new(format!("new-reasoning-{}", level.id), level.name.clone())
                        .selected(
                            choices
                                .reasoning
                                .as_ref()
                                .is_some_and(|value| value.id == level.id),
                        );
                if reasoning.current == level.id {
                    row = row.note(format!("{}’s default", agent.name));
                }
                menu = menu.row(Self::option(
                    row,
                    Pick::Setting(
                        machine.id.clone(),
                        agent.id.clone(),
                        REASONING,
                        level.id.clone(),
                    ),
                    cx,
                ));
            }
        }
        menu
    }
}
