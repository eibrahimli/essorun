//! What an agent tells us, in our own words. The rest of Essorun never sees
//! the types of the protocol library, so a change there stays in this crate.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use agent_client_protocol::v1::{Responder, schema as acp};
use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::mode::Mode;

/// One thing that happened in a conversation, in the order it happened.
#[derive(Debug)]
pub enum AgentEvent {
    /// Text of the user. Agents send it only when an old conversation is read again.
    UserText(String),
    /// A piece of the answer. Pieces belong together until another event comes.
    Text(String),
    /// A piece of the agent's own thinking.
    Thought(String),
    /// The agent uses a tool, or an earlier step changed. The newest state replaces the older one.
    Tool(ToolStep),
    /// The agent's list of what it plans to do: text and whether it is done.
    Plan(Vec<(String, bool)>),
    /// The models and other settings changed.
    Settings(Vec<Setting>),
    /// A message for the user that is not part of the conversation.
    Notice(String),
    /// The agent needs permission and waits.
    Permission(PermissionAsk),
    /// The agent finished its answer. All its other events came before this one.
    TurnEnded(TurnEnd),
    /// The program ended. No more events will come.
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnEnd {
    Done,
    Cancelled,
    /// The agent reached one of its own limits.
    LimitReached,
    /// The model refused to go on.
    Refused,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolStep {
    pub id: String,
    /// The programmatic name, separate from the title shown to the user.
    pub name: Option<String>,
    /// A short description, for example the command.
    pub title: Option<String>,
    /// `read`, `edit`, `execute` and so on.
    pub kind: Option<String>,
    pub state: Option<ToolState>,
    /// Files that the step reads or changes.
    pub files: Vec<PathBuf>,
    /// The output or the changed text. It replaces what came before.
    pub output: Option<String>,
    /// A new piece of output. It comes after what is already there.
    pub more_output: Option<String>,
    /// How a command ended. 0 means that it worked.
    pub exit: Option<i32>,
    /// The exact input of the tool as JSON, such as the full command.
    pub input: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolState {
    Waiting,
    Running,
    Done,
    Failed,
}

/// Something that the user can choose, such as the model. It comes from the
/// installed agent and never from a fixed list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    pub id: String,
    pub name: String,
    /// `mode`, `model`, `thought_level` or something of the agent's own.
    pub category: Option<String>,
    pub current: String,
    /// Empty for a switch, whose values are `true` and `false`.
    pub choices: Vec<Choice>,
}

impl Setting {
    /// The mode decides about the sandbox, so it is never offered to the user.
    pub(crate) fn is_mode(&self) -> bool {
        self.id == "mode" || self.category.as_deref() == Some("mode")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionKind {
    AllowOnce,
    RefuseOnce,
    RefuseAlways,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionChoice {
    pub id: String,
    pub name: String,
    pub kind: PermissionKind,
}

/// A question that the agent waits for. When it is dropped without an answer,
/// the agent is told "no".
#[derive(Debug)]
pub struct PermissionAsk {
    pub step: ToolStep,
    pub choices: Vec<PermissionChoice>,
    /// The prompt in progress when this question arrived for its conversation.
    pub turn: Option<u64>,
    responder: Option<Box<Responder<acp::RequestPermissionResponse>>>,
}

impl PermissionAsk {
    pub(crate) fn new(
        request: acp::RequestPermissionRequest,
        responder: Responder<acp::RequestPermissionResponse>,
        turn: Option<u64>,
    ) -> Self {
        // "Always allow" is left out: some agents then write a lasting rule into
        // the user's own settings, which also counts outside Essorun.
        let choices = request
            .options
            .into_iter()
            .filter_map(|option| {
                let kind = match option.kind {
                    acp::PermissionOptionKind::AllowOnce => PermissionKind::AllowOnce,
                    acp::PermissionOptionKind::RejectOnce => PermissionKind::RefuseOnce,
                    acp::PermissionOptionKind::RejectAlways => PermissionKind::RefuseAlways,
                    _ => return None,
                };
                Some(PermissionChoice {
                    id: option.option_id.0.to_string(),
                    name: option.name,
                    kind,
                })
            })
            .collect();
        Self {
            step: update_to_step(request.tool_call),
            choices,
            turn,
            responder: Some(Box::new(responder)),
        }
    }

    /// Answers with one of [`Self::choices`]. An unknown id counts as "no".
    pub fn choose(mut self, id: &str) {
        if self.choices.iter().any(|choice| choice.id == id) {
            self.send(acp::RequestPermissionOutcome::Selected(
                acp::SelectedPermissionOutcome::new(id.to_owned()),
            ));
        } else {
            self.refuse();
        }
    }

    /// Says yes to this one request, never to later ones.
    pub fn allow_once(mut self) -> bool {
        let id = self.first(PermissionKind::AllowOnce);
        match id {
            Some(id) => {
                self.send(acp::RequestPermissionOutcome::Selected(
                    acp::SelectedPermissionOutcome::new(id),
                ));
                true
            }
            None => {
                self.refuse();
                false
            }
        }
    }

    pub fn refuse(mut self) {
        self.say_no();
    }

    fn first(&self, kind: PermissionKind) -> Option<String> {
        let mut choices = self.choices.iter();
        Some(choices.find(|choice| choice.kind == kind)?.id.clone())
    }

    fn say_no(&mut self) {
        let id = self
            .first(PermissionKind::RefuseOnce)
            .or_else(|| self.first(PermissionKind::RefuseAlways));
        self.send(match id {
            Some(id) => {
                acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(id))
            }
            None => acp::RequestPermissionOutcome::Cancelled,
        });
    }

    fn send(&mut self, outcome: acp::RequestPermissionOutcome) {
        if let Some(responder) = self.responder.take() {
            // This fails only when the agent is already gone.
            let _ = responder.respond(acp::RequestPermissionResponse::new(outcome));
        }
    }
}

impl Drop for PermissionAsk {
    fn drop(&mut self) {
        self.say_no();
    }
}

/// Watches over the mode of an agent and over the message that it works on.
///
/// The mode decides about the sandbox. When an agent reports a wider mode than
/// the one that we set, it is killed at once.
pub(crate) struct Guard {
    pid: i32,
    state: Mutex<GuardState>,
}

struct GuardState {
    mode: Mode,
    /// False until our mode is set. Before that, no message can be sent.
    on: bool,
    narrowed: bool,
    busy: bool,
    turn: u64,
    prompting: Option<String>,
}

impl Guard {
    pub fn new(mode: Mode, pid: i32) -> Self {
        Self {
            pid,
            state: Mutex::new(GuardState {
                mode,
                on: false,
                narrowed: false,
                busy: false,
                turn: 0,
                prompting: None,
            }),
        }
    }

    pub fn mode(&self) -> Mode {
        self.state().mode
    }

    /// The user chose another mode. Call it before the agent hears of a wider
    /// one, and after it took a narrower one.
    pub fn change(&self, mode: Mode) {
        self.state().mode = mode;
    }

    fn state(&self) -> MutexGuard<'_, GuardState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Our mode is set now.
    pub fn start(&self) {
        let mut state = self.state();
        state.on = true;
        state.narrowed = false;
    }

    pub fn was_narrowed(&self) -> bool {
        self.state().narrowed
    }

    /// False when the agent is still busy with another message.
    pub fn begin(&self) -> bool {
        !std::mem::replace(&mut self.state().busy, true)
    }

    pub fn end(&self) {
        let mut state = self.state();
        state.busy = false;
        state.prompting = None;
    }

    pub fn prompt(&self, session: &str) -> u64 {
        let mut state = self.state();
        state.turn += 1;
        state.prompting = Some(session.into());
        state.turn
    }

    pub fn turn_of(&self, session: &str) -> Option<u64> {
        let state = self.state();
        (state.prompting.as_deref() == Some(session)).then_some(state.turn)
    }

    pub fn check_settings(&self, settings: &[Setting]) -> bool {
        let mode = settings.iter().find(|setting| setting.is_mode());
        mode.is_none_or(|mode| self.check(&mode.current))
    }

    /// False when the agent has more freedom than we gave it. Then it is
    /// already killed.
    fn check(&self, mode: &str) -> bool {
        let mut state = self.state();
        if !state.on || mode == state.mode.id {
            return true;
        }
        if state.mode.allows(mode) {
            state.narrowed = true;
            return true;
        }
        // The connector is the leader of its group and not collected yet, so
        // the number cannot belong to another program.
        let _ = killpg(Pid::from_raw(self.pid), Signal::SIGKILL);
        false
    }
}

/// Where the events of one agent go. A closed receiver is not an error.
#[derive(Clone)]
pub(crate) struct Events {
    pub sender: mpsc::UnboundedSender<AgentEvent>,
    pub guard: Arc<Guard>,
}

impl Events {
    pub fn send(&self, event: AgentEvent) {
        let _ = self.sender.send(event);
    }

    fn stopped_for_its_mode(&self) {
        self.send(AgentEvent::Notice(
            "The agent changed its own limits, so Essorun stopped it.".into(),
        ));
    }

    pub fn update(&self, update: acp::SessionUpdate) {
        let event = match update {
            acp::SessionUpdate::UserMessageChunk(chunk) => {
                AgentEvent::UserText(content_text(chunk.content))
            }
            acp::SessionUpdate::AgentMessageChunk(chunk) => {
                let text = content_text(chunk.content);
                // Gemini CLI writes a new mode into its answer.
                let mode = text.strip_prefix("[MODE_UPDATE] ");
                if let Some(mode) = mode.filter(|_| self.guard.mode().is_gemini()) {
                    if !self.guard.check(mode) {
                        self.stopped_for_its_mode();
                    }
                    return;
                }
                AgentEvent::Text(text)
            }
            acp::SessionUpdate::AgentThoughtChunk(chunk) => {
                AgentEvent::Thought(content_text(chunk.content))
            }
            acp::SessionUpdate::ToolCall(call) => AgentEvent::Tool(ToolStep {
                id: call.tool_call_id.0.to_string(),
                name: call.name,
                title: Some(call.title),
                kind: Some(tool_kind(call.kind)),
                state: Some(tool_state(call.status)),
                files: call.locations.into_iter().map(|at| at.path).collect(),
                output: tool_output(call.content),
                more_output: terminal_output(call.meta.as_ref()),
                exit: terminal_exit(call.meta.as_ref())
                    .or_else(|| raw_exit(call.raw_output.as_ref())),
                input: call.raw_input.map(|input| input.to_string()),
            }),
            acp::SessionUpdate::ToolCallUpdate(update) => AgentEvent::Tool(update_to_step(update)),
            acp::SessionUpdate::Plan(plan) => AgentEvent::Plan(
                plan.entries
                    .into_iter()
                    .map(|entry| {
                        let done = entry.status == acp::PlanEntryStatus::Completed;
                        (entry.content, done)
                    })
                    .collect(),
            ),
            acp::SessionUpdate::ConfigOptionUpdate(update) => {
                let mut settings = settings(update.config_options);
                if !self.guard.check_settings(&settings) {
                    return self.stopped_for_its_mode();
                }
                settings.retain(|setting| !setting.is_mode());
                AgentEvent::Settings(settings)
            }
            acp::SessionUpdate::CurrentModeUpdate(update) => {
                if !self.guard.check(&update.current_mode_id.0) {
                    self.stopped_for_its_mode();
                }
                return;
            }
            acp::SessionUpdate::Notice(notice) => AgentEvent::Notice(match notice.description {
                Some(description) => format!("{}: {description}", notice.title),
                None => notice.title,
            }),
            _ => return,
        };
        self.send(event);
    }
}

pub(crate) fn update_to_step(update: acp::ToolCallUpdate) -> ToolStep {
    let fields = update.fields;
    ToolStep {
        id: update.tool_call_id.0.to_string(),
        name: fields.name,
        title: fields.title,
        kind: fields.kind.map(tool_kind),
        state: fields.status.map(tool_state),
        files: fields
            .locations
            .unwrap_or_default()
            .into_iter()
            .map(|at| at.path)
            .collect(),
        output: fields.content.and_then(tool_output),
        more_output: terminal_output(update.meta.as_ref()),
        exit: terminal_exit(update.meta.as_ref()).or_else(|| raw_exit(fields.raw_output.as_ref())),
        input: fields.raw_input.map(|input| input.to_string()),
    }
}

/// Lists what the user can choose. Kinds that we do not know are left out.
pub(crate) fn settings(options: Vec<acp::SessionConfigOption>) -> Vec<Setting> {
    options
        .into_iter()
        .filter_map(|option| {
            let (current, choices) = match option.kind {
                acp::SessionConfigKind::Select(select) => {
                    let choices = match select.options {
                        acp::SessionConfigSelectOptions::Ungrouped(options) => options,
                        acp::SessionConfigSelectOptions::Grouped(groups) => {
                            groups.into_iter().flat_map(|group| group.options).collect()
                        }
                        _ => return None,
                    };
                    let choices = choices
                        .into_iter()
                        .map(|choice| Choice {
                            id: choice.value.0.to_string(),
                            name: choice.name,
                        })
                        .collect();
                    (select.current_value.0.to_string(), choices)
                }
                acp::SessionConfigKind::Boolean(switch) => {
                    (switch.current_value.to_string(), Vec::new())
                }
                _ => return None,
            };
            Some(Setting {
                id: option.id.0.to_string(),
                name: option.name,
                category: option.category.map(as_word),
                current,
                choices,
            })
        })
        .collect()
}

fn tool_kind(kind: acp::ToolKind) -> String {
    as_word(kind)
}

fn tool_state(status: acp::ToolCallStatus) -> ToolState {
    match status {
        acp::ToolCallStatus::InProgress => ToolState::Running,
        acp::ToolCallStatus::Completed => ToolState::Done,
        acp::ToolCallStatus::Failed => ToolState::Failed,
        _ => ToolState::Waiting,
    }
}

fn tool_output(content: Vec<acp::ToolCallContent>) -> Option<String> {
    let parts: Vec<String> = content
        .into_iter()
        .filter_map(|part| match part {
            acp::ToolCallContent::Content(content) => Some(content_text(content.content)),
            acp::ToolCallContent::Diff(diff) => {
                Some(format!("{}\n{}", diff.path.display(), diff.new_text))
            }
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

/// Asks for the output of a command piece by piece, and for its exit code. This
/// is not a part of the protocol itself. Without it, the connector of Claude Code
/// sends the output as a text to show, and no exit code at all.
pub(crate) fn output_in_pieces() -> acp::Meta {
    acp::Meta::from_iter([("terminal_output_delta".into(), true.into())])
}

/// Where both connectors send it after [`output_in_pieces`].
fn terminal_output(meta: Option<&acp::Meta>) -> Option<String> {
    let data = meta?.get("terminal_output_delta")?.get("data")?;
    data.as_str().map(str::to_owned)
}

fn terminal_exit(meta: Option<&acp::Meta>) -> Option<i32> {
    let code = meta?.get("terminal_exit")?.get("exit_code")?;
    code.as_i64().and_then(|code| i32::try_from(code).ok())
}

/// Where Antigravity CLI and OpenCode send it.
fn raw_exit(output: Option<&serde_json::Value>) -> Option<i32> {
    let output = output?;
    let code = output.get("exit_code");
    let code = code.or_else(|| output.get("metadata")?.get("exit"))?;
    code.as_i64().and_then(|code| i32::try_from(code).ok())
}

fn content_text(content: acp::ContentBlock) -> String {
    match content {
        acp::ContentBlock::Text(text) => text.text,
        acp::ContentBlock::ResourceLink(link) => link.uri,
        acp::ContentBlock::Image(_) => "[image]".into(),
        acp::ContentBlock::Audio(_) => "[sound]".into(),
        _ => "[other content]".into(),
    }
}

/// The word that the protocol itself uses for a value.
fn as_word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => word,
        _ => "other".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// These answers come from the real agents.
    #[test]
    fn every_agent_tells_how_a_command_ended() {
        let exit = |output| raw_exit(Some(&output));
        assert_eq!(exit(json!({"output": "no\r\n", "exit_code": 1})), Some(1));
        let opencode = json!({"metadata": {"status": "completed", "truncated": false, "exit": 3}});
        assert_eq!(exit(opencode), Some(3));
        assert_eq!(exit(json!({"metadata": {"truncated": false}})), None);
        assert_eq!(exit(json!({})), None);
        assert_eq!(exit(json!("text")), None);
        assert_eq!(raw_exit(None), None);
    }
}
