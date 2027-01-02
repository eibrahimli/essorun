//! Choices shown for the project and the agents on its machines.

use essorun_core::api::{AgentStatus, Choice, Setting};
use essorun_desktop::{
    daemon::{Failure, MAC_NOT_RUNNING, MachineId},
    memory::NewSessionChoices,
    state::{AppState, MODEL, Machine, Project, REASONING},
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::pages) struct Target {
    pub project: String,
    pub machine: MachineId,
    pub agent: String,
    pub settings: BTreeMap<String, String>,
}

pub(in crate::pages) struct Choices<'a> {
    pub projects: Vec<Project<'a>>,
    pub project: Option<&'a str>,
    pub machines: Vec<&'a Machine>,
    pub machine: Option<&'a Machine>,
    pub agents: &'a [AgentStatus],
    pub agent: Option<&'a AgentStatus>,
    pub catalogue: &'a [Setting],
    pub model: Option<Value<'a>>,
    pub reasoning: Option<Value<'a>>,
    pub mode: Option<&'a str>,
    /// The machine cannot change, because a job belongs to it.
    pub fixed: bool,
    /// The user chose a model or a reasoning level for this agent, now or last time.
    pub chosen: bool,
    pub loading: bool,
    pub failure: Option<&'a Failure>,
    pub sign_in: Option<&'static str>,
    pub changes: Vec<String>,
}

pub(in crate::pages) struct Value<'a> {
    pub setting: &'a Setting,
    pub id: &'a str,
    pub name: &'a str,
    /// Otherwise it is only what the agent uses by itself.
    pub chosen: bool,
}

impl<'a> Choices<'a> {
    pub fn read(
        state: &'a AppState,
        project_wanted: Option<&str>,
        saved: &NewSessionChoices,
        last_agent: &str,
        remembered: &BTreeMap<String, BTreeMap<String, String>>,
        // The machine of a saved job. Its project and agent are never exchanged.
        fixed: Option<&MachineId>,
    ) -> Self {
        let mut projects = state.projects();
        if let Some(id) = fixed {
            projects.retain(|project| project.machines.iter().any(|m| &m.id == id));
        }
        let mut changes = Vec::new();
        let current = projects
            .iter()
            .find(|project| Some(project.name) == project_wanted)
            .or_else(|| projects.first().filter(|_| fixed.is_none()));
        let project = current.map(|project| project.name);
        let on = fixed.and_then(|id| state.machine(id));
        let known = fixed.is_none() || on.is_some_and(|machine| machine.status.is_some());
        if project_wanted.is_some() && project_wanted != project && known {
            changes.push("The previous project is no longer available.".into());
        }

        let machines = match fixed {
            Some(_) => on.into_iter().collect(),
            None => current.map_or_else(Vec::new, |project| project.machines.clone()),
        };
        let machine_wanted = saved
            .machine
            .as_ref()
            .or_else(|| state.default_machine().map(|m| &m.id));
        let machine = machine_for(&machines, machine_wanted);
        if let Some(wanted) = machine_wanted
            && let Some(chosen) = machine
            && &chosen.id != wanted
            && (saved.machine.is_some() || machines.iter().any(|m| &m.id == wanted))
        {
            changes.push(state.machine(wanted).map_or_else(
                || "The previous machine is no longer available.".into(),
                |before| match machine_problem(before) {
                    Some(reason) => reason,
                    None => format!("{} does not have this project.", before.name),
                },
            ));
        }

        let agents = machine
            .and_then(|m| m.status.as_ref())
            .map_or(&[][..], |s| s.agents.as_slice());
        let agent_wanted = saved.agent.as_deref().unwrap_or(last_agent);
        let agent = match fixed {
            Some(_) => agents.iter().find(|agent| agent.id == agent_wanted),
            None => agent_for(agents, agent_wanted),
        };
        if let Some(chosen) = agent
            && chosen.id != agent_wanted
            && chosen.problem.is_none()
        {
            let before = agents.iter().find(|agent| agent.id == agent_wanted);
            changes.push(before.map_or_else(
                || "The previous agent is no longer available.".into(),
                |before| format!("{} cannot start here.", before.name),
            ));
        }

        let ready = ready_pair(machine, agent);
        let result = ready.and_then(|(m, a)| state.agent_settings(&m.id, &a.id));
        let loading = ready
            .is_some_and(|(m, a)| result.is_none() || state.agent_settings_loading(&m.id, &a.id));
        let catalogue = result
            .and_then(|result| result.as_ref().ok())
            .map_or(&[][..], Vec::as_slice);
        let failure = result
            .and_then(|result| result.as_ref().err())
            .filter(|_| !loading);
        let sign_in = ready.and_then(|(m, a)| state.agent_settings_sign_in(&m.id, a));

        let chosen = agent.is_some_and(|agent| {
            [saved.settings.get(&agent.id), remembered.get(&agent.id)]
                .into_iter()
                .flatten()
                .any(|values| !values.is_empty())
        });
        let value = |kind, changes: &mut Vec<String>| {
            let agent = agent?;
            let setting = setting(catalogue, kind);
            let wanted = saved
                .settings
                .get(&agent.id)
                .and_then(|values| {
                    let own = || setting.and_then(|setting| values.get(&setting.id));
                    values.get(kind).or_else(own)
                })
                .or_else(|| {
                    remembered
                        .get(&agent.id)
                        .and_then(|values| values.get(setting.map_or(kind, |s| &s.id)))
                });
            let value = setting
                .filter(|setting| kind != REASONING || !setting.choices.is_empty())
                .map(|setting| select(setting, wanted.map(String::as_str)));
            if matches!(result, Some(Ok(_)))
                && wanted
                    .is_some_and(|wanted| value.as_ref().is_none_or(|value| wanted != value.id))
            {
                changes.push(
                    match kind {
                        MODEL => "The previous model is no longer offered here.",
                        _ => "The previous reasoning level is no longer offered here.",
                    }
                    .into(),
                );
            }
            value
        };
        let model = value(MODEL, &mut changes);
        let reasoning = value(REASONING, &mut changes);
        let mode = agent
            .zip(machine)
            .and_then(|(agent, machine)| machine.modes.get(&agent.id))
            .map(String::as_str);

        Self {
            projects,
            project,
            machines,
            machine,
            agents,
            agent,
            catalogue,
            model,
            reasoning,
            mode,
            fixed: fixed.is_some(),
            chosen,
            loading,
            failure,
            sign_in,
            changes,
        }
    }

    /// The pair for which models should be fetched.
    pub fn pair(&self) -> Option<(&'a Machine, &'a AgentStatus)> {
        ready_pair(self.machine, self.agent)
    }

    /// Builds the selection the user can send. An agent default needs no model list.
    pub fn target(&self) -> Option<Target> {
        let (machine, agent) = self.pair()?;
        if self.sign_in.is_some() || self.chosen && (self.loading || self.failure.is_some()) {
            return None;
        }
        let settings = [&self.model, &self.reasoning]
            .into_iter()
            .flatten()
            .filter(|value| value.chosen)
            .map(|value| (value.setting.id.clone(), value.id.to_owned()))
            .collect();
        Some(Target {
            project: self.project?.into(),
            machine: machine.id.clone(),
            agent: agent.id.clone(),
            settings,
        })
    }

    /// Asks for the models when they can be chosen and are not here yet.
    pub fn to_ask(&self) -> Option<(MachineId, String)> {
        let (machine, agent) = self.pair().filter(|_| self.failure.is_none())?;
        Some((machine.id.clone(), agent.id.clone()))
    }

    /// Why each agent that cannot start is not offered.
    pub fn agent_problems(&self) -> String {
        let reasons = self.agents.iter().filter_map(|agent| {
            let reason = agent.problem.as_ref()?;
            Some(format!("{} · {}", agent.name, reason))
        });
        reasons.collect::<Vec<_>>().join("\n")
    }

    /// What the user should know about the choices before they send them.
    pub fn note(&self, state: &AppState, words: &Words) -> Option<(&'static str, String)> {
        let agent = self.agent.map_or("The agent", |agent| &agent.name);
        Some(match () {
            _ if let Some(problem) = self.machine.and_then(machine_problem) => (
                "Machine unavailable",
                if self.fixed || self.machine.is_some_and(|machine| machine.is_this_mac()) {
                    problem
                } else {
                    format!("{problem} Choose an available machine.")
                },
            ),
            _ if self.projects.is_empty()
                && !state.machines().is_empty()
                && state
                    .machines()
                    .iter()
                    .all(|machine| machine.status.is_none()) =>
            {
                ("Waiting for projects…", String::new())
            }
            _ if self.projects.is_empty() => ("No projects yet", words.project.into()),
            _ if self.fixed && self.pair().is_none() => (
                "Agent unavailable",
                match self.agent {
                    Some(AgentStatus {
                        name,
                        problem: Some(problem),
                        ..
                    }) => format!("{name} · {problem}"),
                    _ => "This machine no longer has the agent of this job.".into(),
                },
            ),
            _ if self.pair().is_none() => (
                "No agents available",
                if self.agents.is_empty() {
                    "This machine has no agents ready to start.".into()
                } else {
                    self.agent_problems()
                },
            ),
            _ if self.chosen && self.loading => (
                "Checking your model…",
                format!("{agent} is asked whether it still offers it."),
            ),
            _ if self.loading => (
                "Loading models…",
                format!("You can keep writing while {agent} answers."),
            ),
            _ if let Some(failure) = self.failure => (
                "Models unavailable",
                if self.chosen {
                    format!("{failure} Open the model menu to try again.")
                } else {
                    format!(
                        "{failure} {} with the model that {agent} takes by itself.",
                        words.starts
                    )
                },
            ),
            _ if !self.changes.is_empty() => (
                "Choices updated",
                format!(
                    "{} Check the choices before {}.",
                    self.changes.join(" "),
                    words.sending
                ),
            ),
            _ => return None,
        })
    }
}

/// How [`Choices::note`] speaks about the thing that the user makes.
pub(in crate::pages) struct Words {
    pub project: &'static str,
    pub starts: &'static str,
    pub sending: &'static str,
}

pub(in crate::pages) fn machine_problem(machine: &Machine) -> Option<String> {
    (!machine.connected).then(|| {
        if machine.not_running() {
            MAC_NOT_RUNNING.into()
        } else if machine.is_this_mac() {
            machine
                .failure
                .as_ref()
                .map_or_else(|| "Connecting…".into(), ToString::to_string)
        } else {
            format!("{} is offline or asleep.", machine.name)
        }
    })
}

pub(in crate::pages) fn machine_for<'a>(
    machines: &[&'a Machine],
    wanted: Option<&MachineId>,
) -> Option<&'a Machine> {
    let preferred = machines
        .iter()
        .copied()
        .find(|machine| Some(&machine.id) == wanted);
    preferred
        .filter(|machine| machine.connected)
        .or_else(|| machines.iter().copied().find(|machine| machine.connected))
        .or(preferred)
        .or_else(|| machines.first().copied())
}

pub(in crate::pages) fn agent_for<'a>(
    agents: &'a [AgentStatus],
    wanted: &str,
) -> Option<&'a AgentStatus> {
    let preferred = agents.iter().find(|agent| agent.id == wanted);
    preferred
        .filter(|agent| agent.problem.is_none())
        .or_else(|| agents.iter().find(|agent| agent.problem.is_none()))
        .or(preferred)
        .or_else(|| agents.first())
}

fn ready_pair<'a>(
    machine: Option<&'a Machine>,
    agent: Option<&'a AgentStatus>,
) -> Option<(&'a Machine, &'a AgentStatus)> {
    Some((
        machine.filter(|m| m.connected)?,
        agent.filter(|a| a.problem.is_none())?,
    ))
}

pub(in crate::pages) fn setting<'a>(catalogue: &'a [Setting], kind: &str) -> Option<&'a Setting> {
    catalogue
        .iter()
        .find(|setting| setting.id == kind || setting.category.as_deref() == Some(kind))
}

pub(in crate::pages) fn select<'a>(setting: &'a Setting, wanted: Option<&str>) -> Value<'a> {
    let Some(wanted) = wanted else {
        return current_value(setting);
    };
    setting
        .choices
        .iter()
        .find(|choice| choice.id == wanted)
        .or_else(|| setting.choices.first())
        .map_or_else(
            || current_value(setting),
            |choice| Value {
                chosen: true,
                ..from_choice(setting, choice)
            },
        )
}

fn current_value(setting: &Setting) -> Value<'_> {
    setting
        .choices
        .iter()
        .find(|choice| choice.id == setting.current)
        .map_or_else(
            || Value {
                setting,
                id: &setting.current,
                name: "Agent default",
                chosen: false,
            },
            |choice| from_choice(setting, choice),
        )
}

fn from_choice<'a>(setting: &'a Setting, choice: &'a Choice) -> Value<'a> {
    Value {
        setting,
        id: &choice.id,
        name: &choice.name,
        chosen: false,
    }
}

/// Finds the project with the latest activity that still exists.
pub(in crate::pages) fn recent_project(state: &AppState) -> Option<String> {
    let projects = state.projects();
    state
        .machines()
        .iter()
        .flat_map(|machine| machine.sessions.values())
        .map(|row| &row.session.info)
        .filter(|session| {
            projects
                .iter()
                .any(|project| project.name == session.project)
        })
        .max_by_key(|session| session.changed.0)
        .map(|session| session.project.clone())
        .or_else(|| projects.first().map(|project| project.name.into()))
}
