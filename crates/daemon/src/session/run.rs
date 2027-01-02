//! What comes after the work of the agent, when the session belongs to a run of a
//! job: the check, the commit, the push and the pull request.
//!
//! ```text
//! the agent works ─► checking ─► committing ─► pushing ─► over
//!        ▲              │
//!        └── it failed ─┘
//! ```
//!
//! # At most one commit and one pull request
//!
//! Every step is saved before it starts, together with the end of the step
//! before it. When the daemon dies, the next one does the last saved step again:
//!
//! - **checking**: first put the work of the agent back, because the last check can have
//!   changed it. Then the check runs again with the same saved work.
//! - **committing**: first look whether the branch already has a commit with the
//!   line `Essorun-Run: <id>`. Commit only when it is not there.
//! - **pushing**: Git never sends the same commit twice. Then look whether there
//!   is a pull request for this branch, and make one only when there is none.
//!   GitHub itself refuses a second one for the same branch.
//!
//! "Try again" of the user goes the same way. After a failed commit, a run with a
//! check begins with the project's current check command: the user can have
//! changed the work or the command since then.
//!
//! # What a pull request holds
//!
//! Everybody can see it. So the branch starts from what the remote has, only the
//! commit of the run is pushed, and the text is what the agent said while it worked
//! on the run. What the user and the agent say in between or later is only a talk.
//!
//! # A run that is over
//!
//! Its session becomes a normal one. The user can write to it, but nothing is
//! checked, committed or pushed by itself any more.

use std::{
    pin::pin,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use essorun_core::api::{JobResult, ProjectSettings, RunState, SessionState};
use essorun_store::daemon::{Change, Details, Outcome, Run, RunChange, Target};
use essorun_workspace::{
    Error, LeftOut, Leftovers, PullRequest, Remote, RunCommitDifference, Workspace,
    fence::{Cache, Ended, Fence},
};
use tokio::sync::{Mutex, oneshot};

use super::{
    Break, Session,
    open::{Needs, open_saved_project},
    owed::Owed,
    prepare::{named_path, named_paths, workspace_of},
};
use crate::{
    folders,
    hub::{Hub, notice},
    log, point, words,
};

/// After so many failed checks the run is over.
const MOST_CHECKS: u32 = 3;

/// How a run ends when nothing else was said.
const NOT_CHECKED: Outcome = Outcome {
    state: RunState::FinishedNotChecked,
    reason: None,
};

/// What the agent has left behind, before a check runs.
enum Work {
    Nothing,
    Something,
    /// The run has its commit already. It keeps its saved outcome.
    Committed,
}

pub fn saved_remote(target: Target) -> Remote {
    Remote {
        address: target.address,
        main_branch: target.main_branch,
        repository: Some(target.repository),
    }
}

impl Session {
    pub(super) fn open_work(
        &self,
        details: &Details,
    ) -> impl Future<Output = Result<(), String>> + use<> {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let details = details.clone();
        let opens = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            hub.watched(&id, reopen_paused_work(&hub, &details)).await
        });
        async move {
            opens
                .await
                .map_err(|_| "the work could not be reopened".to_owned())?
        }
    }

    pub(super) async fn reopen_stopped_work(&mut self) {
        if let Ok(details) = self.details().await {
            self.reopen_after_failure(&details).await;
        }
    }

    /// Lets what comes now count as work. `true` when only the last picture could be used.
    pub(super) fn resume_work(
        &self,
        details: &Details,
        for_agent: bool,
    ) -> impl Future<Output = Result<bool, String>> + use<> {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let details = details.clone();
        let resumes = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let resume = async {
                let project = open_saved_project(&hub, &details.project, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let workspace = workspace_of(&details);
                let resumed = hub.workspaces.resume_work(&project, &workspace, for_agent);
                resumed.await.map_err(|error| error.to_string())
            };
            hub.watched(&id, resume).await
        });
        async move {
            resumes
                .await
                .map_err(|_| "the work could not be reopened".to_owned())?
        }
    }

    pub(super) fn note_last_picture(&mut self, reused: bool) {
        if reused {
            self.collector.push(notice(
                "Essorun used the last saved picture, so files changed by the check can be in the commit.",
            ));
        }
    }

    /// Do this before saving a user's request to take the step again. Recovery
    /// of an already saved check must keep using its closed picture.
    pub(super) async fn resume_work_on_request(&mut self, waiting: RunState) -> Result<(), String> {
        let run = self
            .look_up(|store, id| store.run(id))
            .await
            .map_err(|_| "the run could not be read")?;
        let Some(run) = run.filter(|run| run.info.state == waiting) else {
            return Ok(());
        };
        let repeating =
            waiting == RunState::Failed && run.again.is_none() && run.can_repeat_check();
        if !repeating && !matches!(run.again, Some(RunState::Checking | RunState::Committing)) {
            return Ok(());
        }
        if repeating {
            self.close_agent().await;
        }
        let details = self
            .details()
            .await
            .map_err(|_| "the session could not be read")?;
        if repeating {
            return self.verify_repeated_check(&run, &details).await;
        }
        let reused = self.resume_work(&details, false).await?;
        self.note_last_picture(reused);
        self.flush()
            .await
            .map_err(|_| "the session could not be saved")?;
        if self.debts.is_empty() {
            Ok(())
        } else {
            Err("the session could not be saved".into())
        }
    }

    /// Sends what waits, and then takes all steps of the run, if this session
    /// belongs to one that is not over.
    pub(super) async fn carry_out(&mut self) -> Result<(), Break> {
        let mut is_run = false;
        loop {
            // The next step counts only when the last one is on the disk.
            self.settle_patiently().await?;
            if self
                .look_up(|store, id| store.has_late_questions(id))
                .await?
            {
                return Ok(());
            }
            // The loop goes on by itself.
            self.goes_on = false;
            let run = self.look_up(|store, id| store.run(id)).await?;
            let waits = |run: &Run| run.info.state == RunState::Interrupted;
            self.run_waits = run.as_ref().is_some_and(waits);
            let reopens = run.as_ref().is_some_and(|run| {
                self.run_waits
                    || matches!(run.again, Some(RunState::Checking | RunState::Committing))
            });
            self.run = run.filter(|run| !run.info.state.is_over());
            let Some(run) = self.run.clone() else {
                if is_run && !self.look_up(|store, id| store.queue_is_ready(id)).await? {
                    return Ok(());
                }
                return self.send_waiting(reopens).await;
            };
            is_run = true;
            match run.info.state {
                RunState::Checking => self.check(&run).await?,
                RunState::Committing => self.commit(&run).await?,
                RunState::Pushing => self.publish(&run).await?,
                _ => self.send_waiting(true).await?,
            }
        }
    }

    /// Before the workspace of a run is made: chooses a branch that nobody has,
    /// and remembers where it will go. A second try keeps that destination.
    pub(super) async fn plan_run(
        &mut self,
        details: Details,
        run: &Run,
    ) -> Result<(Details, Option<Remote>), Break> {
        let job = run.settings.as_ref().ok_or(Break::Broken)?;
        let wanted = words::run_branch(job, run.info.planned.unwrap_or(run.info.created));
        let hub = self.hub.clone();
        let opened = self.patiently(async {
            let project = open_saved_project(&hub, &details.project, Needs::MainBranch).await;
            project.map_err(|error| error.to_string())
        });
        let project = opened.await?.map_err(Break::Failed)?;
        let failed = |error: Error| Break::Failed(error.to_string());
        let target = if let Some(target) = &run.target {
            Some(saved_remote(target.clone()))
        } else if job.result == JobResult::PullRequest {
            let cannot = |text| Break::Failed(words::sentence(text));
            let remote = self.patiently(project.remote()).await?.map_err(failed)?;
            let remote = remote.ok_or_else(|| cannot(words::NO_REMOTE))?;
            let target = Target {
                address: remote.address.clone(),
                main_branch: remote.main_branch.clone(),
                repository: remote
                    .repository
                    .clone()
                    .ok_or_else(|| cannot(words::NO_HOST))?,
            };
            let id = self.id.clone();
            self.save(move |store| store.set_target(&id, &target))
                .await?;
            Some(remote)
        } else {
            None
        };
        let taken = if let Some(remote) = &target {
            // The same job on another machine chooses the same names.
            self.patiently(project.run_branches(remote))
                .await?
                .map_err(failed)?
        } else {
            Vec::new()
        };
        // The store has chosen a name that no other session has. But the user can
        // have a branch with this name.
        let (mut branch, mut number) = (details.info.branch.clone(), 1);
        loop {
            let next = branch.clone();
            number += 1;
            branch = format!("{wanted}-{number}");
            let there = project.has_branch(&next);
            if taken.contains(&next) || self.patiently(there).await?.map_err(failed)? {
                continue;
            }
            let id = self.id.clone();
            if self.save(move |store| store.set_branch(&id, &next)).await? {
                break;
            }
        }
        Ok((self.details().await?, target))
    }

    /// Saves the next step together with everything before it.
    pub(super) async fn step(&mut self, mut next: Change) -> Result<(), Break> {
        if let (Some(run), Some(step)) = (&mut self.run, &next.run) {
            run.info.state = step.state;
            if let Some(commit) = &step.commit {
                run.info.commit = Some(commit.clone());
            }
            // A message of the user did not go to the agent during the run.
            if let (true, Some(reason)) = (step.state.is_over(), &mut next.reason) {
                let waiting = self.waiting_from_user().await?;
                reason.push_str(&words::still_waiting(&waiting));
            }
        }
        self.owe(|items| Owed::State { items, next });
        self.settle_patiently().await
    }

    /// The step after the work of the agent.
    pub(super) fn after_work(run: &Run) -> Change {
        let checks = run.settings.as_ref().is_some_and(|job| job.check);
        if checks {
            Change::because(SessionState::Working, words::CHECKING)
                .with_run(RunChange::to(RunState::Checking))
        } else {
            Self::commit_and_end(RunState::FinishedNotChecked, None, words::COMMITTING)
        }
    }

    /// The step "commit", and how the run ends after it.
    pub(super) fn commit_and_end(
        end: RunState,
        reason: Option<String>,
        for_user: impl Into<String>,
    ) -> Change {
        let mut step = RunChange::to(RunState::Committing);
        step.outcome = Some(Outcome { state: end, reason });
        Change::because(SessionState::Working, for_user).with_run(step)
    }

    /// The run is stopped in the step in which it is. The text is there when the user
    /// cannot continue, but let the step be done again. `None` for a normal session.
    pub(super) fn stopped_step(&self, reason: &str) -> Option<(RunChange, Option<String>)> {
        let run = self.run.as_ref()?;
        let state = run.info.state;
        if state == RunState::Checking && run.can_repeat_check() {
            let step = RunChange::because(RunState::Failed, reason);
            return Some((step, Some(words::retry(&self.id))));
        }
        let (end, how) = match state {
            RunState::Committing => (RunState::Failed, Some(words::retry(&self.id))),
            RunState::Pushing => {
                let how = format!(
                    "The branch or the pull request may already be on the remote. {}",
                    words::retry(&self.id)
                );
                (RunState::Failed, Some(how))
            }
            _ => (RunState::Interrupted, None),
        };
        let mut step = RunChange::because(end, reason);
        // Before that, the agent has to finish its work.
        let is_later = how.is_some() || state == RunState::Checking;
        step.again = is_later.then_some(state);
        Some((step, how))
    }

    /// When Essorun ended during the last check, the next one has to see the work as the
    /// agent left it. The user hears where the rest goes before anything moves. With
    /// `patient`, the session takes commands in the meantime.
    async fn put_work_back(
        &mut self,
        details: &Details,
        patient: bool,
    ) -> Result<Result<(), String>, Break> {
        let looks = self.find_leftovers(details);
        let found = match patient {
            true => self.patiently(looks).await?,
            false => looks.await,
        };
        let leftovers = match found {
            Ok(Some(leftovers)) => leftovers,
            Ok(None) => return Ok(Ok(())),
            Err(reason) => return Ok(Err(not_seen(&reason))),
        };
        let place = self.hub.folders.set_aside(&self.id);
        let stay = (!leftovers.stay.is_empty()).then(|| named_paths(&leftovers.stay));
        let text = words::put_back(leftovers.moves.then_some(&place), stay.as_deref());
        self.collector.push(notice(text));
        self.flush().await?;
        if patient {
            self.settle_patiently().await?;
        } else if !self.debts.is_empty() {
            return Ok(Err(not_put_back("the history could not be saved")));
        }
        point("restore-told");
        let restores = self.restore_work(details);
        let restored = match patient {
            true => self.patiently(restores).await?,
            false => restores.await,
        };
        Ok(restored.map_err(|reason| not_put_back(&reason)))
    }

    fn find_leftovers(
        &self,
        details: &Details,
    ) -> impl Future<Output = Result<Option<Leftovers>, String>> + use<> {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let (settings, workspace) = (details.project.clone(), workspace_of(details));
        let looks = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let has_ended = !hub.old_programs_run.load(Ordering::Relaxed);
            let look = async {
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let line = words::run_line(&id);
                let found = match project.find_commit(&workspace, &line).await {
                    // After the commit, no check runs any more.
                    Ok(Some(_)) => Ok(None),
                    Ok(None) => {
                        let look = hub.workspaces.leftovers(&project, &workspace, has_ended);
                        look.await
                    }
                    Err(error) => Err(error),
                };
                found.map_err(|error| error.to_string())
            };
            hub.watched(&id, look).await
        });
        async move {
            looks
                .await
                .map_err(|_| "it was not carried out".to_owned())?
        }
    }

    fn restore_work(&self, details: &Details) -> impl Future<Output = Result<(), String>> + use<> {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let (settings, workspace) = (details.project.clone(), workspace_of(details));
        let restores = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let restore = async {
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let place = hub.folders.set_aside(&id);
                let restored = hub.workspaces.restore_work(&project, &workspace, &place);
                restored.await.map_err(|error| error.to_string())
            };
            hub.watched(&id, restore).await
        });
        async move {
            restores
                .await
                .map_err(|_| "it was not carried out".to_owned())?
        }
    }

    /// A check that was cut off too often does not run again by itself, and neither does one
    /// after which the run waits. The work comes back all the same, before the user can
    /// change something.
    pub(super) async fn put_back_recovered_work(&mut self) {
        let run = self.look_up(|store, id| store.run(id)).await;
        let is_checking = |run: &Run| {
            let checks = [Some(run.info.state), run.again];
            checks.contains(&Some(RunState::Checking)) && !run.can_repeat_check()
        };
        if !run.is_ok_and(|run| run.as_ref().is_some_and(is_checking)) {
            return;
        }
        let Ok(details) = self.details().await else {
            return;
        };
        if let Ok(Err(reason)) = self.put_work_back(&details, false).await {
            self.collector.push(notice(reason));
        }
    }

    /// Looks whether there is something to check. What the check itself writes is
    /// not the work of the agent, so this comes first. The inner error is for the
    /// user.
    async fn look_at_work(&mut self, details: &Details) -> Result<Result<Work, String>, Break> {
        let (hub, id) = (self.hub.clone(), self.id.clone());
        let git = self.git.clone();
        let (settings, workspace) = (details.project.clone(), workspace_of(details));
        let text = |error: Error| error.to_string();
        let closes = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let look = async {
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let line = words::run_line(&id);
                let known = project.find_commit(&workspace, &line).await;
                if known.map_err(text)?.is_some() {
                    return Ok(Work::Committed);
                }
                // Perhaps the user committed it by hand.
                let by_hand = project.new_commit(&workspace).await.map_err(text)?;
                let changed = hub
                    .workspaces
                    .end_work(&project, &workspace)
                    .await
                    .map_err(text)?;
                if by_hand.is_some() || changed {
                    let marks = hub.workspaces.mark_check(&project, &workspace, true);
                    marks.await.map_err(text)?;
                    return Ok(Work::Something);
                }
                Ok(Work::Nothing)
            };
            hub.watched(&id, look).await
        });
        Ok(self
            .patiently(closes)
            .await?
            .unwrap_or_else(|_| Err("it was not carried out".into())))
    }

    async fn verify_repeated_check(&self, run: &Run, details: &Details) -> Result<(), String> {
        let how = "First save your changes elsewhere, then restore the workspace of the run and try again.";
        let saved = run
            .retry_files
            .as_deref()
            .filter(|record| !record.is_empty());
        let commit = run
            .info
            .commit
            .as_deref()
            .ok_or("the run has no saved commit")?;
        let workspace = workspace_of(details);
        let check = async {
            let _git = self.git.lock().await;
            let project = open_saved_project(&self.hub, &details.project, Needs::Nothing)
                .await
                .map_err(|error| error.to_string())?;
            self.hub
                .workspaces
                .run_commit_difference(&project, &workspace, commit, saved)
                .await
                .map_err(|error| error.to_string())
        };
        match self.hub.watched(&self.id, check).await {
            Ok(None) => Ok(()),
            Ok(Some(difference)) => {
                let why = match difference {
                    RunCommitDifference::Checkout => {
                        "Another branch is checked out or the workspace is on a detached commit."
                            .into()
                    }
                    RunCommitDifference::Commit => {
                        "The run's branch has another commit now.".into()
                    }
                    RunCommitDifference::Files(files) => {
                        const MOST: usize = 5;
                        let mut names = files
                            .iter()
                            .take(MOST)
                            .map(|(path, kind)| format!("{kind} {}", named_path(path)))
                            .collect::<Vec<_>>()
                            .join(", ");
                        if files.len() > MOST {
                            names.push_str(&format!(" and {} more", files.len() - MOST));
                        }
                        let nested = files
                            .values()
                            .filter(|kind| **kind == "Git project")
                            .count();
                        let advice = "Essorun cannot compare a Git project inside the workspace. You can move it elsewhere or ignore it in Git.";
                        let names = if nested == 0 {
                            names
                        } else {
                            let text = format!("These paths prevent the retry ({names}). {advice}");
                            if nested == files.len() {
                                return Err(text);
                            }
                            text
                        };
                        if saved.is_some() {
                            if nested == 0 {
                                format!(
                                    "These paths differ from the workspace saved when the run ended ({names}). Restore them to that state."
                                )
                            } else {
                                format!(
                                    "{names} Restore the other paths to the workspace saved when the run ended."
                                )
                            }
                        } else {
                            let note = if run.retry_files.is_some() {
                                " Essorun could not keep a record of the files left out."
                            } else {
                                ""
                            };
                            let why = if nested == 0 {
                                format!("These paths do not match the saved run commit ({names}).")
                            } else {
                                format!(
                                    "{names} The other paths do not match the saved run commit."
                                )
                            };
                            format!(
                                "{why}{note} Delete generated files, or ignore them in Git if the commands always write them."
                            )
                        }
                    }
                };
                Err(format!("{why} {how}"))
            }
            Err(error) => Err(format!(
                "Essorun could not verify the saved run commit. {} {how}",
                words::sentence(&error)
            )),
        }
    }

    async fn remember_retry_files(
        &mut self,
        details: &Details,
        commit: &str,
        initial: bool,
    ) -> String {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let workspace = workspace_of(details);
        let save = async {
            let _git = git.lock().await;
            let project = open_saved_project(&hub, &details.project, Needs::Nothing)
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            hub.workspaces
                .remember_retry_files(&project, &workspace, commit, initial)
                .await
        };
        match hub.watched(&id, save).await {
            Ok(record) => record,
            Err(error) => {
                if matches!(error, Error::TooManyRetryFiles) {
                    self.collector
                        .push(notice("There are too many files to remember for a retry."));
                }
                self.collector.push(notice(
                    "Essorun could not keep a record of the files left out. A retry will need a workspace that matches the saved commit.",
                ));
                String::new()
            }
        }
    }

    fn repeated_check_failed(&self, reason: String) -> Change {
        let text = format!("{reason} {}", words::retry(&self.id));
        Change::because(SessionState::Failed, text)
            .with_run(RunChange::because(RunState::Failed, reason))
    }

    fn repeated_check_end(run: &Run, state: RunState, text: &str) -> Change {
        let outcome = Outcome {
            state,
            reason: None,
        };
        if run
            .settings
            .as_ref()
            .is_some_and(|job| job.result == JobResult::PullRequest)
        {
            let mut next = RunChange::to(RunState::Pushing);
            next.outcome = Some(outcome);
            Change::because(SessionState::Working, text).with_run(next)
        } else {
            let mut end = Self::end(&outcome, None, text);
            if let Some(step) = &mut end.run {
                step.outcome = Some(outcome);
            }
            end
        }
    }

    /// Runs the check command of the project in the fence.
    async fn check(&mut self, run: &Run) -> Result<(), Break> {
        point("checking");
        // Everything that the agent started ends before we take the picture.
        self.close_agent().await;
        self.wait_for_place().await?;
        let details = self.details().await?;
        let repeating = run.can_repeat_check();
        if repeating {
            if let Err(reason) = self.verify_repeated_check(run, &details).await {
                return self.step(self.repeated_check_failed(reason)).await;
            }
        } else {
            if let Err(reason) = self.put_work_back(&details, true).await? {
                log::session(&self.id, "the work could not be put back after a restart");
                // The mark of the check stays, so that the next try puts it back.
                return self.step(self.failed_at(RunState::Checking, reason)).await;
            }
            match self.look_at_work(&details).await? {
                Ok(Work::Something) => {}
                Ok(Work::Nothing) => {
                    self.step(Self::nothing_changed()).await?;
                    return self.note_left_out(&details, None).await;
                }
                Ok(Work::Committed) => {
                    let text = "The work is committed already.";
                    let end = run.outcome.clone().unwrap_or(NOT_CHECKED);
                    let next = Self::commit_and_end(end.state, end.reason, text);
                    return self.step(next).await;
                }
                Err(reason) => {
                    log::session(&self.id, "nobody could see what the agent changed");
                    let reason = not_seen(&reason);
                    self.reopen_after_failure(&details).await;
                    return self.step(self.failed_at(RunState::Checking, reason)).await;
                }
            }
        }
        point("work-closed");
        let Some(command) = &details.project.check else {
            if repeating {
                let next = Self::repeated_check_end(
                    run,
                    RunState::FinishedNotChecked,
                    "The project has no check command.",
                );
                return self.step(next).await;
            }
            let next = Self::commit_and_end(
                RunState::FinishedNotChecked,
                None,
                "This run has no check command. The work is committed now.",
            );
            return self.step(next).await;
        };
        if repeating {
            self.collector.push(notice(format!(
                "Essorun repeats the check with \"{command}\"."
            )));
        }
        let (hub, longest) = (self.hub.clone(), self.hub.limits.check);
        let repeated_commit = run.info.commit.as_deref().filter(|_| repeating);
        let (check, info) = (command.clone(), details.info.clone());
        let (stop, stopped) = oneshot::channel();
        let outcome = async move {
            let (temp, cache) = (hub.folders.temp(&info.id), hub.folders.cache(&info.project));
            for folder in [&temp, &cache] {
                folders::make(folder).map_err(|error| error.to_string())?;
            }
            let fence = Fence {
                workspace: info.workspace.clone(),
                temp,
                cache: Some(Cache::Read(cache)),
                hidden: vec![hub.folders.private()],
                internet: false,
                own_sockets: false,
                longest,
            };
            let run = hub.workspaces.run(&fence, &check, Some(stopped));
            let outcome = hub.watched(&info.id, run).await;
            outcome.map_err(|error| error.to_string())
        };
        let mut outcome = pin!(outcome);
        let outcome = match self.patiently(&mut outcome).await {
            Ok(outcome) => outcome,
            Err(Break::Cancelled { wait, reply }) => {
                let seat = self.seat.take();
                if let Some(commit) = repeated_commit {
                    let _ = stop.send(());
                    let record = if outcome.await.is_ok() {
                        Some(self.remember_retry_files(&details, commit, false).await)
                    } else {
                        None
                    };
                    drop(seat);
                    return self
                        .save_cancel_with_files(wait, reply, record, async {})
                        .await;
                }
                let (hub, git) = (self.hub.clone(), self.git.clone());
                return self
                    .save_cancel(wait, reply, async move {
                        let _ = stop.send(());
                        let _ = outcome.await;
                        drop(seat);
                        let _ = check_has_ended(hub, git, &details).await;
                    })
                    .await;
            }
            Err(end) => {
                let _ = stop.send(());
                let _ = outcome.await;
                return Err(end);
            }
        };
        self.seat = None;
        point("check-ended");
        let record = match repeated_commit {
            Some(commit) if outcome.is_ok() => {
                Some(self.remember_retry_files(&details, commit, false).await)
            }
            _ => None,
        };
        let (how, output) = match outcome {
            Ok(outcome) => match outcome.ended {
                Ended::Well => {
                    if repeating {
                        let next = Self::repeated_check_end(
                            run,
                            RunState::Finished,
                            "The repeated check passed.",
                        );
                        return self.step(next.with_retry_files(record)).await;
                    }
                    let text = "The check passed. The work is committed now.";
                    let next = Self::commit_and_end(RunState::Finished, None, text);
                    return self.step(next).await;
                }
                Ended::Badly { code: Some(code) } => {
                    (format!("It ended with the code {code}."), outcome.output)
                }
                Ended::Badly { code: None } => ("Something ended it.".into(), outcome.output),
                Ended::TooLate => {
                    let time = words::time(longest);
                    let how = format!("It was stopped, because it took longer than {time}.");
                    (how, outcome.output)
                }
            },
            // The agent can do nothing about this.
            Err(reason) => {
                log::session(&self.id, "the check could not run");
                let reason = format!("The check could not run: {}.", reason.trim_end_matches('.'));
                if repeating {
                    return self.step(self.repeated_check_failed(reason)).await;
                }
                let text = format!("{reason} The work is committed now.");
                let next = Self::commit_and_end(RunState::Failed, Some(reason), text);
                return self.step(next).await;
            }
        };
        if repeating {
            self.collector
                .push(notice(words::check_output(command, &how, &output)));
            return self
                .step(
                    self.repeated_check_failed("The repeated check failed.".into())
                        .with_retry_files(record),
                )
                .await;
        }
        let is_last = run.failed_checks + 1 >= MOST_CHECKS;
        let mut next = if is_last {
            self.collector
                .push(notice(words::check_output(command, &how, &output)));
            let outcome = Outcome::checks_failed(MOST_CHECKS);
            let text = format!(
                "{} The work is committed now.",
                outcome.reason.as_deref().unwrap_or_default()
            );
            Self::commit_and_end(outcome.state, outcome.reason, text)
        } else {
            let (hub, git) = (self.hub.clone(), self.git.clone());
            let ends = self.patiently(check_has_ended(hub, git, &details)).await?;
            let opened = match ends {
                Ok(()) => {
                    let opens = self.open_work(&details);
                    self.patiently(opens).await?
                }
                Err(reason) => Err(reason),
            };
            if let Err(reason) = opened {
                let reason = format!(
                    "Essorun could not reopen the work. {}",
                    words::sentence(&reason)
                );
                return self.step(self.failed_at(RunState::Checking, reason)).await;
            }
            point("check-work-opened");
            let mut step = RunChange::to(RunState::Working);
            step.message = Some(words::check_failed(command, &how, &output));
            let text = "The check failed, so the agent gets its output and works on.";
            Change::because(SessionState::Working, text).with_run(step)
        };
        if let Some(step) = &mut next.run {
            step.failed_check = true;
        }
        self.step(next).await?;
        point("check-saved");
        Ok(())
    }

    /// Commits the work of the run, unless that was done before.
    async fn commit(&mut self, run: &Run) -> Result<(), Break> {
        point("committing");
        self.close_agent().await;
        let outcome = run.outcome.clone().unwrap_or(NOT_CHECKED);
        let details = self.details().await?;
        let workspace = workspace_of(&details);
        let Some(job) = &run.settings else {
            return Err(Break::Broken);
        };
        if job.check {
            // Without the project, the commit fails too and says why.
            let _ = check_has_ended(self.hub.clone(), self.git.clone(), &details).await;
        }
        let line = words::run_line(&self.id);
        let message = words::commit_message(job, &line);
        let made = self.commit_once(&details.project, workspace, line, message);
        let made = made.await?;
        point("committed");
        let is_good = outcome.state != RunState::Failed;
        let next = match &made {
            Err(reason) => {
                log::session(&self.id, "the work could not be committed");
                self.reopen_after_failure(&details).await;
                let reason = format!("The work could not be committed. {reason}");
                let all = outcome.reason.iter().cloned().chain([reason]);
                self.failed_at(RunState::Committing, all.collect::<Vec<_>>().join(" "))
            }
            Ok(None) if is_good => Self::nothing_changed(),
            Ok(None) => Self::end(&outcome, None, "Nothing was changed."),
            Ok(Some((commit, fresh))) => {
                let mut where_it_is = words::committed(&details.info.branch, commit);
                let exhausted =
                    run.failed_checks > 0 && outcome == Outcome::checks_failed(run.failed_checks);
                let record = if exhausted && *fresh {
                    Some(self.remember_retry_files(&details, commit, true).await)
                } else {
                    None
                };
                if exhausted {
                    where_it_is.push(' ');
                    where_it_is.push_str(&words::retry(&self.id));
                }
                let mut next = if is_good && job.result == JobResult::PullRequest {
                    let text = format!("{where_it_is} The branch goes to the remote now.");
                    Change::because(SessionState::Working, text)
                        .with_run(RunChange::to(RunState::Pushing))
                } else {
                    Self::end(&outcome, None, &where_it_is)
                };
                if let Some(step) = &mut next.run {
                    step.commit = Some(commit.clone());
                }
                next.with_retry_files(record)
            }
        };
        self.step(next).await?;
        point("commit-saved");
        if let Ok(commit) = made {
            self.note_left_out(&details, commit.map(|(commit, _)| commit))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn reopen_after_failure(&mut self, details: &Details) {
        if let Err(reason) = self.open_work(details).await {
            self.collector.push(notice(format!(
                "Essorun could not reopen the work. {}",
                words::sentence(&reason)
            )));
        }
    }

    async fn note_left_out(
        &mut self,
        details: &Details,
        commit: Option<String>,
    ) -> Result<(), Break> {
        let (hub, git, id) = (self.hub.clone(), self.git.clone(), self.id.clone());
        let (settings, workspace) = (details.project.clone(), workspace_of(details));
        let listing = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let list = async {
                let Ok(project) = open_saved_project(&hub, &settings, Needs::Nothing).await else {
                    return LeftOut::default();
                };
                let commit = commit.as_deref().unwrap_or(&workspace.start);
                match hub.workspaces.left_out(&project, &workspace, commit).await {
                    Ok(left_out) => left_out,
                    Err(_) => {
                        log::line("the files left out of the run could not be listed");
                        LeftOut::default()
                    }
                }
            };
            hub.watched(&id, list).await
        });
        let is_over = self
            .run
            .as_ref()
            .is_some_and(|run| run.info.state.is_over());
        let left_out = if is_over {
            // What the user asks for now is for the time after the run. It waits in the
            // inbox, because this step would answer it and then forget it.
            tokio::select! {
                left_out = listing => left_out,
                () = self.hub.stopped() => return Err(Break::Stopping),
            }
        } else {
            self.patiently(listing).await?
        };
        let LeftOut {
            by_commands,
            nested,
        } = left_out.unwrap_or_default();
        if by_commands.is_empty() && nested.is_empty() {
            return Ok(());
        }
        for (what, paths) in [
            ("Changes from setup or checks", by_commands),
            (
                "Git projects that are not part of this one, and changes in place of a submodule,",
                nested,
            ),
        ] {
            if !paths.is_empty() {
                let list = named_paths(&paths);
                let text = format!("{what} stayed in the workspace ({list}).");
                self.collector.push(notice(text));
            }
        }
        self.flush().await
    }

    /// Lets Git finish its current work, and stops before it commits if it can.
    /// The inner error is for the user.
    async fn commit_once(
        &mut self,
        settings: &ProjectSettings,
        workspace: Workspace,
        line: String,
        message: String,
    ) -> Result<Result<Option<(String, bool)>, String>, Break> {
        let (hub, git) = (self.hub.clone(), self.git.clone());
        let (id, settings) = (self.id.clone(), settings.clone());
        let may_commit = Arc::new(Mutex::new(true));
        let allowed = may_commit.clone();
        let made = essorun_workspace::spawn(async move {
            let _until_it_is_done = git.lock_owned().await;
            let commit = async {
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let text = |error: Error| error.to_string();
                match project.find_commit(&workspace, &line).await.map_err(text)? {
                    Some(known) => Ok(Some((known, false))),
                    None => {
                        let made = hub
                            .workspaces
                            .commit_run(&project, &workspace, &message, allowed);
                        match made.await.map_err(text)? {
                            Some(new) => Ok(Some((new, true))),
                            // Perhaps the user committed it by hand.
                            None => Ok(project
                                .new_commit(&workspace)
                                .await
                                .map_err(text)?
                                .map(|commit| (commit, true))),
                        }
                    }
                }
            };
            hub.watched(&id, commit).await
        });
        let made = self.patiently(made).await;
        if matches!(made, Err(Break::Cancelled { .. })) {
            *may_commit.lock().await = false;
        }
        let made = made?;
        let made = made.unwrap_or_else(|_| Err("it was not carried out".into()));
        Ok(made.map_err(|error: String| words::sentence(&error)))
    }

    /// Once the commit is there it is reused, even if the run stopped before saving its next step.
    pub(super) async fn commit_before_stop(&self) -> Option<String> {
        let run = self.run.as_ref()?;
        if let Some(commit) = &run.info.commit {
            return Some(commit.clone());
        }
        if !matches!(run.info.state, RunState::Committing | RunState::Checking) {
            return None;
        }
        let details = self.details().await.ok()?;
        let project = open_saved_project(&self.hub, &details.project, Needs::Nothing)
            .await
            .ok()?;
        project
            .find_commit(&workspace_of(&details), &words::run_line(&self.id))
            .await
            .ok()?
    }

    /// Sends the branch to the remote and makes the pull request, as far as that
    /// was not done before.
    async fn publish(&mut self, run: &Run) -> Result<(), Break> {
        point("pushing");
        let details = self.details().await?;
        let workspace = workspace_of(&details);
        let branch = details.info.branch.clone();
        let (Some(commit), Some(job)) = (&run.info.commit, &run.settings) else {
            return Err(Break::Broken);
        };
        // It was saved before the agent started, so a run without it cannot be here.
        let remote = saved_remote(run.target.clone().ok_or(Break::Broken)?);
        let request = PullRequest::new(&remote, &branch).ok_or(Break::Broken)?;
        if !run.pushed {
            let (hub, id, settings) = (self.hub.clone(), self.id.clone(), details.project.clone());
            let commit = commit.clone();
            let remote = remote.clone();
            let pushed = self.patiently(async move {
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| error.to_string())?;
                let line = words::run_line(&id);
                let push = project.push(&remote, &workspace, &line, &commit, hub.limits.push);
                let pushed = hub.watched(&id, push).await;
                pushed.map_err(|error| error.to_string())
            });
            match pushed.await? {
                Ok(created) => {
                    if created {
                        point("pushed");
                    }
                    let id = self.id.clone();
                    self.save(move |store| store.set_pushed(&id, created))
                        .await?;
                    if created {
                        point("push-saved");
                    }
                }
                Err(reason) => {
                    log::session(&self.id, "the branch could not be pushed");
                    let reason = format!(
                        "The branch could not be pushed. {}",
                        words::sentence(&reason)
                    );
                    return self.step(self.failed_at(RunState::Pushing, reason)).await;
                }
            }
        }
        let answer = self.look_up(|store, id| store.run_answer(id)).await?;
        let home = std::env::home_dir();
        let text = words::pull_request(&answer, &details.info.workspace, home.as_deref());
        let title = words::run_title(job);
        let (hub, id) = (self.hub.clone(), self.id.clone());
        let (settings, commit) = (details.project, commit.clone());
        let made = self.patiently(async move {
            let make = async {
                if let Some(known) = request.find().await? {
                    return Ok(known);
                }
                let project = open_saved_project(&hub, &settings, Needs::Nothing).await;
                let project = project.map_err(|error| Error::NotPublished(error.to_string()))?;
                project
                    .check_pushed(&remote, &branch, &commit, hub.limits.push)
                    .await?;
                match request.create(&title, &text).await {
                    // Perhaps it was made all the same: the answer got lost, or
                    // the `gh` of a killed daemon was faster.
                    Err(error) => match request.find().await {
                        Ok(Some(known)) => Ok(known),
                        _ => Err(error),
                    },
                    made => made,
                }
            };
            let made: Result<String, Error> = hub.watched(&id, make).await;
            made.map_err(|error| error.to_string())
        });
        let next = match made.await? {
            Ok(address) => {
                point("pull-request-made");
                let outcome = run.outcome.clone().unwrap_or(NOT_CHECKED);
                Self::end(&outcome, Some(address), "")
            }
            Err(reason) => {
                log::session(&self.id, "the pull request could not be made");
                self.failed_at(RunState::Pushing, words::sentence(&reason))
            }
        };
        self.step(next).await?;
        point("run-over");
        Ok(())
    }

    /// The last step failed, and the user can let it be done again.
    fn failed_at(&self, step: RunState, reason: String) -> Change {
        let text = format!("{reason} {}", words::retry(&self.id));
        let mut end = RunChange::because(RunState::Failed, reason);
        end.again = Some(step);
        Change::because(SessionState::Failed, text).with_run(end)
    }

    fn nothing_changed() -> Change {
        let text = "The agent changed nothing, so there is no commit.";
        Change::because(SessionState::Ready, text)
            .with_run(RunChange::because(RunState::NothingChanged, text))
    }

    /// The run is over. `more` says where the work is.
    fn end(outcome: &Outcome, pull_request: Option<String>, more: &str) -> Change {
        let first = match (outcome.state, &outcome.reason) {
            (_, Some(reason)) => reason.as_str(),
            (RunState::Finished, None) => "The run is finished, and the check passed.",
            _ => "The run is finished. It was not checked.",
        };
        let last = match &pull_request {
            Some(address) => format!("The pull request is {address}"),
            None => more.to_owned(),
        };
        let state = match outcome.state {
            RunState::Failed => SessionState::Failed,
            _ => SessionState::Ready,
        };
        let mut step = RunChange::to(outcome.state);
        step.reason = outcome.reason.clone();
        step.pull_request = pull_request;
        Change::because(state, format!("{first} {last}").trim_end()).with_run(step)
    }

    /// The user stops the agent. When this cannot be saved, for example because
    /// the disk is full, the agent is stopped all the same.
    pub(super) async fn save_stop(&mut self) {
        let id = self.id.clone();
        let saved = self.hub.database.change(move |store| store.stop_run(&id));
        if let Err(error) = saved.await {
            log::store("it could not be saved that a run was stopped", &error);
        }
    }

    /// Remembers how long the agent has worked, so that no restart gives it more
    /// time. It is only a help, so an error does not stop anything.
    pub(super) async fn save_worked(&mut self, worked: Duration) {
        let Some(run) = &mut self.run else { return };
        let worked = u64::try_from(worked.as_millis()).unwrap_or(u64::MAX);
        if run.worked == worked {
            return;
        }
        run.worked = worked;
        let id = self.id.clone();
        let saved = self
            .hub
            .database
            .change(move |store| store.set_worked(&id, worked));
        if let Err(error) = saved.await {
            log::store("the time of a run could not be saved", &error);
        }
    }
}

fn not_seen(reason: &str) -> String {
    let reason = words::sentence(reason);
    format!("Essorun could not see what the agent changed. {reason}")
}

/// From now on, what is in the workspace does not have to go back.
async fn check_has_ended(
    hub: Arc<Hub>,
    git: Arc<Mutex<()>>,
    details: &Details,
) -> Result<(), String> {
    let details = details.clone();
    let marks = essorun_workspace::spawn(async move {
        let _until_it_is_done = git.lock_owned().await;
        let mark = async {
            let project = open_saved_project(&hub, &details.project, Needs::Nothing).await;
            let project = project.map_err(|error| error.to_string())?;
            let workspace = workspace_of(&details);
            let marks = hub.workspaces.mark_check(&project, &workspace, false);
            marks.await.map_err(|error| error.to_string())
        };
        hub.watched(&details.info.id, mark).await
    });
    marks
        .await
        .map_err(|_| "it was not carried out".to_owned())?
}

fn not_put_back(reason: &str) -> String {
    let reason = words::sentence(reason);
    format!("Essorun ended during the check and could not put the agent's work back. {reason}")
}

async fn reopen_paused_work(hub: &Hub, details: &Details) -> Result<(), String> {
    let project = open_saved_project(hub, &details.project, Needs::Nothing).await;
    let project = project.map_err(|error| error.to_string())?;
    hub.workspaces
        .begin_work(&project, &workspace_of(details), false)
        .await
        .map_err(|error| error.to_string())
}
