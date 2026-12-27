//! Making the workspace of a new session.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use essorun_agent::AgentKind;
use essorun_core::api::Item;
use essorun_store::daemon::Details;
use essorun_workspace::{
    Error, Project, Remote, Source, Workspace,
    fence::{Cache, Ended, Fence},
};

use super::open::{Needs, open_project, saved_checkout};
use crate::{folders, hub::Hub, hub::notice, point, words};

/// Held while Git works on the workspace of a session. Git is never stopped in
/// the middle, because it would leave its own locks behind. So it goes on when
/// the user cancels or deletes the session, and whoever wants to change the
/// workspace next waits for it.
pub type Git = Arc<tokio::sync::Mutex<()>>;

pub struct Prepared {
    /// What the user should know about it.
    pub notices: Vec<Item>,
    /// The commit from which the branch starts, or what went wrong.
    pub start_commit: Result<String, String>,
}

/// Until the workspace is ready, no agent was ever in it. So what an earlier try
/// left behind can simply be removed.
pub async fn remove_old_try(hub: Arc<Hub>, git: Git, details: Details) -> Result<(), String> {
    if !details.info.new_worktree {
        return Ok(());
    }
    let project = open_project(&hub, &details.info.project, Needs::Nothing).await;
    let project = project.map_err(|error| error.to_string())?;
    let git = git.lock_owned().await;
    let workspace = workspace_of(&details);
    let root = hub.folders.workspaces();
    let removed = essorun_workspace::spawn(async move {
        let _until_it_is_done = git;
        remove_half_made(&project, &workspace, &root).await
    });
    let removed = hub.watched(&details.info.id, removed).await;
    let removed = removed.map_err(|error| error.to_string())?;
    removed.map_err(|error| error.to_string())
}

/// Makes the workspace and runs the setup command in it. A run that publishes
/// starts from the remote saved for it.
pub async fn workspace(
    hub: Arc<Hub>,
    git: Git,
    details: Details,
    remote: Option<Remote>,
    is_run: bool,
) -> Prepared {
    let mut notices = Vec::new();
    let step = make(&hub, git, &details, &mut notices, remote, is_run);
    let start_commit = hub.watched(&details.info.id, step).await;
    Prepared {
        notices,
        start_commit,
    }
}

async fn make(
    hub: &Arc<Hub>,
    git: Git,
    details: &Details,
    notices: &mut Vec<Item>,
    remote: Option<Remote>,
    is_run: bool,
) -> Result<String, String> {
    let info = &details.info;
    let _place = hub.preparing.acquire().await;
    // The setup can take long, so say at once when the agent cannot work.
    let kind = AgentKind::from_id(&info.agent).ok_or("Essorun does not know this agent")?;
    hub.agent_for_session(kind).await?;
    if !info.new_worktree {
        let checkout = saved_checkout(hub, &info.workspace).await?;
        point("workspace-made");
        let (id, folder) = (info.id.clone(), checkout.folder);
        let shared = hub
            .database
            .read(move |store| store.shares_checkout(&id, &folder))
            .await;
        notices.push(notice("This session works next to your own changes."));
        if shared.map_err(|error| error.to_string())? {
            notices.push(notice("Another session works in the same folder."));
        }
        return Ok(checkout.commit);
    }
    let settings = hub.project(&info.project).await;
    let settings = settings.map_err(|error| error.to_string())?;
    let settings = settings.ok_or("the project does not exist any more")?;
    let project = open_project(hub, &info.project, Needs::MainBranch).await;
    let project = project.map_err(|error| error.to_string())?;
    let locked = git.clone().lock_owned().await;
    let (hub_too, plan, copy) = (hub.clone(), workspace_of(details), settings.copy.clone());
    let made = essorun_workspace::spawn(async move {
        let _until_it_is_done = locked;
        let workspaces = &hub_too.workspaces;
        let (workspace, source) = workspaces
            .create(&project, &plan.folder, &plan.branch, &copy, remote.as_ref())
            .await?;
        let submodules = project
            .submodules(&workspace.start)
            .await
            .unwrap_or_default();
        let main_branch =
            remote.map_or_else(|| project.main_branch.clone(), |remote| remote.main_branch);
        Ok::<_, Error>((project, workspace, source, main_branch, submodules))
    });
    let made = made.await.map_err(|error| error.to_string())?;
    let (project, workspace, source, main_branch, submodules) =
        made.map_err(|error| error.to_string())?;
    point("workspace-made");
    notices.extend(where_from(&source, &main_branch).map(notice));
    notices.extend(empty_submodules(&submodules).map(notice));
    if let Some(setup) = &settings.setup {
        run_setup(hub, details, setup, notices).await?;
        if is_run {
            let hub = hub.clone();
            let workspace = workspace.clone();
            let picture = essorun_workspace::spawn(async move {
                let _until_it_is_done = git.lock_owned().await;
                hub.workspaces.begin_work(&project, &workspace, true).await
            });
            picture
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(workspace.start)
}

/// No agent was ever in it, so there is no work that could be lost.
pub async fn remove_half_made(
    project: &Project,
    workspace: &Workspace,
    root: &Path,
) -> essorun_workspace::Result<()> {
    match project.remove(workspace, root).await {
        // Git does not know it yet. We chose the name of the folder, so it is
        // ours.
        Err(Error::NotAWorkspace(_)) => project.forget(workspace, root).await,
        removed => removed,
    }
}

/// The workspace of a session. It may be only half made, and then its start is
/// empty.
pub fn workspace_of(details: &Details) -> Workspace {
    Workspace {
        folder: details.info.workspace.clone(),
        branch: details.info.branch.clone(),
        start: details.start_commit.clone().unwrap_or_default(),
    }
}

/// Says so when the code may not be the newest (decision 0021).
fn where_from(source: &Source, main_branch: &str) -> Option<String> {
    match source {
        Source::Remote => None,
        Source::LocalNoRemote => Some(format!(
            "This project has no remote, so the session starts from the branch \"{main_branch}\" \
             on this machine."
        )),
        Source::LocalAhead => Some(format!(
            "The branch \"{main_branch}\" on this machine is newer than the one on the remote, so \
             the session starts from it."
        )),
        Source::LocalAfterProblem(reason) => Some(format!(
            "The newest version could not be fetched, so the session starts from the branch \
             \"{main_branch}\" on this machine. The reason: {reason}"
        )),
        Source::LastKnownRemote(reason) => Some(format!(
            "The newest version could not be fetched, so the run starts from the last version of \
             \"{main_branch}\" that Git has from the remote. The reason: {reason}"
        )),
    }
}

fn empty_submodules(paths: &[PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let list = named_paths(paths);
    Some(format!(
        "Submodule folders stay empty ({list}). The setup command cannot fill them with \"git submodule update\"."
    ))
}

pub(super) fn named_paths(paths: &[PathBuf]) -> String {
    const MOST: usize = 3;
    const LONGEST_NAME: usize = 80;
    let names = paths.iter().take(MOST).map(|path| {
        let path = path.to_string_lossy();
        let mut letters = path.chars().filter(|letter| !letter.is_control());
        let mut name: String = letters.by_ref().take(LONGEST_NAME).collect();
        if letters.next().is_some() {
            name.push('…');
        }
        format!("{name:?}")
    });
    let mut list = names.collect::<Vec<_>>().join(", ");
    if paths.len() > MOST {
        list.push_str(&format!(" and {} more", paths.len() - MOST));
    }
    list
}

async fn run_setup(
    hub: &Hub,
    details: &Details,
    setup: &str,
    notices: &mut Vec<Item>,
) -> Result<(), String> {
    let info = &details.info;
    let (temp, cache) = (hub.folders.temp(&info.id), hub.folders.cache(&info.project));
    for folder in [&temp, &cache] {
        folders::make(folder).map_err(|error| error.to_string())?;
    }
    let fence = Fence {
        workspace: info.workspace.clone(),
        temp,
        cache: Some(Cache::Write(cache)),
        hidden: vec![hub.folders.private()],
        internet: true,
        // It could reach other programs through a socket.
        own_sockets: false,
        longest: hub.limits.setup,
    };
    let outcome = hub.workspaces.run(&fence, setup, None).await;
    let outcome = outcome.map_err(|error| error.to_string())?;
    let how = match outcome.ended {
        Ended::Well => return Ok(()),
        Ended::Badly { code: Some(code) } => format!("with the code {code}"),
        Ended::Badly { code: None } => "because something ended it".into(),
        Ended::TooLate => {
            let minutes = hub.limits.setup.as_secs() / 60;
            format!("because it took longer than {minutes} minutes")
        }
    };
    if !outcome.output.trim().is_empty() {
        notices.push(notice(words::shorten(format!(
            "The last output of the setup command:\n{}",
            outcome.output.trim_end()
        ))));
    }
    Err(format!("The setup command failed {how}."))
}
