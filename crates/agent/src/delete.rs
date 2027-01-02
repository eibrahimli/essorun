//! Deleting the agent's own copy of a conversation, without opening it.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{process::Command, time::timeout};

use crate::{
    Agent, AgentCommand, AgentKind, Error, Result, StartOptions, clean_environment, own,
    session::Home,
};

/// How long Codex may take. Normally it needs about two seconds.
const LONGEST: Duration = Duration::from_secs(60);
const WHAT: &str = "delete the conversation";

/// Deletes the agent's own copy of the conversation `id`. It must not be open
/// in any process. The agent works in the folders of `options`, and never sees
/// a project.
///
/// `true` means that nothing of it is left, also when nothing was there.
/// `false` means that something stays.
///
/// OpenCode keeps all conversations in one database. We only know that it says
/// yes. Old bytes can stay in the log file of that database until it writes
/// over them, and so can the text of our rules.
pub async fn delete_copy(command: &AgentCommand, options: StartOptions, id: &str) -> Result<bool> {
    if options.kind.needs_fence() {
        return with_its_folder(command, options, id).await;
    }
    let program = command.env.iter().find(|(name, _)| name == "CODEX_PATH");
    match (options.kind, program) {
        (AgentKind::Codex, Some((_, program))) => codex(program, command, &options, id).await,
        _ => through_the_connector(command, options, id).await,
    }
}

/// The conversation is in a folder of its session, or at least what belongs to it.
async fn with_its_folder(command: &AgentCommand, options: StartOptions, id: &str) -> Result<bool> {
    let strange = || Error::Agent("the conversation has a strange name".into());
    let (key, name) = own::split_id(id).ok_or_else(strange)?;
    let (kind, state) = (options.kind, options.state.clone());
    let deleted = match kind {
        // All of its conversations are in one database.
        AgentKind::OpenCode => through_the_connector(command, options, name).await?,
        _ => true,
    };
    let key = key.to_owned();
    let folder = move || own::delete(kind, &state, &key);
    // When nobody can look, nobody can promise that it is gone.
    let gone = tokio::task::spawn_blocking(folder).await.unwrap_or(false);
    Ok(deleted && gone)
}

async fn through_the_connector(
    command: &AgentCommand,
    options: StartOptions,
    id: &str,
) -> Result<bool> {
    let (agent, _events) = Agent::start(command, options).await?;
    let deleted = agent.delete(id).await;
    agent.stop().await;
    match deleted {
        // It was not there any more.
        Err(Error::ConversationMissing) => Ok(true),
        deleted => deleted,
    }
}

/// The connector of Codex says that it deletes a conversation, but it only moves
/// it into an archive. Codex itself can delete it for good.
async fn codex(
    program: &OsStr,
    command: &AgentCommand,
    options: &StartOptions,
    id: &str,
) -> Result<bool> {
    // The name becomes a word on a command line.
    let good = |letter: char| letter.is_ascii_alphanumeric() || letter == '-';
    if id.is_empty() || id.starts_with('-') || !id.chars().all(good) {
        return Err(Error::Agent("the conversation has a strange name".into()));
    }
    let mut environment = clean_environment();
    environment.extend(command.env.iter().cloned());
    // The settings folder of Essorun, and never the one of the user.
    let home = Home::prepare(options.kind, &options.state, &environment)?;
    environment.extend(home.environment());
    environment.push(("TMPDIR".into(), options.limits.temp.clone().into()));
    let worked = run(program, &options.limits.workspace, environment, id).await?;
    let folder = options.state.join("codex");
    let id = id.to_owned();
    let look = move || {
        remove_shell_settings(&folder, &id);
        is_left(&folder, &id, !worked)
    };
    // When nobody can look, nobody can promise that it is gone.
    Ok(!tokio::task::spawn_blocking(look).await.unwrap_or(true))
}

/// Says whether Codex reported no problem.
async fn run(
    program: &OsStr,
    folder: &Path,
    environment: Vec<(OsString, OsString)>,
    id: &str,
) -> Result<bool> {
    let mut child = Command::new(program)
        .args(["delete", "--force", "--", id])
        .current_dir(folder)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(Error::Start)?;
    let group = child.id().and_then(|pid| i32::try_from(pid).ok());
    match timeout(LONGEST, child.wait()).await {
        Ok(status) => Ok(status.map_err(Error::Start)?.success()),
        Err(_) => {
            // It is not collected yet, so the number is still its own.
            if let Some(group) = group {
                let _ = killpg(Pid::from_raw(group), Signal::SIGKILL);
            }
            Err(Error::Timeout { what: WHAT })
        }
    }
}

/// While a conversation is open, Codex keeps the settings of the user's shell in a
/// file with its name. After a `kill -9` this file stays, also when Codex deletes
/// the conversation. [`is_left`] notices when it cannot be removed.
fn remove_shell_settings(folder: &Path, id: &str) {
    let files = fs::read_dir(folder.join("shell_snapshots"));
    for file in files.into_iter().flatten().flatten() {
        let name = file.file_name();
        let of_this_one = name.to_string_lossy().starts_with(&format!("{id}."));
        if of_this_one && file.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = fs::remove_file(file.path());
        }
    }
}

/// Codex keeps each conversation in a file with its name, and a list of all.
/// Codex fails when it does not know a conversation, but also when it could not
/// delete it. In doubt, its databases are read too. After a success they are
/// not: a database can hold an old name in a part that it does not use any more.
fn is_left(folder: &Path, id: &str, in_doubt: bool) -> bool {
    const TALKS: [&str; 2] = ["sessions", "archived_sessions"];
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.into_iter().any(|entry| {
        let (name, path) = (entry.file_name(), entry.path());
        let name = name.to_string_lossy();
        // Links are not followed. One of them leads to the login of the user.
        let Ok(kind) = entry.file_type() else {
            return true;
        };
        if name.contains(id) {
            return true;
        }
        if kind.is_dir() {
            // Another conversation may talk about this one. That does not count.
            let in_doubt = in_doubt && !TALKS.contains(&&*name);
            return is_left(&path, id, in_doubt);
        }
        kind.is_file() && (in_doubt || name == "session_index.jsonl") && holds(&path, id)
    })
}

fn holds(file: &PathBuf, id: &str) -> bool {
    match fs::read(file) {
        Ok(text) => text.windows(id.len()).any(|part| part == id.as_bytes()),
        // It was deleted while we looked.
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}
