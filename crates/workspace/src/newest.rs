//! Finds the newest version of the main branch.
//!
//! Which one is the newest? When the fetch works, it is the branch of the
//! remote. There is one exception: when the local branch holds everything that
//! the remote has and more, the local one is newer, and nothing is missing in
//! it. When both have commits of their own, neither is newer. Then the remote
//! counts, because everybody works with that one.
//!
//! The work of a run with a pull request is published. So it never starts from the
//! local branch: that could hold commits which nobody else may see yet.

use std::{ffi::OsString, time::Duration};

use crate::{
    Error, Project, Result, Source,
    address::{TARGET, Way, without_login},
    git::{self, Git, Input, line, run_for},
    publish::saved_destination,
    ref_lock,
};

/// How long the remote may take.
const PATIENCE: Duration = Duration::from_secs(30);

/// Where the main branch is on the remote.
pub struct Remote {
    pub name: String,
    pub branch: String,
}

impl Remote {
    /// The branch in which Git keeps the last version that it fetched.
    fn tracking(&self) -> String {
        format!("refs/remotes/{}/{}", self.name, self.branch)
    }
}

pub(super) enum Start {
    Newest,
    Saved(crate::Remote),
    #[cfg(debug_assertions)]
    Local,
}

/// The commit, and where it came from.
pub async fn newest(project: &Project, start: Start) -> Result<(String, Source)> {
    newest_within(project, PATIENCE, start).await
}

async fn newest_within(
    project: &Project,
    patience: Duration,
    start: Start,
) -> Result<(String, Source)> {
    let git = Git::new(&project.git_folder);
    let main = &project.main_branch;
    let missing = || Error::NoBranch(main.clone());
    let local = git.commit_of(&format!("refs/heads/{main}")).await?;
    let remote_only = !matches!(start, Start::Newest);
    let (remote, address) = match start {
        Start::Saved(saved) => {
            let mut found = saved_destination(project, &saved).await?;
            found.tracking.branch = saved.main_branch;
            (Some(found.tracking), Some(found.fetched))
        }
        Start::Newest => (remote_of(&git, main).await?, None),
        #[cfg(debug_assertions)]
        Start::Local => (None, None),
    };
    let Some(remote) = remote else {
        return Ok((local.ok_or_else(missing)?, Source::LocalNoRemote));
    };
    let fetched = fetch(project, &git, &remote, address.as_deref(), patience).await?;
    let theirs = git.commit_of(&remote.tracking()).await?;
    if remote_only {
        return match (theirs, fetched) {
            (Some(commit), Ok(())) => Ok((commit, Source::Remote)),
            (Some(commit), Err(reason)) => Ok((commit, Source::LastKnownRemote(reason))),
            (None, fetched) => {
                let reason = fetched.err().unwrap_or_else(|| "it is empty".into());
                Err(no_remote_branch(&remote.branch, &reason))
            }
        };
    }
    if let Err(reason) = fetched {
        let commit = local.or(theirs).ok_or_else(missing)?;
        return Ok((commit, Source::LocalAfterProblem(reason)));
    }
    let theirs = theirs.ok_or_else(missing)?;
    if let Some(local) = local.filter(|local| *local != theirs) {
        let ahead = ["merge-base", "--is-ancestor", &theirs, &local];
        if git.ask(&ahead).await?.is_some() {
            return Ok((local, Source::LocalAhead));
        }
    }
    Ok((theirs, Source::Remote))
}

fn no_remote_branch(branch: &str, reason: &str) -> Error {
    Error::NotPublished(format!(
        "A run with a pull request starts from the branch \"{branch}\" of the remote, and Git does \
         not have it: {reason}"
    ))
}

pub(super) fn missing_remote_branch(branch: &str) -> String {
    format!(
        "The remote has no branch named \"{branch}\". Push that branch to the remote, then try again."
    )
}

/// The remote that the main branch belongs to, else `origin`, else the only one.
pub async fn remote_of(git: &Git, main: &str) -> Result<Option<Remote>> {
    let all = git.run("list the remotes", &["remote"]).await?;
    let all = String::from_utf8_lossy(&all).into_owned();
    let all: Vec<&str> = all.lines().collect();
    let setting = async |name: &str| -> Result<Option<String>> {
        let name = format!("branch.{main}.{name}");
        Ok(git
            .ask(&["config", "--get", &name])
            .await?
            .map(|text| line(&text)))
    };
    let chosen = setting("remote").await?;
    if let Some(name) = chosen.filter(|name| all.contains(&name.as_str())) {
        let merge = setting("merge").await?.unwrap_or_default();
        let branch = merge.strip_prefix("refs/heads/").unwrap_or(main).into();
        return Ok(Some(Remote { name, branch }));
    }
    let name = match all[..] {
        [only] => only,
        _ if all.contains(&"origin") => "origin",
        _ => return Ok(None),
    };
    Ok(Some(Remote {
        name: name.into(),
        branch: main.into(),
    }))
}

/// Updates only the one branch of the remote. The inner error is for the user.
async fn fetch(
    project: &Project,
    git: &Git,
    remote: &Remote,
    saved_address: Option<&str>,
    patience: Duration,
) -> Result<Result<(), String>> {
    let lock = ref_lock::Fetch::begin(&project.git_folder, &remote.tracking());
    let fetched = fetch_with(&lock, project, git, remote, saved_address, patience).await;
    lock.end();
    fetched
}

async fn fetch_with(
    lock: &ref_lock::Fetch,
    project: &Project,
    git: &Git,
    remote: &Remote,
    saved_address: Option<&str>,
    patience: Duration,
) -> Result<Result<(), String>> {
    let what = format!("+refs/heads/{}:{}", remote.branch, remote.tracking());
    let way = match saved_address {
        Some(address) => Some(Way::to(address)),
        None => {
            let address = git.ask(&["remote", "get-url", &remote.name]).await?;
            let address = address.map(|address| line(&address)).unwrap_or_default();
            without_login(&address).1.map(|_| Way::to(&address))
        }
    };
    let name = way.as_ref().map_or(remote.name.as_str(), |_| TARGET);
    let args = [
        "fetch",
        "--quiet",
        "--no-tags",
        "--no-prune",
        "--no-recurse-submodules",
        "--no-write-fetch-head",
        "--no-auto-maintenance",
        // Without this, Git also updates what the project names for a fetch.
        "--refmap=",
        "--",
        name,
        &what,
    ];
    let ssh = ssh_command(git).await?;
    let end = tokio::time::Instant::now() + patience;
    loop {
        let mut command = match &way {
            Some(way) => way.checked_command(git, &args).await?,
            None => git.command(&args)?,
        };
        // The address of the remote can be a folder next to the project.
        command.current_dir(&project.folder);
        if let Some(ssh) = &ssh {
            command.env("GIT_SSH_COMMAND", ssh);
        }
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        let Some(answer) = run_for(left, command, Input::Nothing).await? else {
            return Ok(Err(format!(
                "the remote did not answer within {} seconds",
                patience.as_secs()
            )));
        };
        if answer.status.success() {
            return Ok(Ok(()));
        }
        if !git::is_busy(&answer.errors) {
            return Ok(Err(reason(&answer.errors, &remote.branch)));
        }
        // Another session fetches at this moment, or a Git of ours was killed.
        lock.clear();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The SSH command of the user, which then never asks. `None` when the user has
/// another program for it, because we do not know the options of that one.
pub async fn ssh_command(git: &Git) -> Result<Option<OsString>> {
    let own = match std::env::var_os("GIT_SSH_COMMAND") {
        Some(own) => Some(own),
        None => {
            let own = git.ask(&["config", "--get", "core.sshCommand"]).await?;
            own.map(|own| line(&own).into())
        }
    };
    let variant = git.ask(&["config", "--get", "ssh.variant"]).await?;
    let other = variant.is_some_and(|variant| !matches!(&*line(&variant), "ssh" | "auto"));
    if other || (own.is_none() && std::env::var_os("GIT_SSH").is_some()) {
        return Ok(own);
    }
    let mut command = own.unwrap_or_else(|| "ssh".into());
    command.push(" -oBatchMode=yes");
    Ok(Some(command))
}

/// Never shows the text of Git, because it can hold an address with a password.
fn reason(errors: &[u8], branch: &str) -> String {
    let text = String::from_utf8_lossy(errors).to_lowercase();
    if text.contains("couldn't find remote ref") {
        return missing_remote_branch(branch);
    }
    let why = not_reached(&text).unwrap_or_else(|| "Git could not fetch from the remote".into());
    format!("{why}. Try git fetch by hand to see why")
}

/// Why Git could not talk to the remote. `None` when it is something else.
/// `text` has only small letters.
pub fn not_reached(text: &str) -> Option<String> {
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let reason = if has(&[
        "could not resolve host",
        "name or service not known",
        "unable to look up",
    ]) {
        "the address of the remote was not found. Is this machine online?"
    } else if has(&["host key verification failed"]) {
        "SSH does not know the remote yet. Connect to it once by hand"
    } else if has(&[
        "authentication failed",
        "terminal prompts disabled",
        "could not read username",
        "could not read password",
        "permission denied",
        "error: 401",
        "error: 403",
    ]) {
        "the remote did not accept the login of this machine"
    } else if has(&[
        "not found",
        "does not appear to be a git repository",
        "does not exist",
    ]) {
        "the remote does not have this project, or this machine may not see it"
    } else if has(&[
        "timed out",
        "connection refused",
        "connection reset",
        "unable to connect",
        "failed to connect",
        "couldn't connect",
        "unreachable",
        "hung up",
    ]) {
        "the remote could not be reached"
    } else {
        return None;
    };
    Some(reason.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_never_shows_the_address() {
        let secret = "https://me:secret@example.org/x.git";
        for text in [
            format!("fatal: Authentication failed for '{secret}'"),
            format!("fatal: unable to access '{secret}': Could not resolve host: example.org"),
            format!("fatal: something new about {secret}"),
        ] {
            let reason = reason(text.as_bytes(), "main");
            assert!(!reason.contains("secret") && !reason.contains("example"));
        }
    }

    /// The remote takes the connection and then says nothing.
    #[tokio::test]
    async fn a_silent_remote_does_not_stop_us() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("git://{}/x", silent.local_addr().unwrap());
        let script = "git init -q -b main . && git -c user.name=a -c user.email=a@example.org \
             commit -q --allow-empty -m one && git remote add origin \"$1\"";
        let done = std::process::Command::new("/bin/sh")
            .args(["-c", script, "sh", &address])
            .current_dir(&folder)
            .status();
        assert!(done.unwrap().success());
        let project = Project {
            git_folder: folder.join(".git"),
            folder,
            main_branch: "main".into(),
            hidden: Vec::new(),
        };
        let patience = Duration::from_secs(1);
        let started = std::time::Instant::now();
        let (_, source) = newest_within(&project, patience, Start::Newest)
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            source,
            Source::LocalAfterProblem("the remote did not answer within 1 seconds".into())
        );
    }
}
