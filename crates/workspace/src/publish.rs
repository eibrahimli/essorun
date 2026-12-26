//! From a workspace to the Git host: what was committed, and sending it.
//!
//! Pushing uses the login of the user and cannot run in the fence. So nothing
//! that an agent can write may have a say in it. Git gets only the Git folder of
//! the project, which agents cannot change, an address that was saved before the
//! agent started, and the number of the commit. Before that, we look at everything
//! that the push would send.

use std::{collections::HashMap, time::Duration};

use tokio::time::Instant;

use crate::{
    Error, Project, Remote, Result, Workspace,
    address::{TARGET, Way, without_login},
    git::{Git, Input, line, run_alone},
    newest::{self, missing_remote_branch, not_reached, remote_of, ssh_command},
    pull_request::repository,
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
    Ok(destination(project).await?.map(|found| found.remote))
}

pub(super) struct Destination {
    pub remote: Remote,
    pub tracking: newest::Remote,
    pub fetched: String,
}

async fn destination(project: &Project) -> Result<Option<Destination>> {
    let git = Git::new(&project.git_folder);
    let main = &project.main_branch;
    let Some(remote) = remote_of(&git, main).await? else {
        return Ok(None);
    };
    let name = remote.name.as_str();
    let ask = async |args: &[&str]| -> Result<Vec<String>> {
        let answer = git.ask(args).await?.unwrap_or_default();
        Ok(line(&answer).lines().map(str::to_owned).collect())
    };
    // Git has followed the rules of the user here, such as `insteadOf`.
    let fetched = ask(&["remote", "get-url", name]).await?;
    let Some(fetched) = fetched.into_iter().next() else {
        return Ok(None);
    };
    pushes_to(&git, name, main).await?;
    let mut pushed = ask(&["remote", "get-url", "--push", "--all", name]).await?;
    pushed.sort();
    pushed.dedup();
    let [address] = &pushed[..] else {
        return Err(Error::NotPublished(format!(
            "Git pushes this project to {} places at once, and Essorun can push only to one. Run \
             essorun schedule without --pull-request, or change remote.{name}.pushurl with git \
             config",
            pushed.len()
        )));
    };
    // Many fetch and push in different ways, but from and to the same project.
    let there = repository(&fetched).await;
    let is_same = *address == fetched
        || match (&there, repository(address).await) {
            // GitHub does not look at large and small letters.
            (Some(one), Some(other)) => one.eq_ignore_ascii_case(&other),
            _ => false,
        };
    if !is_same {
        return Err(other_place("the push address of this remote"));
    }
    // A copy on another machine can stand in for the one on the Git host.
    let there = match there {
        None => {
            let key = format!("remote.{name}.url");
            let written = ask(&["config", "--get-all", &key]).await?;
            match written.first() {
                Some(first) => repository(first).await,
                None => None,
            }
        }
        there => there,
    };
    Ok(Some(Destination {
        remote: Remote {
            address: address.clone(),
            main_branch: remote.branch.clone(),
            repository: there,
        },
        tracking: remote,
        fetched,
    }))
}

/// A new login for the same place is fine, and only the new one may work.
pub(super) async fn saved_destination(project: &Project, saved: &Remote) -> Result<Destination> {
    let place = |remote: &Remote| without_login(&remote.address).0;
    let same = |now: &Destination| {
        place(&now.remote) == place(saved)
            && match (&now.remote.repository, &saved.repository) {
                (Some(now), Some(saved)) => now.eq_ignore_ascii_case(saved),
                (None, None) => true,
                _ => false,
            }
    };
    destination(project)
        .await?
        .filter(same)
        .ok_or(Error::DifferentRemote)
}

/// Who works with a copy of a project fetches from the project and pushes to the
/// copy. We would push to the project.
async fn pushes_to(git: &Git, remote: &str, branch: &str) -> Result<()> {
    for name in ["remote.pushDefault", &format!("branch.{branch}.pushRemote")] {
        let value = git.ask(&["config", "--get", name]).await?;
        if value.is_some_and(|value| line(&value) != remote) {
            return Err(other_place(name));
        }
    }
    Ok(())
}

fn other_place(setting: &str) -> Error {
    Error::NotPublished(format!(
        "Git pushes this project to another place than the one from which it fetches. {setting} \
         says so. Essorun cannot make pull requests from such a copy. Run essorun schedule \
         without --pull-request, or change this with git config"
    ))
}

/// How long the remote may take to name its branches.
const PATIENCE: Duration = Duration::from_secs(30);

/// Also those that Git knows from the last fetch. Without an answer of the remote,
/// they are all that we can know.
pub async fn run_branches(project: &Project, remote: &Remote) -> Result<Vec<String>> {
    let git = Git::new(&project.git_folder);
    let now = saved_destination(project, remote).await?;
    let place = format!("refs/remotes/{}/", now.tracking.name);
    let list = [
        "for-each-ref",
        "--format=%(refname)",
        &format!("{place}essorun/"),
    ];
    let names = git.run("list the branches of the remote", &list).await?;
    let names = String::from_utf8_lossy(&names);
    let names = names.lines().filter_map(|name| name.strip_prefix(&place));
    let mut all: Vec<_> = names.map(str::to_owned).collect();
    let look = ["ls-remote", "--quiet", "--", TARGET, "refs/heads/essorun/*"];
    let end = Instant::now() + PATIENCE;
    let found = talk(project, &now.remote.address, &look, end, PATIENCE).await;
    let found = found.unwrap_or_default();
    let names = String::from_utf8_lossy(&found).into_owned();
    let names = names.lines().filter_map(|line| line.split_once('\t'));
    let names = names.filter_map(|(_, name)| name.strip_prefix("refs/heads/"));
    all.extend(names.map(str::to_owned));
    Ok(all)
}

pub async fn push(
    project: &Project,
    remote: &Remote,
    workspace: &Workspace,
    text: &str,
    commit: &str,
    longest: Duration,
) -> Result<bool> {
    let git = Git::new(&project.git_folder);
    let now = saved_destination(project, remote).await?;
    pushes_to(&git, &now.tracking.name, &workspace.branch).await?;
    let address = &now.remote.address;
    let end = Instant::now() + longest;
    let there = format!("refs/heads/{}", workspace.branch);
    let base = format!("refs/heads/{}", remote.main_branch);
    let look = ["ls-remote", "--quiet", "--", TARGET, &there, &base];
    let found = talk(project, address, &look, end, longest).await?;
    match branch_at(&found, &there) {
        Some(known) if known == commit => return Ok(false),
        Some(_) => return Err(Error::NotPublished(OTHER_COMMITS.into())),
        None => {}
    }
    let Some(base_at) = branch_at(&found, &base) else {
        return Err(Error::NotPublished(missing_remote_branch(
            &remote.main_branch,
        )));
    };
    let known = format!("{base_at}^{{commit}}");
    if git.ask(&["cat-file", "-e", &known]).await?.is_none() {
        // Somebody else worked in the meantime. No branch is changed by this.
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
        talk(project, address, &fetch, end, longest).await?;
    }
    only_the_run(&git, project, workspace, text, commit, base_at).await?;
    let what = format!("{commit}:{there}");
    let lease = format!("--force-with-lease={there}:");
    let push = [
        "-c",
        "push.recurseSubmodules=no",
        "push",
        "--porcelain",
        "--no-verify",
        "--no-follow-tags",
        "--no-signed",
        "--recurse-submodules=no",
        &lease,
        "--",
        TARGET,
        &what,
    ];
    let output = talk(project, address, &push, end, longest).await?;
    // The branch could have appeared at this commit just before Git pushed.
    // Only the report of a new branch says that Essorun created it.
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .any(|line| line.starts_with("*\t")))
}

pub async fn check_pushed(
    project: &Project,
    remote: &Remote,
    branch: &str,
    commit: &str,
    longest: Duration,
) -> Result<()> {
    let now = saved_destination(project, remote).await?;
    let there = format!("refs/heads/{branch}");
    let look = ["ls-remote", "--quiet", "--", TARGET, &there];
    let end = Instant::now() + longest;
    let found = talk(project, &now.remote.address, &look, end, longest).await?;
    let why = match branch_at(&found, &there) {
        Some(known) if known == commit => return Ok(()),
        Some(_) => "points to another commit",
        None => "is gone",
    };
    Err(Error::NotPublished(format!(
        "The branch \"{branch}\" on the remote {why}. Restore it to the run's commit {commit}, then \
         try again."
    )))
}

/// What a removal can see or do on the remote.
#[derive(Debug)]
pub enum PushedBranch {
    Gone,
    Changed,
    AtCommit,
}

#[derive(Debug)]
pub enum RemovedBranch {
    Gone,
    Changed,
    Deleted,
}

/// The branches that could belong to runs, from a single look at the remote.
pub struct PushedBranches {
    heads: HashMap<String, String>,
    default: Option<String>,
    main: Option<String>,
    current_main: String,
}

pub async fn pushed_branches(
    project: &Project,
    remote: &Remote,
    longest: Duration,
) -> Result<PushedBranches> {
    let now = saved_destination(project, remote).await?;
    let base = format!("refs/heads/{}", remote.main_branch);
    let look = [
        "ls-remote",
        "--symref",
        "--quiet",
        "--",
        TARGET,
        "HEAD",
        &base,
        "refs/heads/essorun/*",
    ];
    let refs = talk(
        project,
        &now.remote.address,
        &look,
        Instant::now() + longest,
        longest,
    )
    .await?;
    let refs = String::from_utf8_lossy(&refs);
    let heads: HashMap<_, _> = refs
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(commit, name)| name.starts_with("refs/heads/") && valid_commit(commit))
        .map(|(commit, name)| (name.to_owned(), commit.to_owned()))
        .collect();
    Ok(PushedBranches {
        main: heads.get(&base).cloned(),
        heads,
        default: refs.lines().find_map(default_ref).map(str::to_owned),
        current_main: now.remote.main_branch,
    })
}

impl PushedBranches {
    pub fn branch(
        &self,
        project: &Project,
        remote: &Remote,
        branch: &str,
        commit: &str,
    ) -> Result<PushedBranch> {
        let there = removable_ref(project, remote, &self.current_main, branch, commit)?;
        check_default(self.default.as_deref(), &there)?;
        match self.heads.get(&there) {
            None => Ok(PushedBranch::Gone),
            Some(at) if at != commit => Ok(PushedBranch::Changed),
            Some(_) => Ok(PushedBranch::AtCommit),
        }
    }

    pub fn main_commit(&self) -> Option<&str> {
        self.main.as_deref()
    }

    pub async fn on_main(&self, project: &Project, commit: &str) -> Result<Option<bool>> {
        let Some(main) = self.main_commit().filter(|_| valid_commit(commit)) else {
            return Ok(None);
        };
        if main == commit {
            return Ok(Some(true));
        }
        let git = Git::new(&project.git_folder);
        if git.ask(&["cat-file", "-e", main]).await?.is_none()
            || git.ask(&["cat-file", "-e", commit]).await?.is_none()
        {
            return Ok(None);
        }
        let yes = git
            .ask(&[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                commit,
                main,
            ])
            .await?
            .is_some();
        // A shallow repository may lack the part of the history that joins them.
        let shallow = git
            .run(
                "look for shallow history",
                &["rev-parse", "--is-shallow-repository"],
            )
            .await?;
        Ok((yes || line(&shallow) == "false").then_some(yes))
    }
}

pub async fn remove_pushed(
    project: &Project,
    remote: &Remote,
    branch: &str,
    commit: &str,
    longest: Duration,
) -> Result<RemovedBranch> {
    let now = saved_destination(project, remote).await?;
    let there = removable_ref(project, remote, &now.remote.main_branch, branch, commit)?;
    let address = &now.remote.address;
    let end = Instant::now() + longest;
    let look = [
        "ls-remote",
        "--symref",
        "--quiet",
        "--",
        TARGET,
        "HEAD",
        &there,
    ];
    let refs = talk(project, address, &look, end, longest).await?;
    let text = String::from_utf8_lossy(&refs);
    check_default(text.lines().find_map(default_ref), &there)?;
    match branch_at(&refs, &there) {
        None => return Ok(RemovedBranch::Gone),
        Some(at) if at != commit => return Ok(RemovedBranch::Changed),
        Some(_) => {}
    }
    let what = format!(":{there}");
    let lease = format!("--force-with-lease={there}:{commit}");
    let push = [
        "-c",
        "push.recurseSubmodules=no",
        "push",
        "--quiet",
        "--no-verify",
        "--no-follow-tags",
        "--no-signed",
        "--recurse-submodules=no",
        &lease,
        "--",
        TARGET,
        &what,
    ];
    let Err(error) = talk(project, address, &push, end, longest).await else {
        return Ok(RemovedBranch::Deleted);
    };
    if matches!(error, Error::RemoteTimeout(_)) {
        return Err(error);
    }
    // A concurrent push can win after the first look, or the answer can get lost.
    // The lease above is the only permission to delete the branch.
    match talk(project, address, &look, end, longest).await {
        Ok(refs) => match branch_at(&refs, &there) {
            None => return Ok(RemovedBranch::Gone),
            Some(at) if at != commit => return Ok(RemovedBranch::Changed),
            Some(_) => {}
        },
        Err(timeout @ Error::RemoteTimeout(_)) => return Err(timeout),
        Err(_) => {}
    }
    Err(error)
}

fn default_ref(line: &str) -> Option<&str> {
    line.strip_prefix("ref: ")?.strip_suffix("\tHEAD")
}

fn check_default(default: Option<&str>, branch: &str) -> Result<()> {
    if default == Some(branch) {
        return Err(Error::NotPublished(
            "This branch is the main branch of the remote.".into(),
        ));
    }
    Ok(())
}

fn removable_ref(
    project: &Project,
    saved: &Remote,
    current_main: &str,
    branch: &str,
    commit: &str,
) -> Result<String> {
    if !branch.starts_with("essorun/")
        || [
            project.main_branch.as_str(),
            &saved.main_branch,
            current_main,
        ]
        .contains(&branch)
        || !valid_commit(commit)
    {
        return Err(Error::NotPublished(
            "Essorun could not verify the branch of this run.".into(),
        ));
    }
    Ok(format!("refs/heads/{branch}"))
}

/// Everything that a push sends is either on the main branch of the remote, or it is
/// the one commit of this run. So nothing goes out that somebody still keeps for
/// themselves, wherever it came from.
async fn only_the_run(
    git: &Git,
    project: &Project,
    workspace: &Workspace,
    text: &str,
    commit: &str,
    base_at: &str,
) -> Result<()> {
    let new = [
        "--no-replace-objects",
        "rev-list",
        "--max-count=2",
        commit,
        "--not",
        base_at,
        "--",
    ];
    let new = git.run("compare the commits with the remote", &new).await?;
    let new = line(&new);
    let of_the_run = find_commit(project, workspace, text).await?;
    if new.is_empty() || (new == commit && of_the_run.as_deref() == Some(commit)) {
        return Ok(());
    }
    Err(Error::NotPublished(format!(
        "The branch {} has commits that this run did not make and that are not on the remote. \
         Essorun does not publish them. Look at them with git log. When everybody may see them, \
         push the branch by hand.",
        workspace.branch
    )))
}

fn branch_at<'a>(refs: &'a [u8], branch: &str) -> Option<&'a str> {
    std::str::from_utf8(refs).ok()?.lines().find_map(|line| {
        let (commit, name) = line.split_once('\t')?;
        (name == branch && valid_commit(commit)).then_some(commit)
    })
}

fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
}

const OTHER_COMMITS: &str = "The remote already has this branch with other commits, and Essorun \
    never overwrites anything. Give that branch another name on the remote.";

/// Runs a Git command that goes to the remote.
async fn talk(
    project: &Project,
    address: &str,
    args: &[&str],
    end: Instant,
    longest: Duration,
) -> Result<Vec<u8>> {
    let git = Git::new(&project.git_folder);
    let mut command = Way::to(address).checked_command(&git, args).await?;
    // The address can be a folder next to the project.
    command.current_dir(&project.folder);
    if let Some(ssh) = ssh_command(&git).await? {
        command.env("GIT_SSH_COMMAND", ssh);
    }
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Error::RemoteTimeout(longest));
    }
    let Some(answer) = run_alone(left, command, Input::Nothing).await? else {
        return Err(Error::RemoteTimeout(longest));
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
    if has(&["non-fast-forward", "fetch first", "stale info"]) {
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
    format!("Git could not talk to the remote: {why}.")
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
