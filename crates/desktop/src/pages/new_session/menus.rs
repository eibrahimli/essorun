//! The menus that sit below the choices of a new session or a job.

use super::{
    NewSessionPage,
    choices::{Choices, machine_problem, setting},
};
use essorun_blocks::{
    menu::{Menu, MenuOverlay, MenuRow, MenuSide, MenuState},
    row_button::RowButton,
};
use essorun_desktop::{
    daemon::MachineId,
    memory::NewSessionChoices,
    state::{MODEL, REASONING},
};
use gpui_kit::{
    App, ClickEvent, Context, Div, Entity, ParentElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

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

pub(in crate::pages) enum Pick {
    Project(String),
    Machine(MachineId),
    Agent(String),
    Setting(MachineId, String, &'static str, String),
    RetrySettings(MachineId, String),
}

/// A page whose choices open these menus.
pub(in crate::pages) trait Picks: Sized + 'static {
    fn pick(&mut self, pick: &Pick, cx: &mut Context<Self>);
}

impl Choices<'_> {
    /// Writes a pick down. `false` when it is not offered any more.
    pub fn take(
        &self,
        pick: &Pick,
        project: &mut Option<String>,
        picks: &mut NewSessionChoices,
    ) -> bool {
        match pick {
            Pick::Project(name) if self.projects.iter().any(|project| project.name == name) => {
                *project = Some(name.clone());
            }
            Pick::Machine(id) if self.machines.iter().any(|m| &m.id == id && m.connected) => {
                picks.machine = Some(id.clone());
            }
            Pick::Agent(id)
                if self
                    .agents
                    .iter()
                    .any(|a| &a.id == id && a.problem.is_none()) =>
            {
                picks.agent = Some(id.clone());
            }
            Pick::Setting(machine, agent, kind, value)
                if self.is_pair(machine, agent)
                    && setting(self.catalogue, kind)
                        .is_some_and(|setting| setting.choices.iter().any(|v| &v.id == value)) =>
            {
                picks
                    .settings
                    .entry(agent.clone())
                    .or_default()
                    .insert(kind.to_string(), value.clone());
            }
            _ => return false,
        }
        true
    }

    /// Whether the models of this agent can be asked for again.
    pub fn can_retry(&self, machine: &MachineId, agent: &str) -> bool {
        self.failure.is_some() && self.is_pair(machine, agent)
    }

    fn is_pair(&self, machine: &MachineId, agent: &str) -> bool {
        self.pair()
            .is_some_and(|(m, a)| &m.id == machine && a.id == agent)
    }
}

/// Opens the menu below its control, or closes it.
pub(in crate::pages) fn toggle(
    menu: &Entity<MenuState>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
    let menu = menu.clone();
    move |_, window, cx| {
        menu.update(cx, |menu, cx| {
            if menu.is_open() {
                menu.close(window, cx);
            } else {
                menu.open_below(MenuSide::Left, px(6.), window, cx);
            }
        });
    }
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
        let button = button
            .open(menu.read(cx).is_open())
            .disabled(disabled)
            .on_click(toggle(menu));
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
                    Picker::Project => project_menu(choices, cx),
                    Picker::Machine => machine_menu(choices, cx),
                    Picker::Agent => agent_menu(choices, cx),
                    Picker::Model => model_menu(choices, cx),
                };
                Some(menu.overlay(state))
            })
            .collect()
    }
}

fn option<P: Picks>(row: MenuRow, pick: Pick, cx: &Context<P>) -> MenuRow {
    let page = cx.weak_entity();
    row.on_click(move |_, _, cx| {
        let _ = page.update(cx, |page, cx| page.pick(&pick, cx));
    })
}

pub(in crate::pages) fn project_menu<P: Picks>(choices: &Choices, cx: &Context<P>) -> Menu {
    let mut menu = Menu::new("new-session-project-menu", "Projects", px(264.)).heading("Projects");
    for project in &choices.projects {
        let name = project.name.to_owned();
        let row = MenuRow::new(format!("new-project-{name}"), name.clone())
            .selected(Some(project.name) == choices.project);
        menu = menu.row(option(row, Pick::Project(name), cx));
    }
    menu
}

pub(in crate::pages) fn machine_menu<P: Picks>(choices: &Choices, cx: &Context<P>) -> Menu {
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
        menu = menu.row(option(row, Pick::Machine(machine.id.clone()), cx));
    }
    menu
}

pub(in crate::pages) fn agent_menu<P: Picks>(choices: &Choices, cx: &Context<P>) -> Menu {
    let mut menu =
        Menu::new("new-session-agent-menu", "Agents", px(264.)).heading("Agents on this machine");
    for agent in choices.agents {
        let mut row = MenuRow::new(format!("new-agent-{}", agent.id), agent.name.clone())
            .selected(choices.agent.is_some_and(|current| current.id == agent.id));
        if let Some(problem) = &agent.problem {
            row = row.detail(problem.clone()).disabled(true);
        }
        menu = menu.row(option(row, Pick::Agent(agent.id.clone()), cx));
    }
    menu
}

/// Models, and below them how much the agent thinks.
pub(in crate::pages) fn model_menu<P: Picks>(choices: &Choices, cx: &Context<P>) -> Menu {
    let menu = Menu::new("new-session-model-menu", "Model and reasoning", px(264.));
    offered(menu, choices, &[MODEL, REASONING], cx)
}

/// Adds the values of some settings, or why there are none.
pub(in crate::pages) fn offered<P: Picks>(
    mut menu: Menu,
    choices: &Choices,
    kinds: &[&'static str],
    cx: &Context<P>,
) -> Menu {
    let Some((machine, agent)) = choices.pair() else {
        return menu;
    };
    if choices.loading {
        return menu.heading("Loading models…");
    }
    if choices.failure.is_some() {
        return menu.heading("Models unavailable").row(option(
            MenuRow::new("retry-models", "Try again"),
            Pick::RetrySettings(machine.id.clone(), agent.id.clone()),
            cx,
        ));
    }
    let pick =
        |kind, id: &String| Pick::Setting(machine.id.clone(), agent.id.clone(), kind, id.clone());
    if kinds.contains(&MODEL) {
        menu = menu.heading(format!(
            "Models that {} offers on {}",
            agent.name, machine.name
        ));
        let current = choices.model.as_ref().map(|value| value.id);
        for model in setting(choices.catalogue, MODEL).map_or(&[][..], |models| &models.choices) {
            let row = MenuRow::new(format!("new-model-{}", model.id), model.name.clone())
                .selected(current == Some(model.id.as_str()));
            menu = menu.row(option(row, pick(MODEL, &model.id), cx));
        }
    }
    let reasoning = setting(choices.catalogue, REASONING).filter(|s| !s.choices.is_empty());
    if let Some(reasoning) = reasoning.filter(|_| kinds.contains(&REASONING)) {
        if kinds.len() > 1 {
            menu = menu.divider();
        }
        menu = menu.heading("How much it thinks first");
        let current = choices.reasoning.as_ref().map(|value| value.id);
        for level in &reasoning.choices {
            let mut row = MenuRow::new(format!("new-reasoning-{}", level.id), level.name.clone())
                .selected(current == Some(level.id.as_str()));
            if reasoning.current == level.id {
                row = row.note(format!("{}’s default", agent.name));
            }
            menu = menu.row(option(row, pick(REASONING, &level.id), cx));
        }
    }
    menu
}
