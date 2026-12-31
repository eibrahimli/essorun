//! One running agent and the conversation with it.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use agent_client_protocol::{
    Agent as AgentRole, ByteStreams, Client, ErrorCode, is_connection_terminated,
    is_incoming_transport_closed, on_receive_notification, on_receive_request,
    schema::ProtocolVersion,
    v1::{ConnectionTo, schema as acp},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::{
    AgentCommand, AgentEvent, AgentKind, Error, OpenedSession, PermissionAsk, Result,
    SessionLimits, Setting, StopReport, TurnEnd, clean_environment,
    event::{Events, Guard, output_in_pieces, settings},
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
    limits: SessionLimits,
    rules: Option<String>,
    connection: ConnectionTo<AgentRole>,
    features: AgentFeatures,
    session: Option<String>,
    events: Events,
    hang_up: Option<oneshot::Sender<()>>,
    line: JoinHandle<()>,
    running: Running,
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
        let extra = session::environment(options.kind, &limits, options.rules.as_deref(), &home);
        let (running, stdin, stdout) =
            Running::start(command, &limits.workspace, &limits.temp, &extra)?;
        let (sender, receiver) = mpsc::unbounded_channel();
        let events = Events {
            sender,
            guard: Arc::new(Guard::new(
                options.kind,
                session::mode(options.kind, &limits),
                running.pid(),
            )),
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
            limits,
            rules: options.rules,
            connection,
            features: AgentFeatures::default(),
            session: None,
            events,
            hang_up: Some(hang_up),
            line,
            running,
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
            can_delete: can.session_capabilities.delete.is_some(),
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

    /// Opens a new conversation, already limited to the workspace.
    pub async fn open(&mut self) -> Result<OpenedSession> {
        let request = acp::NewSessionRequest::new(self.limits.workspace.clone()).meta(
            session::meta(self.kind, &self.limits, self.rules.as_deref()),
        );
        let answer = self
            .wait(
                START,
                "open a conversation",
                self.connection.send_request(request).block_task(),
            )
            .await?;
        let id = answer.session_id.0.to_string();
        self.limit(id, answer.modes, answer.config_options).await
    }

    /// Continues an earlier conversation, with the same limits as a new one.
    pub async fn continue_session(&mut self, id: &str) -> Result<OpenedSession> {
        let meta = session::meta(self.kind, &self.limits, self.rules.as_deref());
        let workspace = self.limits.workspace.clone();
        let (modes, options) = if self.features.can_resume {
            let request = acp::ResumeSessionRequest::new(id.to_owned(), workspace).meta(meta);
            let answer = self.connection.send_request(request).block_task();
            let answer = self
                .wait(START, "continue the conversation", answer)
                .await?;
            (answer.modes, answer.config_options)
        } else if self.features.can_load {
            let request = acp::LoadSessionRequest::new(id.to_owned(), workspace).meta(meta);
            let answer = self.connection.send_request(request).block_task();
            let answer = self
                .wait(START, "continue the conversation", answer)
                .await?;
            (answer.modes, answer.config_options)
        } else {
            return Err(Error::CannotContinue);
        };
        self.limit(id.to_owned(), modes, options).await
    }

    /// Sets the mode. No message can be sent before this worked, so an agent
    /// never works with wider limits than we asked for.
    async fn limit(
        &mut self,
        id: String,
        modes: Option<acp::SessionModeState>,
        options: Option<Vec<acp::SessionConfigOption>>,
    ) -> Result<OpenedSession> {
        let wanted = session::mode(self.kind, &self.limits);
        let mut current = settings(options.unwrap_or_default());
        let as_setting = current
            .iter()
            .find(|setting| setting.category.as_deref() == Some("mode"))
            .filter(|setting| setting.choices.iter().any(|choice| choice.id == wanted))
            .map(|setting| (setting.id.clone(), setting.current == wanted));
        if let Some((setting, already)) = as_setting {
            if !already {
                current = self.set_in(&id, &setting, wanted).await?;
            }
            let now = current.iter().find(|one| one.id == setting);
            if now.is_none_or(|now| now.current != wanted) {
                return Err(not_offered("mode", wanted));
            }
        } else {
            let modes = modes.ok_or_else(|| not_offered("mode", wanted))?;
            let mut offered = modes.available_modes.iter();
            if !offered.any(|mode| &*mode.id.0 == wanted) {
                return Err(not_offered("mode", wanted));
            }
            let request = acp::SetSessionModeRequest::new(id.clone(), wanted);
            let answer = self.connection.send_request(request).block_task();
            self.wait(ASK, "set the mode", answer).await?;
        }
        self.events.guard.start();
        self.session = Some(id.clone());
        Ok(OpenedSession {
            id,
            settings: without_mode(current),
        })
    }

    /// Chooses a model or another setting that the agent offers. The mode is
    /// refused, because it decides about the limits.
    pub async fn set(&self, setting: &str, value: &str) -> Result<Vec<Setting>> {
        let id = self.session.clone().ok_or(Error::ConversationMissing)?;
        if setting == "mode" {
            return Err(Error::ModeIsFixed);
        }
        let settings = self.set_in(&id, setting, value).await?;
        if !self.events.guard.check_settings(&settings) {
            return Err(Error::ModeIsFixed);
        }
        Ok(without_mode(settings))
    }

    async fn set_in(&self, session: &str, setting: &str, value: &str) -> Result<Vec<Setting>> {
        let request =
            acp::SetSessionConfigOptionRequest::new(session.to_owned(), setting.to_owned(), value);
        let answer = self.connection.send_request(request).block_task();
        let answer = self.wait(ASK, "change a setting", answer).await?;
        Ok(settings(answer.config_options))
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
            let request =
                acp::SetSessionModeRequest::new(id.clone(), session::mode(self.kind, &self.limits));
            let answer = self.connection.send_request(request).block_task();
            self.wait(ASK, "set the mode", answer).await?;
            self.events.guard.start();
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
        let request = acp::DeleteSessionRequest::new(id.to_owned());
        let answer = self.connection.send_request(request).block_task();
        self.wait(ASK, "delete the conversation", answer).await?;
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
        self.running.stop(PATIENCE).await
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
            Ok(Err(error)) => Err(Error::Agent(error.message)),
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

fn without_mode(mut settings: Vec<Setting>) -> Vec<Setting> {
    settings.retain(|setting| !setting.is_mode());
    settings
}

fn not_offered(what: &'static str, id: &str) -> Error {
    Error::NotOffered {
        what,
        id: id.to_owned(),
    }
}
