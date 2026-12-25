//! From a workspace to the Git host: what was committed, and sending it.
//!
//! Pushing uses the login of the user and cannot run in the fence. So nothing
//! that an agent can write may have a say in it. Git gets only the Git folder of
//! the project, which agents cannot change, an address that was saved before the
//! agent started, and the number of the commit.

use std::{ffi::OsStr, time::Duration};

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
    let key = format!("remote.{}.url", remote.name);
    let Some(address) = git.ask(&["config", "--get-all", &key]).await? else {
        return Ok(None);
    };
    let address = line(&address);
    let Some(address) = address.lines().next().filter(|address| !address.is_empty()) else {
        return Ok(None);
    };
    check_push_remote(&git, &project.main_branch, &remote.name).await?;
    let endpoint = git
        .run(
            "read the address of the remote",
            &["ls-remote", "--get-url", "--", &remote.name],
        )
        .await?;
    let endpoint = line(&endpoint);
    let push = git
        .run(
            "read where Git pushes",
            &["remote", "get-url", "--push", "--all", &remote.name],
        )
        .await?;
    if !line(&push).lines().eq([endpoint.as_str()]) {
        return Err(different_remote());
    }
    safe_endpoint(&endpoint)?;
    Ok(Some(Remote {
        address: address.into(),
        main_branch: remote.branch,
        endpoint,
    }))
}

async fn check_push_remote(git: &Git, branch: &str, remote: &str) -> Result<()> {
    for name in ["remote.pushDefault", &format!("branch.{branch}.pushRemote")] {
        let value = git.ask(&["config", "--get", name]).await?;
        if value.is_some_and(|value| line(&value) != remote) {
            return Err(different_remote());
        }
    }
    Ok(())
}

fn different_remote() -> Error {
    Error::NotPublished(
        "Git fetches and pushes to different places. Run git remote -v and check remote.pushDefault,          branch.<name>.pushRemote and the push URL before using a pull request job."
            .into(),
    )
}

fn safe_endpoint(endpoint: &str) -> Result<()> {
    if let Some((scheme, rest)) = endpoint.split_once("://")
        && (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && (rest
            .split('/')
            .next()
            .is_some_and(|host| host.contains('@'))
            || rest.contains(['?', '#']))
    {
        return Err(Error::NotPublished(
            "The remote URL may contain a login. Use git remote set-url with an address without              login details, and use a Git credential helper or SSH."
                .into(),
        ));
    }
    Ok(())
}

/// A name for the saved address. Git reads the address from its configuration
/// environment, so it never appears among the arguments we pass to Git.
const TARGET: &str = "essorun-publish";

pub async fn remote_branches(project: &Project, remote: &Remote, longest: Duration) -> Vec<String> {
    let end = Instant::now() + longest;
    let look = ["ls-remote", "--quiet", "--heads", "--", TARGET];
    let refs = talk(project, &remote.address, &look, end, longest).await;
    String::from_utf8_lossy(&refs.unwrap_or_default())
        .lines()
        .filter_map(|line| line.split_once("\trefs/heads/"))
        .map(|(_, branch)| branch.to_owned())
        .collect()
}

pub async fn push_run(
    project: &Project,
    remote: &Remote,
    workspace: &Workspace,
    commit: &str,
    run_line: &str,
    longest: Duration,
) -> Result<()> {
    let git = Git::new(&project.git_folder);
    // Keep using the saved destination. If Git has been set up to push to a
    // different place from where it fetches, the user must decide.
    if remote_of(&git, &project.main_branch).await?.is_some() {
        self::remote(project).await?;
        if let Some(current) = remote_of(&git, &project.main_branch).await? {
            check_push_remote(&git, &workspace.branch, &current.name).await?;
        }
    }
    let settings = target(&remote.address);
    let read = ["remote", "get-url", "--push", "--all", TARGET];
    let answer = crate::git::run(git.command_with(&read, &settings)?, Input::Nothing).await?;
    if !answer.status.success() || !line(&answer.output).lines().eq([remote.endpoint.as_str()]) {
        return Err(Error::NotPublished(
            "Git now sends the saved address somewhere else. Check git config --list and restore              the URL rule before running essorun job retry."
                .into(),
        ));
    }
    safe_endpoint(&remote.endpoint)?;
    let end = Instant::now() + longest;
    let branch = format!("refs/heads/{}", workspace.branch);
    let base = format!("refs/heads/{}", remote.main_branch);
    let look = ["ls-remote", "--quiet", "--", TARGET, &branch, &base];
    let found = talk(project, &remote.address, &look, end, longest).await?;
    if already_there(&found, &branch, commit)? {
        return Ok(());
    }
    let missing = || {
        Error::NotPublished(format!(
            "Git could not check the remote branch \"{}\". Run git fetch and then essorun job retry.",
            remote.main_branch
        ))
    };
    let tip = branch_at(&found, &base).ok_or_else(missing)?;
    if git
        .ask(&["cat-file", "-e", &format!("{tip}^{{commit}}")])
        .await?
        .is_none()
    {
        let fetch = [
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-prune",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--refmap=",
            "--",
            TARGET,
            &base,
        ];
        talk(project, &remote.address, &fetch, end, longest).await?;
    }
    let list = [
        "--no-replace-objects",
        "rev-list",
        "--max-count=2",
        commit,
        "--not",
        tip,
        "--",
    ];
    let new = git.ask(&list).await?.ok_or_else(missing)?;
    if !new.is_empty()
        && (line(&new) != commit
            || find_commit(project, workspace, run_line).await?.as_deref() != Some(commit))
    {
        return Err(Error::NotPublished(
            "The branch contains commits from outside this run that are missing on the remote.              Use essorun where to find the workspace and check its Git history."
                .into(),
        ));
    }
    send(project, &remote.address, &branch, commit, end, longest).await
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
    let look = ["ls-remote", "--quiet", "--", TARGET, &there];
    let found = talk(project, address, &look, end, longest).await?;
    if already_there(&found, &there, commit)? {
        return Ok(());
    }
    send(project, address, &there, commit, end, longest).await
}

fn branch_at<'a>(refs: &'a [u8], branch: &str) -> Option<&'a str> {
    std::str::from_utf8(refs).ok()?.lines().find_map(|line| {
        let (commit, name) = line.split_once('\t')?;
        (name == branch
            && matches!(commit.len(), 40 | 64)
            && commit.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(commit)
    })
}

fn already_there(refs: &[u8], branch: &str, commit: &str) -> Result<bool> {
    match branch_at(refs, branch) {
        Some(number) if number == commit => Ok(true),
        Some(_) => Err(Error::NotPublished(OTHER_COMMITS.into())),
        None => Ok(false),
    }
}

async fn send(
    project: &Project,
    address: &str,
    branch: &str,
    commit: &str,
    end: Instant,
    longest: Duration,
) -> Result<()> {
    let what = format!("{commit}:{branch}");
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
        TARGET,
        &what,
    ];
    talk(project, address, &push, end, longest)
        .await
        .map(|_| ())
}

const OTHER_COMMITS: &str = "The remote already has this branch with other commits, and Essorun \
    never overwrites anything.";

fn target(address: &str) -> [(&str, &OsStr); 2] {
    [
        ("remote.essorun-publish.url", OsStr::new(address)),
        ("remote.essorun-publish.pushurl", OsStr::new(address)),
    ]
}

/// Runs a Git command that goes to the remote.
async fn talk(
    project: &Project,
    address: &str,
    args: &[&str],
    end: Instant,
    longest: Duration,
) -> Result<Vec<u8>> {
    let git = Git::new(&project.git_folder);
    let settings = target(address);
    let lookup = ["ls-remote", "--get-url", "--", TARGET];
    let resolved = crate::git::run(git.command_with(&lookup, &settings)?, Input::Nothing).await?;
    if resolved.status.success() {
        safe_endpoint(&line(&resolved.output))?;
    }
    let mut command = git.command_with(args, &settings)?;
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
