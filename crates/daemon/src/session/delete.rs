//! Removing a session for good.
//!
//! The session is marked first. When the daemon dies in the middle, the next
//! one does all steps again. A step that was already done changes nothing.

use essorun_agent::AgentKind;
use essorun_core::{
    api::{Problem, Reply},
    id::Id,
};
use essorun_store::daemon::Details;
use essorun_workspace::Error;

use super::{
    open::{Needs, NoProject, open_project},
    prepare::{remove_half_made, workspace_of},
};
use crate::{hub::Hub, log, point, short_visit, words::number_of};

/// Says what would be lost. The user is asked too when nobody can see it.
pub async fn reason_against(hub: &Hub, details: &Details) -> Option<Problem> {
    let info = &details.info;
    if !info.new_worktree {
        return None;
    }
    // Before that, no agent was in the workspace. When only the folder is gone,
    // there can still be commits on its branch.
    details.start_commit.as_ref()?;
    let nobody_knows = |error: String| {
        Some(Problem::UnmergedWork {
            what: format!("nobody can see how much, because {error}"),
        })
    };
    let project = match open_project(hub, &info.project, Needs::Nothing).await {
        Ok(project) => project,
        Err(error) => return nobody_knows(error.to_string()),
    };
    let workspace = workspace_of(details);
    let look = hub.workspaces.unmerged(&project, &workspace);
    // A job can ask while this session is still tracking its own programs.
    let unmerged = match hub.watched(&Id::random(), look).await {
        Ok(unmerged) => unmerged,
        Err(error) => return nobody_knows(error.to_string()),
    };
    let mut what = Vec::new();
    // A change of the user can be in there.
    let set_aside = hub.folders.set_aside(&info.id);
    if set_aside.symlink_metadata().is_ok() {
        what.push("files that Essorun moved out of the workspace".into());
    }
    if unmerged.commits > 0 {
        what.push(number_of(unmerged.commits, "commit"));
    }
    if unmerged.files > 0 {
        what.push(number_of(unmerged.files, "changed file"));
    }
    (!what.is_empty()).then(|| Problem::UnmergedWork {
        what: what.join(" and "),
    })
}

/// Does all steps of a delete that was already marked.
pub async fn go_on(hub: &Hub, details: &Details) -> Reply {
    let info = &details.info;
    let copy_is_gone = match (&details.conversation, AgentKind::from_id(&info.agent)) {
        (Some(conversation), Some(kind)) => short_visit::delete(hub, kind, conversation).await,
        _ => true,
    };
    point("copy-deleted");
    let removed =
        essorun_workspace::with_temp(hub.folders.temp(&info.id), remove_folders(hub, details));
    if let Err(error) = hub.watched(&info.id, removed).await {
        log::session(&info.id, "the session files could not be removed");
        return Reply::Problem(Problem::other(format!(
            "the session is gone, but its files could not be removed completely: {error}. \
             Essorun tries it again when it starts the next time"
        )));
    }
    point("workspace-removed");
    let id = info.id.clone();
    let attachments = hub.folders.attachments();
    let forgotten = hub
        .database
        .change(move |store| {
            store.remove_session_files(&attachments, &id)?;
            point("attachments-removed");
            store.forget(&id)
        })
        .await;
    hub.news.tell(&info.id);
    match forgotten {
        Ok(()) if copy_is_gone => Reply::Done,
        Ok(()) => Reply::DeletedExceptAgentCopy,
        Err(error) => {
            log::store("a session could not be deleted", &error);
            Reply::Problem(Problem::other(error))
        }
    }
}

async fn remove_folders(hub: &Hub, details: &Details) -> Result<(), String> {
    let info = &details.info;
    let temp = hub.folders.temp(&info.id);
    if let Some(kind) = AgentKind::from_id(&info.agent) {
        let (state, session_temp) = (hub.folders.agents(), temp.clone());
        tokio::task::spawn_blocking(move || {
            essorun_agent::delete_fenced_session(kind, &state, &session_temp)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    }
    if !info.new_worktree {
        return remove(&temp).await;
    }
    let root = hub.folders.workspaces();
    let workspace = workspace_of(details);
    let is_half_made = details.start_commit.is_none();
    let removed = match open_project(hub, &info.project, Needs::Nothing).await {
        Ok(project) if is_half_made => remove_half_made(&project, &workspace, &root).await,
        Ok(project) => match project.remove(&workspace, &root).await {
            Err(Error::NotAWorkspace(_)) if details.delete_anyway => {
                project.forget(&workspace, &root).await
            }
            removed => removed,
        },
        // Perhaps only its disk is not connected, and the project still knows
        // this workspace. So without a clear word we wait for the disk.
        Err(NoProject::Gone(project)) if details.delete_anyway || is_half_made => {
            project.forget(&workspace, &root).await
        }
        Err(error) => return Err(error.to_string()),
    };
    removed.map_err(|error| error.to_string())?;
    remove(&hub.folders.set_aside(&info.id)).await?;
    remove(&temp).await
}

/// Removes a folder of Essorun. It may be large or not there at all.
async fn remove(folder: &std::path::Path) -> Result<(), String> {
    let folder = folder.to_owned();
    let removed =
        tokio::task::spawn_blocking(move || essorun_workspace::remove_tree(&folder)).await;
    removed
        .map_err(|_| "it was not carried out".to_string())?
        .map_err(|error| error.to_string())
}
