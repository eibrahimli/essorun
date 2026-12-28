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

const SIGN_IN: &str = "You are not signed in to this agent on this machine. Sign in with the agent's own program first.";
const INSTALL: &str = "essorun connectors install";

/// What happened before the user message reached the agent.
pub struct StartProblem<'a> {
    pub turn: usize,
    pub entry: u64,
    pub reason: &'a str,
    pub sign_in: bool,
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
        let prefix = self
            .machine(&key.machine)?
            .status
            .as_ref()?
            .agents
            .iter()
            .find(|agent| agent.id == info.agent)
            .map(|agent| format!("{} cannot work on this machine: ", agent.name));
        let reason = prefix
            .as_deref()
            .and_then(|prefix| reason.strip_prefix(prefix))
            .unwrap_or(reason);
        let sign_in = reason.eq_ignore_ascii_case(SIGN_IN);
        let command = if sign_in {
            match info.agent.as_str() {
                "codex" => Some("codex login"),
                "claude-code" => Some("claude auth login"),
                _ => None,
            }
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
            command,
        })
    }

    /// Offers one other agent when it can receive the whole conversation.
    pub fn other_agent(&self, key: &Key, entry: u64) -> Option<&AgentStatus> {
        let problem = self.start_problem(key)?;
        let operation = self.operation(&Operation::Continue(key.clone()));
        if problem.entry != entry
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
            && self.operation(&Operation::Continue(key.clone())) != Some(&Delivery::Sent)
        {
            self.continue_session(key, cx);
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
}
