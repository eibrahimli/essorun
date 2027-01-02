//! A failed start and the message the daemon kept.

use super::{AppState, Context, Delivery, Operation};
use crate::{
    conversation::{Block, Turn},
    daemon::Key,
    memory::{DraftKey, NewSessionChoices},
    tabs::{Place, Tab},
};
use essorun_core::{
    api::{AgentStatus, NewSession, Reply, SessionState, Setting},
    id::Id,
};
use std::collections::BTreeMap;

const SIGN_IN: &str = "You are not signed in to this agent on this machine. Sign in with the agent's own program first";
const INSTALL: &str = "essorun connectors install";

/// What happened before the user message reached the agent.
pub struct StartProblem<'a> {
    pub turn: usize,
    pub entry: u64,
    pub reason: &'a str,
    pub sign_in: bool,
    pub agent: bool,
    pub connector_missing: bool,
    pub command: Option<&'static str>,
}

impl AppState {
    pub fn start_problem(&self, key: &Key) -> Option<StartProblem<'_>> {
        let info = &self.session(key)?.session.info;
        if info.state != SessionState::Failed || info.run.is_some() {
            return None;
        }
        let history = &self.conversation(key)?.history;
        let rest = history.last_rest()?;
        if rest.state != SessionState::Failed
            || rest.number < info.newest
            || rest.number != history.newest()
        {
            return None;
        }
        let Turn::Agent(turn) = history.turns.last()? else {
            return None;
        };
        if !turn.tools.is_empty()
            || !turn.plan.is_empty()
            || turn
                .blocks
                .iter()
                .any(|block| !matches!(block, Block::Notice(_)))
        {
            return None;
        }
        let reason = failed_to_send(rest.reason.as_deref()?)?;
        let name = self
            .machine(&key.machine)
            .and_then(|machine| machine.status.as_ref())
            .and_then(|status| status.agents.iter().find(|agent| agent.id == info.agent))
            .map(|agent| agent.name.as_str());
        let (reason, agent, sign_in, connector) = start_reason(reason, name);
        let command = if connector {
            Some(INSTALL)
        } else if sign_in {
            sign_in_command(&info.agent)
        } else {
            reason
                .ends_with("Install the right ones with: essorun connectors install.")
                .then_some(INSTALL)
        };
        Some(StartProblem {
            turn: history.turns.len() - 1,
            entry: rest.number,
            reason,
            sign_in,
            agent,
            connector_missing: connector,
            command,
        })
    }

    /// Offers one other agent when it can receive the whole conversation.
    pub fn other_agent(&self, key: &Key, entry: u64) -> Option<&AgentStatus> {
        let problem = self.start_problem(key)?;
        let operation = self.operation(&Operation::RetryStart(key.clone(), entry));
        if problem.entry != entry
            || !problem.agent
            || !self.session(key)?.session.info.new_worktree
            || matches!(operation, Some(Delivery::Sending | Delivery::Sent))
            || self.other_starts.get(key) == Some(&entry)
        {
            return None;
        }
        let messages = self.conversation(key)?;
        let mut users = messages
            .history
            .turns
            .iter()
            .filter(|turn| matches!(turn, Turn::User { .. }));
        users.next()?;
        if messages.has_files || users.next().is_some() || messages.history.turns.iter().any(|turn| {
            matches!(turn, Turn::Agent(agent) if !agent.tools.is_empty() || !agent.plan.is_empty()
                || agent.blocks.iter().any(|block| !matches!(block, Block::Notice(_))))
        }) {
            return None;
        }
        let agent = &self.session(key)?.session.info.agent;
        let machine = self
            .machine(&key.machine)
            .filter(|machine| machine.connected)?;
        machine
            .status
            .as_ref()?
            .agents
            .iter()
            .find(|other| other.id != *agent && other.problem.is_none())
    }

    /// Retries the message of the failure still visible to the user.
    pub fn retry_start(&mut self, key: Key, entry: u64, cx: &mut Context<Self>) {
        if self
            .start_problem(&key)
            .is_some_and(|problem| problem.entry == entry)
            && self
                .machine(&key.machine)
                .is_some_and(|machine| machine.connected)
            && self.operation(&Operation::RetryStart(key.clone(), entry)) != Some(&Delivery::Sent)
        {
            self.retry_failed_start(key, entry, cx);
        }
    }

    /// Keeps a fresh draft before asking the other agent to start.
    pub fn start_with(&mut self, key: Key, entry: u64, agent: &str, cx: &mut Context<Self>) {
        if !self
            .other_agent(&key, entry)
            .is_some_and(|other| other.id == agent)
        {
            return;
        }
        let Some((part, index)) = self.tabs().location(&Tab::Session(key.clone())) else {
            return;
        };
        let Some(info) = self.session(&key).map(|row| &row.session.info) else {
            return;
        };
        let Some(message) = self.conversation(&key).and_then(|conversation| {
            conversation
                .history
                .turns
                .iter()
                .find_map(|turn| match turn {
                    Turn::User { text, .. } => Some(text.clone()),
                    _ => None,
                })
        }) else {
            return;
        };
        let id = Id::random();
        let mut request = NewSession {
            permission: None,
            id: id.clone(),
            project: info.project.clone(),
            agent: agent.into(),
            message,
            files: Vec::new(),
            new_worktree: true,
            settings: Default::default(),
        };
        self.other_starts.insert(key.clone(), entry);
        let draft = DraftKey::NewSession(id.clone());
        self.set_draft(draft.clone(), request.message.clone(), cx);
        self.remember_new_session_choices(
            &id,
            Some(request.project.clone()),
            NewSessionChoices {
                machine: Some(key.machine.clone()),
                agent: Some(agent.into()),
                ..Default::default()
            },
        );
        self.open_tab(Tab::NewSession(id.clone()), Place::At(part, index + 1), cx);
        let remembered = self
            .memory
            .agent_settings
            .get(agent)
            .cloned()
            .unwrap_or_default();
        if remembered.is_empty() {
            self.start(id, key.machine, request, cx);
            return;
        }
        let models = self
            .agent_settings(&key.machine, agent)
            .and_then(|result| result.as_ref().ok());
        if let Some(models) = models {
            request.settings = offered(remembered, models);
            self.start(id, key.machine, request, cx);
            return;
        }
        self.set_delivery(&draft, Delivery::Sending, cx);
        let task = self.settings_reply(&key.machine, request.agent.clone(), cx);
        cx.spawn(async move |entity, cx| {
            let reply = task.await;
            let _ = entity.update(cx, |state, cx| {
                if let Ok(Reply::Settings(models)) = reply {
                    request.settings = offered(remembered, &models);
                    state
                        .settings
                        .insert((key.machine.clone(), request.agent.clone()), Ok(models));
                }
                state.deliveries.retain(|(old, _)| old != &draft);
                state.start(id, key.machine, request, cx);
            });
        })
        .detach();
    }
}

fn offered(
    mut remembered: BTreeMap<String, String>,
    settings: &[Setting],
) -> BTreeMap<String, String> {
    remembered.retain(|id, value| {
        settings.iter().any(|setting| {
            &setting.id == id && setting.choices.iter().any(|choice| &choice.id == value)
        })
    });
    remembered
}

/// Recognises the daemon's agent errors in a failed turn's reason.
fn start_reason<'a>(reason: &'a str, name: Option<&str>) -> (&'a str, bool, bool, bool) {
    let checked = checked_reason(reason, name);
    let reason = checked.unwrap_or(reason);
    let lower = reason.to_ascii_lowercase();
    let sign_in = is_sign_in(reason);
    let connector = lower.starts_with("the connector is not installed in ");
    let agent = checked.is_some()
        || sign_in
        || connector
        || lower == "essorun does not know this agent."
        || lower.ends_with(" was not found. install it, or check that it is on your path.")
        || [
            "the agent could not be started: ",
            "the agent stopped unexpectedly",
            "the agent did not answer in time while essorun tried to ",
            "the agent cannot continue an earlier conversation",
            "the agent does not know this conversation any more",
            "the agent does not offer the ",
            "the agent is still working on the last message",
            "the mode of an agent belongs to its limits and cannot be changed",
            "the limits of the agent cannot be set: ",
            "the agent answered with an error: ",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix));
    (reason, agent, sign_in, connector)
}

/// Finds the sign-in command for an agent refusal.
pub(super) fn sign_in_for(reason: &str, agent: &AgentStatus) -> Option<&'static str> {
    if is_sign_in(checked_reason(reason, Some(&agent.name)).unwrap_or(reason)) {
        sign_in_command(&agent.id)
    } else {
        None
    }
}

fn checked_reason<'a>(reason: &'a str, name: Option<&str>) -> Option<&'a str> {
    name.and_then(|name| reason.strip_prefix(name))
        .and_then(|rest| rest.strip_prefix(" cannot work on this machine: "))
}

fn is_sign_in(reason: &str) -> bool {
    reason.trim_end_matches('.').eq_ignore_ascii_case(SIGN_IN)
}

fn sign_in_command(agent: &str) -> Option<&'static str> {
    match agent {
        "codex" => Some("codex login"),
        "claude-code" => Some("claude auth login"),
        _ => None,
    }
}

fn failed_to_send(text: &str) -> Option<&str> {
    const ONE: &str = "\" was not sent and still waits. It goes to the agent before your next one. Continue to send it now, or cancel to drop it.";
    const MANY: &str = ". They go to the agent before your next one. Continue to send them now, or cancel to drop them.";
    let reason = if let Some(text) = text.strip_suffix(ONE) {
        text.split_once(" The message \"")?.0
    } else {
        let (before, _) = text
            .strip_suffix(MANY)?
            .split_once(" messages were not sent and still wait: ")?;
        let (reason, count) = before.rsplit_once(' ')?;
        (count.parse::<usize>().ok()? > 1).then_some(reason)?
    };
    (!reason.is_empty()
        && !reason.starts_with("The agent answered with an error.")
        && !reason.starts_with("An attached file could not be read."))
    .then_some(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_settings_refusal_can_give_the_claude_code_login_command() {
        let agent = AgentStatus {
            permissions: Vec::new(),
            id: "claude-code".into(),
            name: "Claude Code".into(),
            problem: None,
        };
        assert_eq!(
            sign_in_for(
                "Claude Code cannot work on this machine: You are not signed in to this agent on this machine. Sign in with the agent's own program first.",
                &agent
            ),
            Some("claude auth login")
        );
        assert_eq!(sign_in_for("The agent did not answer.", &agent), None);
    }

    #[test]
    fn a_failure_while_working_is_not_a_failed_start() {
        let waiting = r#" The message "Later" was not sent and still waits. It goes to the agent before your next one. Continue to send it now, or cancel to drop it."#;
        assert_eq!(
            failed_to_send(&format!("The agent answered with an error.{waiting}")),
            None
        );
        assert_eq!(
            failed_to_send(&format!("The connector is missing.{waiting}")),
            Some("The connector is missing.")
        );
        assert_eq!(failed_to_send(SIGN_IN), None);
    }
    #[test]
    fn only_agent_failures_offer_a_change_of_agent() {
        for reason in [
            "The setup command failed with the code 1.",
            "The project does not exist any more.",
            "The project cannot be opened: HEAD has no branch.",
            "The project's folder has moved.",
            "The project's Git data overlaps Essorun's own folder.",
            "This project contains Essorun's own folder or is inside it.",
            "Git failed: fatal: not a git repository.",
            "No such file or directory (os error 2).",
        ] {
            assert!(!start_reason(reason, Some("Codex")).1, "{reason}");
        }
        for reason in [
            "Codex cannot work on this machine: the sandbox does not work.",
            "Essorun does not know this agent.",
            "Codex was not found. Install it, or check that it is on your PATH.",
            "The agent could not be started: permission denied.",
            "The agent stopped unexpectedly.",
            "The agent did not answer in time while Essorun tried to start it.",
            "The agent cannot continue an earlier conversation.",
            "The agent does not know this conversation any more.",
            "The agent does not offer the choice \"high\". This choice is taken back.",
            "The agent is still working on the last message.",
            "The mode of an agent belongs to its limits and cannot be changed.",
            "The limits of the agent cannot be set: no workspace.",
            "The agent answered with an error: login required.",
        ] {
            assert!(start_reason(reason, Some("Codex")).1, "{reason}");
        }
        assert!(start_reason(
            "You are not signed in to this agent on this machine. Sign in with the agent's own program first.",
            Some("Codex")
        ).2);
    }
}
