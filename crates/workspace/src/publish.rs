//! From a workspace to the Git host: what was committed, and sending it.
//!
//! Pushing uses the login of the user and cannot run in the fence. So nothing
//! that an agent can write may have a say in it. Git gets only the Git folder of
//! the project, which agents cannot change, an address that was saved before the
//! agent started, and the number of the commit.

use std::time::Duration;

use tokio::time::Instant;

use crate::{
    Error, Project, Remote, Result, Workspace,
    git::{Git, Input, line, run_alone},
    newest::{not_reached, remote_of, ssh_command},
};

pub async fn has_branch(project: &Project, branch: &str) -> Result<bool> {
    let name = format!("refs/heads/{branch}");
    let there = ["show-ref", "--verify", "--quiet", &name];
    let found = Git::new(&project.git_folder).ask(&there).await?;
    Ok(found.is_some())
}

pub async fn find_commit(
    project: &Project,
    workspace: &Workspace,
    text: &str,
) -> Result<Option<String>> {
    let git = Git::new(&project.git_folder);
    let new = format!("{}..refs/heads/{}", workspace.start, workspace.branch);
    let format = "--format=%x00%H%n%B";
    let list = [
        "log",
        "--no-show-signature",
        format,
        "--end-of-options",
        &new,
        "--",
    ];
    let all = git.run("read the commits of the workspace", &list).await?;
    let all = String::from_utf8_lossy(&all).into_owned();
    let mut commits = all.split('\0').filter_map(|commit| commit.split_once('\n'));
    let found = commits.find(|(_, message)| message.lines().any(|line| line == text));
    Ok(found.map(|(number, _)| number.to_owned()))
}

pub async fn new_commit(project: &Project, workspace: &Workspace) -> Result<Option<String>> {
    let git = Git::new(&project.git_folder);
    let name = format!("refs/heads/{}", workspace.branch);
    let last = git.commit_of(&name).await?;
    Ok(last.filter(|last| *last != workspace.start))
}

pub async fn remote(project: &Project) -> Result<Option<Remote>> {
    let git = Git::new(&project.git_folder);
    let Some(remote) = remote_of(&git, &project.main_branch).await? else {
        return Ok(None);
    };
    // As the user wrote it. Git changes it with `url.<base>.insteadOf` when it is
    // used, and that must happen only once.
    for setting in ["pushurl", "url"] {
        let name = format!("remote.{}.{setting}", remote.name);
        let found = git.ask(&["config", "--get-all", &name]).await?;
        let found = found.map(|all| line(&all)).unwrap_or_default();
        if let Some(address) = found.lines().next().filter(|address| !address.is_empty()) {
            return Ok(Some(Remote {
                address: address.to_owned(),
                main_branch: remote.branch,
            }));
        }
    }
    Ok(None)
}

pub async fn push(
    project: &Project,
    address: &str,
    branch: &str,
    commit: &str,
    longest: Duration,
) -> Result<()> {
    let end = Instant::now() + longest;
    let there = format!("refs/heads/{branch}");
    let look = ["ls-remote", "--quiet", "--", address, &there];
    let found = talk(project, &look, end, longest).await?;
    let found = String::from_utf8_lossy(&found).into_owned();
    let mut found = found.lines().filter_map(|line| line.split_once('\t'));
    match found.find(|(_, name)| *name == there) {
        Some((number, _)) if number == commit => return Ok(()),
        Some(_) => return Err(Error::NotPublished(OTHER_COMMITS.into())),
        None => {}
    }
    let what = format!("{commit}:{there}");
    let push = [
        "-c",
        "push.recurseSubmodules=no",
        "push",
        "--quiet",
        "--no-verify",
        "--no-follow-tags",
        "--no-signed",
        "--recurse-submodules=no",
        "--",
        address,
        &what,
    ];
    talk(project, &push, end, longest).await.map(|_| ())
}

const OTHER_COMMITS: &str = "The remote already has this branch with other commits, and Essorun \
    never overwrites anything.";

/// Runs a Git command that goes to the remote.
async fn talk(
    project: &Project,
    args: &[&str],
    end: Instant,
    longest: Duration,
) -> Result<Vec<u8>> {
    let git = Git::new(&project.git_folder);
    let mut command = git.command(args)?;
    // The address can be a folder next to the project.
    command.current_dir(&project.folder);
    if let Some(ssh) = ssh_command(&git).await? {
        command.env("GIT_SSH_COMMAND", ssh);
    }
    let left = end.saturating_duration_since(Instant::now());
    let Some(answer) = run_alone(left, command, Input::Nothing).await? else {
        return Err(Error::NotPublished(format!(
            "The branch could not be pushed within {} seconds.",
            longest.as_secs()
        )));
    };
    if !answer.status.success() {
        return Err(Error::NotPublished(reason(&answer.errors)));
    }
    Ok(answer.output)
}

/// Never shows the text of Git, because it can hold an address with a password.
fn reason(errors: &[u8]) -> String {
    let text = String::from_utf8_lossy(errors).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["non-fast-forward", "fetch first"]) {
        return OTHER_COMMITS.into();
    }
    if has(&["lfs"]) {
        return "The remote wants the large files of Git LFS first, and Essorun cannot send them. \
                Push the branch by hand."
            .into();
    }
    if has(&["remote rejected", "pre-receive hook declined"]) {
        return "The remote refused the branch. Perhaps its rules do not allow this name or these \
                files."
            .into();
    }
    let why = not_reached(&text).unwrap_or_else(|| "try it by hand to see why".into());
    format!("The branch could not be pushed: {why}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_never_shows_the_address() {
        let secret = "https://me:secret@example.org/x.git";
        for text in [
            format!("fatal: Authentication failed for '{secret}'"),
            format!("To {secret}\n ! [remote rejected] a -> a (pre-receive hook declined)"),
            format!("To {secret}\n ! [rejected] a -> a (fetch first)"),
            format!("fatal: something new about {secret}"),
        ] {
            let reason = reason(text.as_bytes());
            assert!(!reason.contains("secret") && !reason.contains("example"));
        }
    }
}
