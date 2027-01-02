//! One running agent and the conversation with it.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_client_protocol::{
    Agent as AgentRole, ByteStreams, Client, ErrorCode, UntypedMessage, is_connection_terminated,
    is_incoming_transport_closed, on_receive_notification, on_receive_request,
    schema::ProtocolVersion,
    v1::{ConnectionTo, schema as acp},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use essorun_core::permission::Permission;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::{
    AgentCommand, AgentEvent, AgentKind, Choice, Error, OpenedSession, PermissionAsk, Result,
    SessionLimits, Setting, StopReport, TurnEnd, clean_environment,
    event::{Events, Guard, output_in_pieces, settings},
    fence,
    mode::{self, Mode},
    own::{self, FENCED, Own},
    process::Running,
    session,
};

/// Starting an agent loads a lot from disk, also on a small server.
const START: Duration = Duration::from_secs(60);
const ASK: Duration = Duration::from_secs(60);
/// How long a connector may take to end by itself after we close its input.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct StartOptions {
    pub kind: AgentKind,
    /// What the agent may do without asking. [`AgentKind::usual_permission`] when
    /// nobody chose anything.
    pub permission: Permission,
    pub limits: SessionLimits,
    /// A folder in which the agent keeps what it needs for all sessions. It
    /// must always be the same one, because the conversations are in it.
    pub state: PathBuf,
    /// The text of [`AgentKind::rules_file`]. Take it from a commit and not from
    /// the workspace, where an earlier agent could have changed it or made it a
    /// link to a hidden file.
    pub rules: Option<String>,
}

/// What the agent says that it can do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentFeatures {
    pub version: Option<String>,
    /// Continue a conversation without sending the history again.
    pub can_resume: bool,
    /// Continue a conversation and send the whole history again.
    pub can_load: bool,
    pub can_close: bool,
    /// Delete the agent's own copy of a conversation.
    pub can_delete: bool,
    pub accepts_images: bool,
}

pub enum PromptFile {
    Image {
        bytes: Vec<u8>,
        mime_type: &'static str,
    },
    Link {
        name: String,
        path: PathBuf,
    },
}

impl PromptFile {
    fn block(self) -> acp::ContentBlock {
        match self {
            Self::Image { bytes, mime_type } => {
                acp::ContentBlock::Image(acp::ImageContent::new(STANDARD.encode(bytes), mime_type))
            }
            Self::Link { name, path } => {
                // Both connectors display the link as text. Escape the label
                // and encode the file URI independently.
                let name = name.replace('[', "\\[").replace(']', "\\]");
                acp::ContentBlock::ResourceLink(acp::ResourceLink::new(name, file_uri(&path)))
            }
        }
    }
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").expect("writing to a string works");
        }
    }
    uri
}

/// A running agent. Call [`Agent::stop`] at the end. When it is only dropped,
/// everything is killed at once.
pub struct Agent {
    kind: AgentKind,
    permission: Permission,
    limits: SessionLimits,
    rules: Option<String>,
    /// The folder of an agent that works in one of ours.
    own: Option<Own>,
    /// The models of an agent that does not offer them as a setting.
    models: Mutex<Option<Setting>>,
    /// The mode is a setting with this name. Otherwise it is set in another way.
    mode_setting: Option<String>,
    deleted: AtomicBool,
    connection: ConnectionTo<AgentRole>,
    features: AgentFeatures,
    session: Option<String>,
    events: Events,
    hang_up: Option<oneshot::Sender<()>>,
    line: JoinHandle<()>,
    running: Running,
    /// The last one, so that the agent is gone before.
    covers: Option<fence::Covers>,
}

impl Agent {
    /// Starts the connector and greets it. The events come in order.
    pub async fn start(
        command: &AgentCommand,
        options: StartOptions,
    ) -> Result<(Self, mpsc::UnboundedReceiver<AgentEvent>)> {
        let mut environment = clean_environment();
        environment.extend(command.env.iter().cloned());
        let home = session::Home::prepare(options.kind, &options.state, &environment)?;
        let limits = options.limits.checked(options.kind, &home)?;
        let permission = options.permission;
        let mode = Mode::of(options.kind, permission, &limits);
        let mode = mode.ok_or_else(|| no_permission(permission))?;
        let rules = options.rules.as_deref();
        let mut extra = session::environment(options.kind, permission, &limits, rules, &home);
        let (mut command, mut own, mut covers) = (command.clone(), None, None);
        if options.kind.needs_fence() {
            let new = Own::prepare(&options, &limits, &home.user)?;
            command.args.extend(new.args.iter().cloned());
            extra.extend(new.env.iter().cloned());
            if permission != Permission::FullAccess {
                let plan = fence::Plan {
                    limits: &limits,
                    own: &new,
                    closed: home.closed(&options.state),
                    starts: options.state.join(FENCED).join("starts"),
                    also_open: open_for_tests(&command),
                };
                covers = Some(fence::around(&mut command, &plan)?);
            }
            own = Some(new);
        }
        let (running, stdin, stdout) =
            Running::start(&command, &limits.workspace, &limits.temp, &extra)?;
        let (sender, receiver) = mpsc::unbounded_channel();
        let events = Events {
            sender,
            guard: Arc::new(Guard::new(mode, running.pid())),
        };
        let (hang_up, hung_up) = oneshot::channel::<()>();
        let (ready, connected) = oneshot::channel();
        let transport = ByteStreams::new(stdin.compat_write(), stdout.compat());
        let line = tokio::spawn({
            let updates = events.clone();
            let asks = events.clone();
            let end = events.clone();
            async move {
                // An error here means that the agent is gone. Everyone who
                // waits for an answer is told so by the library.
                let _ = Client
                    .v1()
                    .name("essorun")
                    .on_receive_notification(
                        async move |note: acp::SessionNotification, _| {
                            updates.update(note.update);
                            Ok(())
                        },
                        on_receive_notification!(),
                    )
                    .on_receive_request(
                        async move |request: acp::RequestPermissionRequest, responder, _| {
                            let turn = asks.guard.turn_of(&request.session_id.0);
                            let ask = PermissionAsk::new(request, responder, turn);
                            asks.send(AgentEvent::Permission(ask));
                            Ok(())
                        },
                        on_receive_request!(),
                    )
                    .connect_with(
                        transport,
                        async move |connection: ConnectionTo<AgentRole>| {
                            let _ = ready.send(connection.clone());
                            tokio::select! {
                                _ = hung_up => {}
                                _ = connection.incoming_closed() => {}
                            }
                            Ok(())
                        },
                    )
                    .await;
                end.send(AgentEvent::Gone);
            }
        });
        let connection = connected.await.map_err(|_| Error::Stopped {
            stderr: running.stderr(),
        })?;
        let mut agent = Self {
            kind: options.kind,
            permission,
            limits,
            rules: options.rules,
            own,
            models: Mutex::default(),
            mode_setting: None,
            deleted: AtomicBool::new(false),
            connection,
            features: AgentFeatures::default(),
            session: None,
            events,
            hang_up: Some(hang_up),
            line,
            running,
            covers,
        };
        agent.features = agent.greet().await?;
        Ok((agent, receiver))
    }

    async fn greet(&mut self) -> Result<AgentFeatures> {
        let me = acp::Implementation::new("essorun", env!("CARGO_PKG_VERSION"));
        let request = acp::InitializeRequest::new(ProtocolVersion::V1)
            .client_info(me)
            .client_capabilities(acp::ClientCapabilities::new().meta(output_in_pieces()));
        let answer = self
            .wait(
                START,
                "start it",
                self.connection.send_request(request).block_task(),
            )
            .await?;
        let can = answer.agent_capabilities;
        Ok(AgentFeatures {
            version: answer.agent_info.map(|info| info.version),
            can_resume: can.session_capabilities.resume.is_some(),
            can_load: can.load_session,
            can_close: can.session_capabilities.close.is_some(),
            // The folder of the session can always be deleted.
            can_delete: can.session_capabilities.delete.is_some() || self.own.is_some(),
            accepts_images: can.prompt_capabilities.image,
        })
    }

    pub fn features(&self) -> &AgentFeatures {
        &self.features
    }

    /// The process number of the connector, which also leads its group.
    pub fn pid(&self) -> i32 {
        self.running.pid()
    }

    /// The last lines that the connector wrote as errors. After
    /// [`AgentEvent::Gone`] they are the best hint why it ended. They can hold
    /// private text, so they are only for the user and never for a log.
    pub async fn stderr(&self) -> String {
        if is_over(&self.connection) {
            self.running.stderr_at_the_end().await
        } else {
            self.running.stderr()
        }
    }

    /// True when no program of the agent can hide from [`Agent::stop`].
    pub fn is_caged(&self) -> bool {
        self.running.is_caged()
    }

    /// What the agent may do without asking now.
    pub fn permission(&self) -> Permission {
        self.permission
    }

    fn meta(&self) -> Option<acp::Meta> {
        let rules = self.rules.as_deref();
        session::meta(self.kind, self.permission, &self.limits, rules)
    }

    /// Opens a new conversation, already limited to the workspace.
    pub async fn open(&mut self) -> Result<OpenedSession> {
        let request = acp::NewSessionRequest::new(self.limits.workspace.clone()).meta(self.meta());
        let (answer, models): (acp::NewSessionResponse, _) = self
            .ask_for_session("session/new", request, "open a conversation")
            .await?;
        let id = answer.session_id.0.to_string();
        self.limit(id, answer.modes, answer.config_options, models)
            .await
    }

    /// Continues an earlier conversation, with the same limits as a new one.
    pub async fn continue_session(&mut self, id: &str) -> Result<OpenedSession> {
        let id = match &self.own {
            // Another session has another folder, and this agent does not see it.
            Some(own) => match own::split_id(id) {
                Some((key, id)) if key == own.key => id,
                _ => return Err(Error::ConversationMissing),
            },
            None => id,
        };
        let meta = self.meta();
        let workspace = self.limits.workspace.clone();
        let what = "continue the conversation";
        let (modes, options, models) = if self.features.can_resume {
            let request = acp::ResumeSessionRequest::new(id.to_owned(), workspace).meta(meta);
            let (answer, models): (acp::ResumeSessionResponse, _) = self
                .ask_for_session("session/resume", request, what)
                .await?;
            (answer.modes, answer.config_options, models)
        } else if self.features.can_load {
            let request = acp::LoadSessionRequest::new(id.to_owned(), workspace).meta(meta);
            let (answer, models): (acp::LoadSessionResponse, _) =
                match self.ask_for_session("session/load", request, what).await {
                    // Gemini CLI has no number of its own for this error.
                    Err(Error::Agent(text))
                        if text.starts_with("Invalid session identifier")
                            || text.starts_with("No previous sessions found") =>
                    {
                        return Err(Error::ConversationMissing);
                    }
                    answer => answer?,
                };
            (answer.modes, answer.config_options, models)
        } else {
            return Err(Error::CannotContinue);
        };
        self.limit(id.to_owned(), modes, options, models).await
    }

    /// The library does not know the older way to offer models, so the answer is
    /// read a second time for them.
    async fn ask_for_session<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        request: impl serde::Serialize,
        what: &'static str,
    ) -> Result<(T, Option<Setting>)> {
        let wrong = |error: String| Error::Agent(error);
        let request = UntypedMessage::new(method, request).map_err(|error| wrong(error.message))?;
        let answer = self.connection.send_request(request).block_task();
        let answer = self.wait(START, what, answer).await?;
        let models = older_models(&answer);
        let answer = serde_json::from_value(answer).map_err(|error| wrong(error.to_string()))?;
        Ok((answer, models))
    }

    fn models(&self) -> MutexGuard<'_, Option<Setting>> {
        self.models.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the mode. No message can be sent before this worked, so an agent
    /// never works with wider limits than we asked for.
    async fn limit(
        &mut self,
        id: String,
        modes: Option<acp::SessionModeState>,
        options: Option<Vec<acp::SessionConfigOption>>,
        models: Option<Setting>,
    ) -> Result<OpenedSession> {
        let mut current = settings(options.unwrap_or_default());
        let as_setting = current
            .iter()
            .find(|setting| setting.category.as_deref() == Some("mode"));
        let reported: Vec<String> = match (as_setting, modes) {
            (Some(setting), _) => {
                self.mode_setting = Some(setting.id.clone());
                setting.choices.iter().map(|one| one.id.clone()).collect()
            }
            (None, Some(modes)) => {
                let all = modes.available_modes.into_iter();
                all.map(|mode| mode.id.0.to_string()).collect()
            }
            (None, None) => Vec::new(),
        };
        let wanted = self.events.guard.mode();
        if !reported.iter().any(|mode| mode == wanted.id) {
            return Err(no_permission(self.permission));
        }
        let is_set = as_setting.is_some_and(|setting| setting.current == wanted.id);
        if !is_set && let Some(new) = self.set_mode(&id, wanted).await? {
            current = new;
        }
        let has_model = current.iter().any(|setting| setting.id == "model");
        *self.models() = models.filter(|_| !has_model);
        self.events.guard.start();
        self.session = Some(id.clone());
        Ok(OpenedSession {
            id: match &self.own {
                Some(own) => own::full_id(&own.key, &id),
                None => id,
            },
            settings: self.for_the_user(current),
            permissions: mode::offered(self.kind, &self.limits, &reported),
        })
    }

    /// Returns the new settings when the mode is one of them.
    async fn set_mode(&self, session: &str, mode: Mode) -> Result<Option<Vec<Setting>>> {
        let Some(setting) = &self.mode_setting else {
            let request = acp::SetSessionModeRequest::new(session.to_owned(), mode.id);
            let answer = self.connection.send_request(request).block_task();
            self.wait(ASK, "set the mode", answer).await?;
            return Ok(None);
        };
        let settings = self.set_in(session, setting, mode.id).await?;
        let now = settings.iter().find(|one| one.id == *setting);
        if now.is_none_or(|now| now.current != mode.id) {
            if !self.events.guard.check_settings(&settings) {
                return Err(Error::ModeIsFixed);
            }
            return Err(no_permission(self.permission));
        }
        Ok(Some(settings))
    }

    /// Changes what the agent may do without asking, between two messages. After
    /// [`Error::NeedsNewStart`], [`Error::Busy`] and [`Error::NotOffered`] the
    /// agent goes on as before. After every other error stop it, and also when you
    /// did not wait for the answer, because nobody knows which mode it has.
    pub async fn set_permission(&mut self, permission: Permission) -> Result<()> {
        let id = self.session.clone().ok_or(Error::ConversationMissing)?;
        let (from, old) = (self.permission, self.events.guard.mode());
        if permission == from {
            return Ok(());
        }
        let new = Mode::of(self.kind, permission, &self.limits);
        let new = new.ok_or_else(|| no_permission(permission))?;
        if mode::needs_new_start(self.kind, &self.limits, from, permission) {
            return Err(Error::NeedsNewStart);
        }
        if !self.events.guard.begin() {
            return Err(Error::Busy);
        }
        let is_wider = permission > from;
        if is_wider {
            self.events.guard.change(new);
        }
        self.permission = permission;
        let done = self.set_mode(&id, new).await;
        if done.is_ok() {
            self.events.guard.change(new);
            self.events.guard.start();
        } else {
            self.events.guard.change(old);
            self.permission = from;
        }
        self.events.guard.end();
        done.map(|_| ()).map_err(|error| match error {
            Error::NotOffered { .. } => no_permission(permission),
            error => error,
        })
    }

    /// Chooses a model or another setting that the agent offers. The mode is
    /// refused here, see [`Agent::set_permission`].
    pub async fn set(&self, setting: &str, value: &str) -> Result<Vec<Setting>> {
        let id = self.session.clone().ok_or(Error::ConversationMissing)?;
        if setting == "mode" || self.mode_setting.as_deref() == Some(setting) {
            return Err(Error::ModeIsFixed);
        }
        let older = self.models().clone().filter(|model| model.id == setting);
        if let Some(mut model) = older {
            if !model.choices.iter().any(|choice| choice.id == value) {
                return Err(not_offered("model", value));
            }
            let request = json!({ "sessionId": id, "modelId": value });
            let request = UntypedMessage::new("session/set_model", request);
            let request = request.map_err(|error| Error::Agent(error.message))?;
            let answer = self.connection.send_request(request).block_task();
            self.wait(ASK, "change a setting", answer).await?;
            value.clone_into(&mut model.current);
            *self.models() = Some(model);
            return Ok(self.for_the_user(Vec::new()));
        }
        let settings = self.set_in(&id, setting, value).await?;
        if !self.events.guard.check_settings(&settings) {
            return Err(Error::ModeIsFixed);
        }
        let mode = settings.iter().find(|setting| setting.is_mode());
        if self.permission == Permission::ApproveForMe
            && mode.is_some_and(|mode| mode.current != self.events.guard.mode().id)
        {
            let name = mode::name(self.permission);
            self.events.send(AgentEvent::Notice(format!(
                "This model does not offer \"{name}\", so the agent asks you more often."
            )));
        }
        Ok(self.for_the_user(settings))
    }

    async fn set_in(&self, session: &str, setting: &str, value: &str) -> Result<Vec<Setting>> {
        let request =
            acp::SetSessionConfigOptionRequest::new(session.to_owned(), setting.to_owned(), value);
        let answer = self.connection.send_request(request).block_task();
        let answer = self.wait(ASK, "change a setting", answer).await?;
        Ok(settings(answer.config_options))
    }

    /// Without the mode, which the user chooses in another way.
    fn for_the_user(&self, mut settings: Vec<Setting>) -> Vec<Setting> {
        settings.retain(|setting| !setting.is_mode());
        settings.extend(self.models().clone());
        settings
    }

    /// Sends a message. The answer comes as events. The last one is
    /// [`AgentEvent::TurnEnded`], or [`AgentEvent::Gone`] when the agent ended
    /// before it was done. After `Gone` nobody knows how much of the message
    /// was carried out, so it must not be sent again by itself.
    ///
    /// An error means that the message was not sent.
    pub async fn send(&self, text: &str) -> Result<()> {
        self.send_with_files(text, Vec::new()).await
    }

    pub async fn send_with_files(&self, text: &str, files: Vec<PromptFile>) -> Result<()> {
        self.send_turn(text, files).await.map(|_| ())
    }

    /// Also returns the turn number used to identify its permission requests.
    pub async fn send_turn(&self, text: &str, files: Vec<PromptFile>) -> Result<u64> {
        let id = self.session.clone().ok_or(Error::ConversationMissing)?;
        if is_over(&self.connection) {
            return Err(self.stopped().await);
        }
        if !self.events.guard.begin() {
            return Err(Error::Busy);
        }
        let mut prompt = Vec::with_capacity(files.len() + 1);
        if files.is_empty() || !text.trim().is_empty() {
            prompt.push(acp::ContentBlock::from(text));
        }
        prompt.extend(files.into_iter().map(PromptFile::block));
        let mut sent = self.send_now(id, prompt).await;
        if sent.is_err() && is_over(&self.connection) {
            sent = Err(self.stopped().await);
        }
        if sent.is_err() {
            self.events.guard.end();
        }
        sent
    }

    async fn send_now(&self, id: String, prompt: Vec<acp::ContentBlock>) -> Result<u64> {
        // The agent may have chosen a narrower mode for the last answer.
        if self.events.guard.was_narrowed() {
            match self.set_mode(&id, self.events.guard.mode()).await {
                Ok(_) => self.events.guard.start(),
                // Claude Code leaves Auto when a model cannot do it. The user heard
                // of it, and the agent only asks more often.
                Err(Error::NotOffered { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        let events = self.events.clone();
        let connection = self.connection.clone();
        let turn = events.guard.prompt(&id);
        self.connection
            .prepare_request(acp::PromptRequest::new(id, prompt))
            // This keeps the order: it runs after all earlier events.
            .on_receiving_result(async move |result| {
                let end = match result {
                    Ok(answer) => match answer.stop_reason {
                        acp::StopReason::EndTurn => TurnEnd::Done,
                        acp::StopReason::Cancelled => TurnEnd::Cancelled,
                        acp::StopReason::Refusal => TurnEnd::Refused,
                        _ => TurnEnd::LimitReached,
                    },
                    // `Gone` follows.
                    Err(error) if is_no_answer(&error, &connection) => return Ok(()),
                    Err(error) => {
                        events.send(AgentEvent::Notice(error.message));
                        TurnEnd::Failed
                    }
                };
                events.guard.end();
                events.send(AgentEvent::TurnEnded(end));
                Ok(())
            })
            .map_err(|error| Error::Agent(error.message))
            .map(|()| turn)
    }

    /// Asks the agent to stop working on its answer. [`AgentEvent::TurnEnded`]
    /// comes when it did.
    pub fn cancel(&self) -> Result<()> {
        let id = self.session.clone().ok_or(Error::ConversationMissing)?;
        self.connection
            .send_notification(acp::CancelNotification::new(id))
            .map_err(|error| Error::Agent(error.message))
    }

    /// Deletes the agent's own copy of a conversation. `false` means that this
    /// agent cannot do that, so the copy stays.
    pub async fn delete(&self, id: &str) -> Result<bool> {
        if !self.features.can_delete {
            return Ok(false);
        }
        let (key, id) = own::split_id(id).map_or((None, id), |(key, id)| (Some(key), id));
        // The conversations of OpenCode are all in one place, so it does not
        // matter which session asks.
        let is_ours = self.own.as_ref().map(|own| own.key.as_str()) == key;
        if !is_ours && self.kind != AgentKind::OpenCode {
            return Err(Error::ConversationMissing);
        }
        if matches!(self.kind, AgentKind::Antigravity | AgentKind::Gemini) {
            // They cannot delete. The folder goes when they have ended.
            self.deleted.store(true, Ordering::Relaxed);
            return Ok(true);
        }
        let request = acp::DeleteSessionRequest::new(id.to_owned());
        let answer = self.connection.send_request(request).block_task();
        self.wait(ASK, "delete the conversation", answer).await?;
        if self.session.as_deref() == Some(id) {
            self.deleted.store(true, Ordering::Relaxed);
        }
        Ok(true)
    }

    /// Lists the connector and every program that belongs to it. Without a
    /// control group ([`Agent::is_caged`] is false), call it now and then while
    /// the agent works, so that [`Agent::stop`] finds them all. `None` means
    /// that the system gave no answer.
    pub fn programs(&mut self) -> Option<Vec<i32>> {
        self.running.look()
    }

    /// Stops the agent and every program that it started.
    pub async fn stop(mut self) -> StopReport {
        self.running.look();
        if let Some(hang_up) = self.hang_up.take() {
            let _ = hang_up.send(());
        }
        // Dropping the line closes the input of the connector.
        if timeout(Duration::from_secs(1), &mut self.line)
            .await
            .is_err()
        {
            self.line.abort();
        }
        let report = self.running.stop(PATIENCE).await;
        drop(self.covers);
        if let Some(own) = self.own {
            let deleted = self.deleted.load(Ordering::Relaxed);
            let opened = self.session.is_some();
            let clean = move || own.clean_up(deleted, opened);
            let _ = tokio::task::spawn_blocking(clean).await;
        }
        report
    }

    async fn stopped(&self) -> Error {
        Error::Stopped {
            stderr: self.running.stderr_at_the_end().await,
        }
    }

    async fn wait<T>(
        &self,
        limit: Duration,
        what: &'static str,
        answer: impl Future<Output = Result<T, agent_client_protocol::Error>>,
    ) -> Result<T> {
        match timeout(limit, answer).await {
            Err(_) => Err(Error::Timeout { what }),
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(error)) if is_no_answer(&error, &self.connection) => Err(self.stopped().await),
            Ok(Err(error)) if error.code == ErrorCode::AUTH_REQUIRED => Err(Error::SignInNeeded),
            Ok(Err(error)) if error.code == ErrorCode::RESOURCE_NOT_FOUND => {
                Err(Error::ConversationMissing)
            }
            Ok(Err(error)) => {
                // Gemini CLI says only "Internal error", and the reason is beside it.
                let reason = error
                    .data
                    .as_ref()
                    .and_then(|data| data.get("details")?.as_str());
                let reason = reason.map(str::to_owned);
                Err(Error::Agent(reason.unwrap_or(error.message)))
            }
        }
    }
}

/// The line to the connector has ended, for any reason.
fn is_over(connection: &ConnectionTo<AgentRole>) -> bool {
    connection.is_incoming_closed() || connection.termination().is_some()
}

/// True when the line broke before there was an answer. The library makes an
/// error of its own then. That can come before the line counts as closed, so the
/// error itself has to be asked. It must never look like an answer: nobody knows
/// what the agent did.
fn is_no_answer(
    error: &agent_client_protocol::Error,
    connection: &ConnectionTo<AgentRole>,
) -> bool {
    is_connection_terminated(error) || is_incoming_transport_closed(error) || is_over(connection)
}

/// Gemini CLI offers its models like this, and not as a setting.
fn older_models(answer: &Value) -> Option<Setting> {
    let models = answer.get("models")?;
    let word = |value: &Value, name: &str| Some(value.get(name)?.as_str()?.to_owned());
    let choice = |model: &Value| {
        let id = word(model, "modelId")?;
        let name = word(model, "name").unwrap_or_else(|| id.clone());
        Some(Choice { id, name })
    };
    Some(Setting {
        id: "model".into(),
        name: "Model".into(),
        category: Some("model".into()),
        current: word(models, "currentModelId")?,
        choices: models
            .get("availableModels")?
            .as_array()?
            .iter()
            .filter_map(choice)
            .collect(),
    })
}

/// The fake agent of the tests keeps its conversations outside of every folder
/// that a real agent needs. A release build does not know this variable.
fn open_for_tests(command: &AgentCommand) -> Vec<PathBuf> {
    if !cfg!(debug_assertions) {
        return Vec::new();
    }
    let all = command.env.iter();
    let all = all.filter(|(name, _)| name == "ESSORUN_OPEN_FOLDER");
    all.map(|(_, folder)| folder.into()).collect()
}

fn no_permission(permission: Permission) -> Error {
    not_offered("permission mode", mode::name(permission))
}

fn not_offered(what: &'static str, id: &str) -> Error {
    Error::NotOffered {
        what,
        id: id.to_owned(),
    }
}
