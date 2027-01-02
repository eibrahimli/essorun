//! Starting the agent of a session and opening its conversation.

use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

use essorun_agent::{
    Agent, AgentCommand, AgentEvent, AgentKind, Error, OpenedSession, SessionLimits, Setting,
    StartOptions, StopReport, process,
};
use essorun_core::{
    api::{ProjectSettings, SessionInfo},
    id::Id,
    permission::{Permission, usual},
};
use essorun_store::daemon::{Details, Program};
use essorun_workspace::{Checkout, Project};
use tokio::sync::mpsc::UnboundedReceiver;

use super::prepare::{Git, workspace_of};
use crate::{
    folders,
    hub::{Hub, OpenWorkspace},
    log, permission, point,
};

/// An open agent with its conversation.
pub struct Live {
    pub agent: Agent,
    pub events: UnboundedReceiver<AgentEvent>,
    /// What the agent offers now.
    pub settings: Vec<Setting>,
    /// What was set since the conversation was opened.
    set: BTreeMap<String, String>,
    /// Everything that the agent started, as far as we know.
    programs: Vec<Program>,
    /// What the agent may do without asking, as long as it is open.
    pub permission: Permission,
    /// The agent did not know the old conversation, so this is a new one.
    pub began_again: bool,
    /// Keeps new projects out of this workspace until the agent has stopped.
    _workspace: Arc<OpenWorkspace>,
}

/// A choice of the user that the agent does not accept.
pub struct Refused {
    pub setting: String,
    pub reason: String,
}

impl Live {
    /// Says why the agent would not accept this. An agent that names no choices
    /// decides for itself.
    pub fn offers(&self, setting: &str, value: &str) -> Result<(), Error> {
        let found = self.settings.iter().find(|one| one.id == setting);
        let not_offered = |what, id: &str| Error::NotOffered {
            what,
            id: id.into(),
        };
        let found = found.ok_or_else(|| not_offered("setting", setting))?;
        let choices = &found.choices;
        if choices.is_empty() || choices.iter().any(|choice| choice.id == value) {
            Ok(())
        } else {
            Err(not_offered("choice", value))
        }
    }

    pub async fn set(&mut self, setting: &str, value: &str) -> Result<(), Error> {
        self.offers(setting, value)?;
        self.settings = self.agent.set(setting, value).await?;
        self.set.insert(setting.into(), value.into());
        Ok(())
    }

    /// Sets everything that the user chose and that is not set yet. After a
    /// conversation is continued, that is everything, because some agents
    /// forget it.
    pub async fn set_all(&mut self, chosen: &BTreeMap<String, String>) -> Result<(), Refused> {
        // The choices of the other settings can depend on the model.
        let is_model = |id: &str| {
            let mut all = self.settings.iter();
            all.any(|one| one.id == id && one.category.as_deref() == Some("model"))
        };
        let (model, others): (Vec<_>, Vec<_>) = chosen.iter().partition(|(id, _)| is_model(id));
        for (setting, value) in model.into_iter().chain(others) {
            if self.set.get(setting) == Some(value) {
                continue;
            }
            self.set(setting, value).await.map_err(|error| Refused {
                setting: setting.clone(),
                reason: error.to_string(),
            })?;
        }
        Ok(())
    }

    /// Looks what the agent has started, and says so when it is not the same as
    /// before. Without an answer from the system, nothing changes.
    pub fn look(&mut self) -> Option<Vec<Program>> {
        let numbers = self.agent.programs()?;
        let known = |pid: &i32| self.programs.iter().any(|one| one.pid == *pid);
        if numbers.len() == self.programs.len() && numbers.iter().all(known) {
            return None;
        }
        self.programs = with_start_times(&numbers)?;
        Some(self.programs.clone())
    }
}

/// `None` means that the system gave no answer.
fn with_start_times(numbers: &[i32]) -> Option<Vec<Program>> {
    let all = process::list()?.into_iter();
    let programs = all
        .filter(|one| numbers.contains(&one.pid))
        .map(|one| Program {
            pid: one.pid,
            started: one.started,
        });
    Some(programs.collect())
}

/// Starts the agent and opens the conversation, or continues it. The errors are
/// texts for the user. When this is dropped, the agent is killed.
pub async fn agent(hub: Arc<Hub>, git: Git, details: Details) -> Result<Live, String> {
    let info = &details.info;
    let text = |error: Error| error.to_string();
    let kind = AgentKind::from_id(&info.agent).ok_or("Essorun does not know this agent")?;
    // An agent does not always notice itself that its sandbox does not work.
    let mut command = hub.agent_for_session(kind).await?;
    let permission = mode_of(&hub, &details)?;
    give_mode(&mut command, kind, permission)?;
    let start = details.start_commit.as_deref().unwrap_or_default();
    // From the commit and not from the workspace, which an agent can change.
    let file = kind.rules_file();
    let (rules, read_only) = if info.new_worktree {
        let project = open_saved_project(&hub, &details.project, Needs::Nothing).await;
        let project = project.map_err(|error| error.to_string())?;
        let rules = project.read(start, file).await;
        let read_only = vec![project.git_folder.clone()];
        let workspace = workspace_of(&details);
        essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            project.protect_submodules(&workspace).await
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        (rules, read_only)
    } else {
        let checkout = saved_checkout(&hub, &info.workspace).await?;
        checkout
            .check_for_nested_repositories()
            .await
            .map_err(|error| error.to_string())?;
        (
            checkout.read(&checkout.commit, file).await,
            checkout.git_paths,
        )
    };
    let rules = rules.map_err(|error| error.to_string())?;
    let workspace = reserve_workspace(&hub, info, read_only).await?;
    let temp = hub.folders.temp(&info.id);
    folders::make(&temp).map_err(|error| error.to_string())?;
    let options = StartOptions {
        kind,
        limits: SessionLimits {
            workspace: workspace.folder.clone(),
            temp,
            read_only: workspace.read_only.clone(),
            attached: Some(hub.folders.attachments()),
            hidden: vec![hub.folders.private()],
        },
        state: hub.folders.agents(),
        rules,
    };
    let (mut agent, mut events) = Agent::start(&command, options).await.map_err(text)?;
    let numbers = agent.programs();
    let programs = numbers.and_then(|numbers| with_start_times(&numbers));
    if let Some(programs) = &programs {
        hub.remember_programs(&info.id, programs.clone()).await;
    }
    point("agent-started");
    log::session(&info.id, "the agent is open");
    match conversation(&hub, &details, &mut agent, &mut events).await {
        Ok((opened, began_again)) => Ok(Live {
            agent,
            events,
            settings: opened.settings,
            set: BTreeMap::new(),
            permission,
            programs: programs.unwrap_or_default(),
            began_again,
            _workspace: workspace,
        }),
        Err(error) => {
            let report = agent.stop().await;
            note_the_end(&hub, &info.id, &report).await;
            Err(error)
        }
    }
}

/// The mode that the user chose, or why the agent does not start with it.
fn mode_of(hub: &Hub, details: &Details) -> Result<Permission, String> {
    let info = &details.info;
    let permission = info.permission.ok_or("nobody knows the permission mode")?;
    permission::check(&info.agent, permission).map_err(|problem| problem.to_string())?;
    if permission::is_choice_of_a_phone(&hub.folders, details) {
        return Err(format!(
            "a phone chose Full access. {}",
            permission::NEEDS_COMPUTER
        ));
    }
    Ok(permission)
}

/// The last step before `essorun_agent`, which still starts each agent only in
/// its usual mode. Any other one is refused here, because an agent must never
/// have other limits than the user sees. When `StartOptions` takes a
/// [`Permission`], it gets this one, and this function goes.
fn give_mode(
    command: &mut AgentCommand,
    kind: AgentKind,
    permission: Permission,
) -> Result<(), String> {
    #[cfg(debug_assertions)]
    if crate::testing::give_mode(command, permission) {
        return Ok(());
    }
    let _ = command;
    if permission == usual(kind.id()) {
        return Ok(());
    }
    Err(format!(
        "this version of Essorun cannot start {} with \"{}\" yet",
        kind.name(),
        permission.name()
    ))
}

async fn reserve_workspace(
    hub: &Hub,
    info: &SessionInfo,
    read_only: Vec<PathBuf>,
) -> Result<Arc<OpenWorkspace>, String> {
    let workspace = Arc::new(OpenWorkspace {
        session: info.id.clone(),
        folder: info
            .workspace
            .canonicalize()
            .map_err(|error| error.to_string())?,
        read_only,
    });
    let mut open = hub.open_workspaces.lock().await;
    let projects = hub
        .database
        .read(|store| store.projects())
        .await
        .map_err(|error| error.to_string())?;
    for project in projects {
        if project.name == info.project {
            continue;
        }
        let folder = &project.folder;
        // Check the saved path too, even when the folder is gone or has moved.
        if workspace.exposes_project_folder(folder)
            || folder
                .canonicalize()
                .is_ok_and(|real| workspace.exposes_project_folder(&real))
            || Checkout::git_folders(folder)
                .await
                .is_ok_and(|paths| paths.iter().any(|path| workspace.exposes(path)))
        {
            return Err(format!(
                "The project \"{0}\" or its Git folder is inside this workspace. \
                 Work in a new worktree or remove the project with \"essorun project remove {0}\".",
                project.name
            ));
        }
    }
    open.retain(|workspace| workspace.strong_count() > 0);
    open.push(Arc::downgrade(&workspace));
    Ok(workspace)
}

/// The value is true when a new conversation takes the place of an old one.
async fn conversation(
    hub: &Hub,
    details: &Details,
    agent: &mut Agent,
    events: &mut UnboundedReceiver<AgentEvent>,
) -> Result<(OpenedSession, bool), String> {
    let id = &details.info.id;
    let mut began_again = false;
    if let Some(known) = &details.conversation {
        let opened = agent.continue_session(known).await;
        // Some agents send the whole old conversation again. We have it already.
        while events.try_recv().is_ok() {}
        match opened {
            // An agent may not keep a conversation without a message. When we
            // never sent one, nothing is lost with a new conversation.
            Err(Error::ConversationMissing | Error::CannotContinue) if !details.talked => {}
            // The last daemon died just when it sent the first message, so the
            // agent never kept anything of it.
            Err(Error::ConversationMissing) if may_begin_again(hub, id).await? => {
                began_again = true;
            }
            opened => {
                let opened = opened.map_err(|error| error.to_string())?;
                return Ok((opened, false));
            }
        }
    }
    let opened = agent.open().await.map_err(|error| error.to_string())?;
    point("conversation-opened");
    // Before any message is sent, or nobody could continue it later.
    let (session, conversation) = (id.clone(), opened.id.clone());
    let saved = hub
        .database
        .change(move |store| store.set_conversation(&session, &conversation));
    saved.await.map_err(|error| error.to_string())?;
    point("conversation-saved");
    Ok((opened, began_again))
}

async fn may_begin_again(hub: &Hub, id: &Id) -> Result<bool, String> {
    let id = id.clone();
    let may = hub.database.change(move |store| store.may_begin_again(&id));
    may.await.map_err(|error| error.to_string())
}

/// Why a project cannot be opened. The texts are for the user.
#[derive(Debug, thiserror::Error)]
pub enum NoProject {
    /// It can come back, when only its disk is not connected. The value is what
    /// we still know about it.
    #[error("{}", project_gone(&.0.folder))]
    Gone(Box<Project>),
    #[error("the project cannot be opened: {0}")]
    Other(String),
}

fn project_gone(folder: &Path) -> String {
    format!(
        "the project in {} is gone. It was deleted or moved, or its disk is not connected now",
        folder.display()
    )
}

/// What the project is opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// A new workspace starts from the main branch.
    MainBranch,
    /// The session has its workspace already. It must stay usable when the user
    /// gives the main branch another name.
    Nothing,
}

/// A checkout is safe to open only when it is apart from Essorun's data.
pub async fn checkout(hub: &Hub, folder: &Path) -> Result<Checkout, String> {
    let folder = folder.canonicalize().map_err(|error| match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => project_gone(folder),
        _ => error.to_string(),
    })?;
    let base = hub.folders.base();
    if base.starts_with(&folder) || folder.starts_with(base) {
        return Err("this project contains Essorun's own folder or is inside it".into());
    }
    let checkout = Checkout::open(&folder)
        .await
        .map_err(|error| error.to_string())?;
    if checkout
        .git_paths
        .iter()
        .any(|path| path.starts_with(base) || base.starts_with(path))
    {
        return Err("the project's Git data overlaps Essorun's own folder".into());
    }
    Ok(checkout)
}

pub async fn saved_checkout(hub: &Hub, folder: &Path) -> Result<Checkout, String> {
    let checkout = checkout(hub, folder).await?;
    if checkout.folder != folder {
        return Err("the project's folder has moved".into());
    }
    Ok(checkout)
}

/// Finds the project of a session on the disk.
pub async fn open_project(hub: &Hub, name: &str, needs: Needs) -> Result<Project, NoProject> {
    let other = |text: &dyn std::fmt::Display| NoProject::Other(text.to_string());
    let settings = hub.project(name).await.map_err(|error| other(&error))?;
    let settings = settings.ok_or_else(|| other(&"Essorun does not know it any more"))?;
    open_saved_project(hub, &settings, needs).await
}

/// Opens the Git project with the chosen settings, which may belong to a session.
pub async fn open_saved_project(
    hub: &Hub,
    settings: &ProjectSettings,
    needs: Needs,
) -> Result<Project, NoProject> {
    let hidden = [hub.folders.private()];
    let main_branch = settings.main_branch.as_deref();
    let open = |main_branch| Project::open(&settings.folder, main_branch, &hidden);
    let mut opened = open(main_branch).await;
    if needs == Needs::Nothing && matches!(opened, Err(essorun_workspace::Error::NoBranch(_))) {
        opened = open(None).await;
    }
    opened.map_err(|error| {
        let is_gone = matches!(error, essorun_workspace::Error::ProjectGone(_));
        if !is_gone && settings.folder.exists() {
            return NoProject::Other(error.to_string());
        }
        NoProject::Gone(Box::new(Project {
            git_folder: settings.folder.join(".git"),
            main_branch: settings.main_branch.clone().unwrap_or_default(),
            folder: settings.folder.clone(),
            hidden: hidden.into(),
        }))
    })
}

/// Forgets the programs of an agent that was stopped. The user is told when
/// something could not be ended, or when nobody knows. Then the saved programs
/// stay.
pub async fn note_the_end(hub: &Hub, id: &Id, report: &StopReport) {
    log::session(id, "the agent is closed");
    if report.no_answer {
        hub.warn(
            "The system did not say whether all programs of an agent have ended. Some may still run."
                .into(),
        );
        return;
    }
    if report.left_running.is_empty() {
        hub.remember_programs(id, Vec::new()).await;
        return;
    }
    if let Some(programs) = with_start_times(&report.left_running) {
        hub.remember_programs(id, programs).await;
    }
    hub.warn(format!(
        "Programs of an agent could not be ended. Their numbers are {:?}.",
        report.left_running
    ));
}
