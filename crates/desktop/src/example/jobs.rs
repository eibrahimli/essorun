//! The jobs of an example machine. They answer like the real daemon.

use super::{AGENTS, CHECKED, Fault, MODE, MODE_IS_FIXED, Machine, Story, UNMERGED_WORK, missing};
use crate::{
    daemon::{Failure, Job, News, Result, Unseen},
    example::refuse,
    job_words,
};
use essorun_core::{
    api::{
        Item, JobInfo, JobRemoval, JobResult, JobSettings, Moment, Problem, Reply, Request,
        RunInfo, RunState, SessionInfo, SessionState,
    },
    id::Id,
    permission::offered,
    schedule::shown,
};
use std::collections::BTreeMap;

const LAST_RUNS: usize = 5;
const MOST_UNSEEN: usize = 20;
const LONGEST_NAME: usize = 64;

/// The requests about jobs that a test can let fail and count.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Ask {
    Add,
    Change,
    Pause,
    Remove,
    Run,
    Runs,
    Retry,
    See,
}

impl Ask {
    pub(super) fn of(request: &Request) -> Option<Self> {
        Some(match request {
            Request::AddJob(_) => Self::Add,
            Request::ChangeJob(_) => Self::Change,
            Request::PauseJob { .. } => Self::Pause,
            Request::RemoveJob { .. } => Self::Remove,
            Request::RunJob { .. } => Self::Run,
            Request::Runs { .. } => Self::Runs,
            Request::RetryRun { .. } => Self::Retry,
            _ => return None,
        })
    }
}

/// What a test has asked for.
#[derive(Default)]
pub(super) struct Plans {
    faults: BTreeMap<Ask, Fault>,
    asked: BTreeMap<Ask, usize>,
    check_fails: bool,
    removal_fails: Option<String>,
}

impl Plans {
    pub fn fail(&mut self, ask: Ask, fault: Fault) {
        self.faults.insert(ask, fault);
    }

    pub fn asked(&self, ask: Ask) -> usize {
        self.asked.get(&ask).copied().unwrap_or(0)
    }

    pub fn fail_check(&mut self) {
        self.check_fails = true;
    }

    pub fn fail_removal(&mut self, why: &str) {
        self.removal_fails = Some(why.into());
    }

    pub fn begin(&mut self, ask: Ask) -> Option<Fault> {
        *self.asked.entry(ask).or_default() += 1;
        self.faults.remove(&ask)
    }
}

pub(super) struct ExampleJob {
    pub job: JobSettings,
    pub paused: bool,
    pub next: Option<Moment>,
    /// All runs, the newest one first.
    pub runs: Vec<RunInfo>,
    /// The end of each run that the user saw.
    pub seen: BTreeMap<Id, Moment>,
}

impl ExampleJob {
    pub fn new(job: JobSettings, now: Moment) -> Self {
        Self {
            next: job.schedule.next_after(now),
            job,
            paused: false,
            runs: Vec::new(),
            seen: BTreeMap::new(),
        }
    }

    pub fn active(&self) -> Option<&RunInfo> {
        self.runs.iter().find(|run| !run.state.is_over())
    }

    pub fn news(&self) -> Job {
        let (waits, results): (Vec<_>, Vec<_>) = (self.runs.iter())
            .filter(|run| match run.state {
                RunState::Interrupted => true,
                RunState::Failed | RunState::Finished | RunState::FinishedNotChecked => {
                    run.ended > self.seen.get(&run.id).copied()
                }
                _ => false,
            })
            .partition(|run| run.state == RunState::Interrupted);
        let room = MOST_UNSEEN.saturating_sub(waits.len());
        Job {
            unseen: Some(Unseen {
                count: (waits.len() + results.len()) as u32,
                runs: (waits.into_iter())
                    .chain(results.into_iter().take(room))
                    .cloned()
                    .collect(),
            }),
            info: JobInfo {
                job: self.job.clone(),
                paused: self.paused,
                next: self.next,
                last_runs: self.runs.iter().take(LAST_RUNS).cloned().collect(),
                active_run: self.active().cloned().map(Box::new),
            },
        }
    }

    fn pause(&mut self, paused: bool, now: Moment) {
        if self.paused != paused {
            self.paused = paused;
            self.next = (!paused)
                .then(|| self.job.schedule.next_after(now))
                .flatten();
        }
    }

    fn runs_after(&self, before: Option<&Id>) -> &[RunInfo] {
        match before {
            None => &self.runs,
            Some(id) => match self.runs.iter().position(|run| run.id == *id) {
                Some(at) => &self.runs[at + 1..],
                None => &[],
            },
        }
    }
}

/// The run that a conversation belongs to.
#[derive(Default)]
pub(super) struct RunStory {
    pub checks: bool,
    pub check_fails: bool,
    pub checking: bool,
    /// The user let it repeat its check.
    pub repeats: bool,
    /// How it ended. Talking to the agent after that changes nothing here.
    pub end: Option<(RunState, Option<String>, Moment)>,
}

impl RunStory {
    pub fn ended(state: RunState, reason: Option<String>, at: Moment) -> Self {
        Self {
            checks: true,
            end: Some((state, reason, at)),
            ..Self::default()
        }
    }

    fn state(&self, session: SessionState) -> RunState {
        if let Some((state, ..)) = &self.end {
            return *state;
        }
        match session {
            SessionState::Waiting => RunState::Planned,
            SessionState::Preparing => RunState::Preparing,
            SessionState::NeedsYou => RunState::NeedsYou,
            SessionState::Interrupted => RunState::Interrupted,
            SessionState::Failed => RunState::Failed,
            SessionState::Working | SessionState::Ready if self.checking => RunState::Checking,
            SessionState::Working | SessionState::Ready => RunState::Working,
        }
    }
}

impl Story {
    /// Goes on with the run after the agent is done. `false` when it is over.
    pub(super) fn begin_check(&mut self, at: Moment) -> bool {
        let Some(run) = self.run.as_mut().filter(|run| run.end.is_none()) else {
            return false;
        };
        if run.checks && !run.checking {
            run.checking = true;
            let text = "The agent is done. The check of the project runs now.".into();
            self.emit(at, Item::Notice { text });
            return true;
        }
        let end = match (run.checks, run.check_fails) {
            (true, true) if run.repeats => {
                (RunState::Failed, Some("The repeated check failed.".into()))
            }
            (true, true) => (RunState::Failed, Some("The check failed 3 times.".into())),
            (true, false) => (RunState::Finished, None),
            (false, _) => (RunState::FinishedNotChecked, None),
        };
        run.checking = false;
        run.end = Some((end.0, end.1, at));
        self.session.changed_files = Some(2);
        if end.0 == RunState::Failed {
            self.emit(at, check_output());
        }
        false
    }

    /// The words of the daemon after the user stopped a run.
    pub(super) fn stop_run(&mut self, at: Moment) -> Option<String> {
        let run = self.run.as_mut().filter(|run| run.end.is_none())?;
        run.checking = false;
        run.end = Some((RunState::Interrupted, Some("You stopped it.".into()), at));
        Some(format!(
            " The job waits for you. Run essorun continue {} to go on with it. A message alone \
             does not do that.",
            self.session.info.id.short()
        ))
    }

    /// Lets an interrupted run go on. `false` when there is none.
    pub(super) fn continue_run(&mut self, now: Moment) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        if !matches!(run.end, Some((RunState::Interrupted, ..))) {
            return false;
        }
        run.end = None;
        let text = "You were stopped while you worked. Look at what is already done, and then \
                    finish the task. Do not repeat what is done.";
        self.emit(
            now,
            Item::User {
                text: text.into(),
                files: Vec::new(),
            },
        );
        self.state(now, SessionState::Working, None);
        self.schedule(now, 1);
        true
    }
}

/// What the history of a run says after its last failed check.
pub(super) fn check_output() -> Item {
    Item::Notice {
        text: "The check is: npm test\nIt ended with the code 1. Its output:\ncheckout.test.ts\n  \
               × adds VAT to the total\n    expected 23.00\n    received  0.23\n50 passed, 1 failed"
            .into(),
    }
}

impl Machine {
    pub(super) fn job_mut(&mut self, id: &Id) -> Option<&mut ExampleJob> {
        self.jobs.iter_mut().find(|one| one.job.id == *id)
    }

    pub(super) fn job_news(&mut self, id: &Id) {
        if let Some(news) = self.job_mut(id).map(|job| job.news()) {
            self.news(News::Job(news));
        }
    }

    /// Brings the run up to date after its conversation changed.
    pub(super) fn follow_run(&mut self, session: &Id) {
        let Some(story) = self.sessions.get(session) else {
            return;
        };
        let (Some(run), Some(id)) = (&story.run, &story.session.info.run) else {
            return;
        };
        let state = run.state(story.session.info.state);
        let (reason, ended) = match &run.end {
            Some((_, reason, at)) => (reason.clone(), Some(*at)),
            None => (None, None),
        };
        let found = self.jobs.iter_mut().find_map(|job| {
            let run = job.runs.iter_mut().find(|run| run.id == *id)?;
            Some((job.job.id.clone(), job.job.result, run))
        });
        let Some((job, result, run)) = found else {
            return;
        };
        if run.state == state && run.ended == ended {
            return;
        }
        run.state = state;
        run.reason = reason;
        run.ended = ended;
        if matches!(
            state,
            RunState::Finished | RunState::FinishedNotChecked | RunState::Failed
        ) {
            run.commit = Some("4f7a2c9be1d05386a7c4f7a2c9be1d05386a7c4f".into());
            if result == JobResult::PullRequest && state != RunState::Failed {
                run.pushed = true;
                run.pull_request = Some(pull_request(&run.id));
            }
        }
        self.job_news(&job);
    }

    pub(super) fn see_run(&mut self, run: &Id, ended: Moment) -> Result<Reply> {
        let fault = self.plans.begin(Ask::See);
        if let Some(result) = refuse(fault) {
            return result;
        }
        let Some(job) =
            (self.jobs.iter_mut()).find(|job| job.runs.iter().any(|one| one.id == *run))
        else {
            return Ok(Reply::Problem(missing("run", run)));
        };
        let seen = job.seen.entry(run.clone()).or_insert(ended);
        *seen = ended.max(*seen);
        let id = job.job.id.clone();
        self.job_news(&id);
        answer(fault, Reply::Done)
    }

    pub(super) fn job_request(&mut self, ask: Ask, request: Request, now: Moment) -> Result<Reply> {
        let fault = self.plans.begin(ask);
        if let Some(result) = refuse(fault) {
            return result;
        }
        let reply = match request {
            Request::AddJob(job) => self.add_job(job, now),
            Request::ChangeJob(job) => self.change_job(job, now),
            Request::PauseJob { job, paused } => match self.job_mut(&job) {
                Some(found) => {
                    found.pause(paused, now);
                    let info = found.news().info;
                    self.job_news(&job);
                    Reply::Job(info)
                }
                None => Reply::Problem(missing("job", job)),
            },
            Request::RunJob { id, job } => self.run_job(id, &job, now),
            Request::Runs { job, before, most } => match self.job_mut(&job) {
                Some(found) => {
                    let rows = found.runs_after(before.as_ref()).iter();
                    Reply::Runs(rows.take(most as usize).cloned().collect())
                }
                None => Reply::Problem(missing("job", job)),
            },
            Request::RetryRun { run } => self.retry_run(&run, now),
            Request::RemoveJob {
                job,
                delete_here,
                delete_pushed,
                anyway,
                agreed,
            } => {
                let warnings = self.removal_warnings(&job, delete_here, delete_pushed);
                if !anyway && warnings.iter().any(|one| !agreed.contains(one)) {
                    Reply::Problem(Problem::JobRemovalWarning { warnings })
                } else {
                    self.remove_job(job, delete_here, delete_pushed, now)
                }
            }
            _ => unreachable!("not a request about jobs"),
        };
        answer(fault, reply)
    }

    fn add_job(&mut self, job: JobSettings, now: Moment) -> Reply {
        if let Some(known) = self.job_mut(&job.id) {
            return Reply::Job(known.news().info);
        }
        if let Err(wrong) = job.schedule.check(now) {
            return Reply::Problem(Problem::other(wrong));
        }
        let id = job.id.clone();
        match self.job_problem(&job) {
            // The store looks at the old ids before it looks at the names.
            None | Some(Problem::Exists { .. }) if self.removed_jobs.contains(&id) => {
                return Reply::Problem(missing("job", id));
            }
            Some(problem) => return Reply::Problem(problem),
            None => {}
        }
        let job = ExampleJob::new(job, now);
        let info = job.news().info;
        self.jobs.push(job);
        self.job_news(&id);
        Reply::Job(info)
    }

    fn change_job(&mut self, mut job: JobSettings, now: Moment) -> Reply {
        let id = job.id.clone();
        if let Some(old) = self.job_mut(&id)
            && job.permission.is_none()
            && job.agent == old.job.agent
        {
            job.permission = old.job.permission;
        }
        let problem = self.job_problem(&job);
        let Some(old) = self.job_mut(&id) else {
            return Reply::Problem(missing("job", id));
        };
        let new_time = old.job.schedule != job.schedule;
        if new_time && let Err(wrong) = job.schedule.check(now) {
            return Reply::Problem(Problem::other(wrong));
        }
        if let Some(problem) = problem {
            return Reply::Problem(problem);
        }
        old.job = job;
        if new_time && !old.paused {
            old.next = old.job.schedule.next_after(now);
        }
        let info = old.news().info;
        self.job_news(&id);
        Reply::Job(info)
    }

    fn job_problem(&self, job: &JobSettings) -> Option<Problem> {
        if job.name.trim().is_empty() || job.name.chars().count() > LONGEST_NAME {
            return Some(Problem::other("the name of a job needs 1 to 64 letters"));
        }
        if job.name.trim() != job.name || job.name.chars().any(char::is_control) {
            return Some(Problem::other(
                "the name of a job is one line, without spaces at its ends",
            ));
        }
        if job.message.trim().is_empty() {
            return Some(Problem::other("the message is empty"));
        }
        if !AGENTS.iter().any(|(agent, _)| *agent == job.agent) {
            return Some(missing("agent", &job.agent));
        }
        let modes = offered(&job.agent);
        if !modes.contains(&job.mode()) {
            let agent = AGENTS.iter().find(|(id, _)| *id == job.agent);
            let names: Vec<_> = modes.iter().map(|mode| mode.name()).collect();
            return Some(Problem::NotApplied {
                text: format!(
                    "{} does not offer the permission mode \"{}\". It offers: {}",
                    agent.map_or("", |(_, name)| name),
                    job.mode().name(),
                    names.join(", ")
                ),
            });
        }
        if job.settings.contains_key(MODE) {
            return Some(Problem::other(MODE_IS_FIXED));
        }
        let project = self.projects.iter().find(|one| one.name == job.project);
        let Some(project) = project else {
            return Some(missing("project", &job.project));
        };
        if job.check && project.check.is_none() {
            return Some(Problem::other(
                "this project has no check command. Run essorun schedule without --check",
            ));
        }
        (self
            .jobs
            .iter()
            .any(|one| one.job.name == job.name && one.job.id != job.id))
        .then(|| Problem::Exists {
            what: "job".into(),
            name: job.name.clone(),
        })
    }

    fn run_job(&mut self, id: Id, job: &Id, now: Moment) -> Reply {
        let known = (self.jobs.iter())
            .flat_map(|job| &job.runs)
            .find(|run| run.id == id);
        if let Some(known) = known {
            return if known.job == *job {
                Reply::Run(known.clone())
            } else {
                Reply::Problem(Problem::other("this id belongs to something else"))
            };
        }
        let check_fails = std::mem::take(&mut self.plans.check_fails);
        let Some(found) = self.job_mut(job) else {
            return Reply::Problem(missing("job", job));
        };
        if found.active().is_some() {
            return Reply::Problem(Problem::JobBusy);
        }
        let settings = &found.job;
        let branch = branch(settings, now);
        let run = RunInfo {
            id: id.clone(),
            job: job.clone(),
            planned: None,
            created: now,
            ended: None,
            state: RunState::Preparing,
            reason: None,
            session: Some(id.clone()),
            branch: Some(branch.clone()),
            commit: None,
            pushed: false,
            pull_request: None,
        };
        let mut story = Story::new(
            SessionInfo {
                permission: None,
                queue: Default::default(),
                new_worktree: true,
                id: id.clone(),
                project: settings.project.clone(),
                agent: settings.agent.clone(),
                title: settings.name.clone(),
                state: SessionState::Preparing,
                archived: false,
                created: now,
                changed: now,
                branch,
                workspace: Default::default(),
                run: Some(id.clone()),
                newest: 0,
                settings: settings.settings.clone(),
            },
            Some(0),
        );
        story.run = Some(RunStory {
            checks: settings.check,
            check_fails,
            ..RunStory::default()
        });
        story.emit(
            now,
            Item::User {
                text: settings.message.clone(),
                files: Vec::new(),
            },
        );
        story.state(now, SessionState::Preparing, None);
        story.schedule(now, 0);
        found.runs.insert(0, run.clone());
        let row = story.session.clone();
        self.sessions.insert(id, story);
        self.news(News::Session(row));
        self.job_news(job);
        self.wake();
        Reply::Run(run)
    }

    fn retry_run(&mut self, run: &Id, now: Moment) -> Reply {
        let check_fails = std::mem::take(&mut self.plans.check_fails);
        let mut all = self.jobs.iter().flat_map(|job| &job.runs);
        let Some(found) = all.find(|one| one.id == *run) else {
            return Reply::Problem(missing("run", run));
        };
        let state = found.state;
        let session = found.session.clone();
        let Some(story) = session.as_ref().and_then(|id| self.sessions.get_mut(id)) else {
            return Reply::Problem(Problem::NothingToRetry);
        };
        let repeats = story.run.as_ref().is_some_and(|run| run.repeats);
        if state == RunState::Checking && repeats {
            return Reply::Problem(Problem::Busy);
        }
        // Here only a check can be the step that failed.
        let check_failed = story.entries.iter().any(|entry| {
            matches!(&entry.item, Item::Notice { text } if job_words::check_output(text).is_some())
        });
        if state != RunState::Failed || !check_failed {
            return Reply::Problem(Problem::NothingToRetry);
        }
        if story.busy() {
            return Reply::Problem(Problem::Busy);
        }
        story.run = Some(RunStory {
            checks: true,
            check_fails,
            checking: true,
            repeats: true,
            end: None,
        });
        story.emit(
            now,
            Item::Notice {
                text: "You let the run try it again.".into(),
            },
        );
        story.state(now, SessionState::Working, None);
        story.schedule(now, CHECKED);
        let row = story.session.clone();
        let id = row.info.id.clone();
        self.news(News::Session(row));
        self.follow_run(&id);
        self.wake();
        let mut all = self.jobs.iter().flat_map(|job| &job.runs);
        let run = all.find(|one| one.id == *run);
        Reply::Run(run.expect("the run from before").clone())
    }

    fn removal_warnings(&self, job: &Id, delete_here: bool, delete_pushed: bool) -> Vec<String> {
        let found = self.jobs.iter().find(|one| one.job.id == *job);
        let Some(found) = found.filter(|_| delete_here || delete_pushed) else {
            return Vec::new();
        };
        let mut warnings = Vec::new();
        if let Some(run) = found.active() {
            let here = if delete_here {
                " Its work here will be deleted."
            } else {
                ""
            };
            warnings.push(format!("The active run {} will stop.{here}", run.id));
        }
        for run in &found.runs {
            let story = run.session.as_ref().and_then(|id| self.sessions.get(id));
            let Some(story) = story else { continue };
            if delete_here && story.unmerged {
                warnings.push(format!(
                    "Session {} may have work that is not merged yet ({UNMERGED_WORK}).",
                    story.session.info.id
                ));
            }
            if delete_pushed && let (Some(branch), Some(url)) = (&run.branch, &run.pull_request) {
                warnings.push(format!(
                    "Deleting {branch} on GitHub will close the pull request {url}."
                ));
            }
        }
        warnings
    }

    fn remove_job(
        &mut self,
        job: Id,
        delete_here: bool,
        delete_pushed: bool,
        now: Moment,
    ) -> Reply {
        let mut report = JobRemoval::default();
        let Some(found) = self.job_mut(&job) else {
            return if self.removed_jobs.contains(&job) {
                Reply::JobRemoved(report)
            } else {
                Reply::Problem(missing("job", job))
            };
        };
        found.pause(true, now);
        let active = found.active().and_then(|run| run.session.clone());
        let runs = found.runs.clone();
        self.job_news(&job);
        if let Some(session) = active {
            self.cancel(session.clone(), now);
            report.stopped = Some(session);
        }
        if let Some(why) = self.plans.removal_fails.take() {
            let again = "The job stays paused. Repeat the same command to finish removing it.";
            return Reply::Problem(Problem::JobRemovalIncomplete {
                remaining: vec![why, again.into()],
                removal: Box::new(report),
            });
        }
        for run in runs {
            let pushed = run.branch.filter(|_| run.pushed);
            if delete_pushed {
                report.deleted_pushed.extend(pushed);
            } else {
                report.kept_pushed.extend(pushed);
            }
            let Some(session) = run.session.filter(|id| self.sessions.contains_key(id)) else {
                continue;
            };
            if delete_here {
                self.sessions.remove(&session);
                self.news(News::SessionDeleted(session));
                report.deleted_here += 1;
            } else {
                report.kept_here += 1;
            }
        }
        self.jobs.retain(|one| one.job.id != job);
        self.removed_jobs.insert(job.clone());
        self.news(News::JobDeleted(job));
        self.wake();
        Reply::JobRemoved(report)
    }
}

fn answer(fault: Option<Fault>, reply: Reply) -> Result<Reply> {
    if fault == Some(Fault::LostAnswer) {
        Err(Failure::NoAnswer)
    } else {
        Ok(reply)
    }
}

pub(super) fn pull_request(run: &Id) -> String {
    let number: u32 = run.as_str().bytes().map(u32::from).sum();
    format!("https://github.com/example/shop/pull/{number}")
}

fn branch(job: &JobSettings, at: Moment) -> String {
    let name = job.name.to_lowercase().replace(' ', "-");
    let shown = shown(&job.schedule.zone, at).expect("a known time zone");
    let time = shown.time.to_string().replace(':', "");
    format!("essorun/{name}/{}-{time}", shown.date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        clock::Clock,
        daemon::{Daemon as _, Key},
        example::{self, Example, ExampleDaemon, Planned},
    };
    use essorun_core::{
        api::{Problem, Reply, Request, RunInfo, RunState},
        id::Id,
        permission::Permission,
        schedule::{Repeat, Schedule},
    };
    use futures::executor::block_on;
    use std::time::Duration;

    fn example() -> (Clock, Example) {
        let clock = Clock::manual(example::now(), jiff::tz::TimeZone::UTC);
        (clock.clone(), Example::new(clock, Default::default()))
    }

    fn vps(example: &Example) -> &ExampleDaemon {
        example.machine(&key().machine).unwrap()
    }

    fn key() -> Key {
        example::job(Planned::Packages)
    }

    fn ask(example: &Example, request: Request) -> Reply {
        block_on(vps(example).request(request)).unwrap()
    }

    fn runs(example: &Example) -> Vec<RunInfo> {
        let request = Request::Runs {
            job: key().id,
            before: None,
            most: 9,
        };
        let Reply::Runs(runs) = ask(example, request) else {
            panic!("runs");
        };
        runs
    }

    fn retry(example: &Example, run: &Id) -> Reply {
        ask(example, Request::RetryRun { run: run.clone() })
    }

    fn go(clock: &Clock, example: &Example, seconds: u64) {
        for _ in 0..seconds {
            clock.advance(Duration::from_secs(1));
            example.advance();
        }
    }

    #[test]
    fn a_removed_job_cannot_come_back_with_its_old_id() {
        let (_, example) = example();
        let Reply::Jobs(jobs) = ask(&example, Request::Jobs) else {
            panic!("jobs");
        };
        let job = jobs.into_iter().find(|job| job.job.id == key().id);
        let remove = Request::RemoveJob {
            job: key().id,
            delete_here: false,
            delete_pushed: false,
            anyway: true,
            agreed: Vec::new(),
        };
        assert!(matches!(ask(&example, remove), Reply::JobRemoved(_)));
        let reply = ask(&example, Request::AddJob(job.unwrap().job));
        assert!(
            matches!(reply, Reply::Problem(Problem::NotFound { .. })),
            "{reply:?}"
        );
    }

    #[test]
    fn a_job_keeps_its_mode_and_gets_only_one_that_its_agent_offers() {
        let (_, example) = example();
        let Reply::Jobs(jobs) = ask(&example, Request::Jobs) else {
            panic!("jobs");
        };
        let job = jobs.into_iter().find(|job| job.job.id == key().id);
        let mut job = job.unwrap().job;
        assert_eq!(job.permission, Some(Permission::FullAccess));
        job.permission = Some(Permission::AcceptEdits);
        let Reply::Problem(refused) = ask(&example, Request::ChangeJob(job.clone())) else {
            panic!("a refusal");
        };
        assert_eq!(
            refused.to_string(),
            "Codex does not offer the permission mode \"Accept edits\". It offers: Ask for \
             approval, Approve for me, Full access"
        );
        // Who does not name the mode did not change it.
        job.permission = None;
        let Reply::Job(kept) = ask(&example, Request::ChangeJob(job.clone())) else {
            panic!("a job");
        };
        assert_eq!(kept.job.permission, Some(Permission::FullAccess));
        job.agent = "claude-code".into();
        job.settings.clear();
        let Reply::Job(other) = ask(&example, Request::ChangeJob(job)) else {
            panic!("a job");
        };
        assert_eq!(other.job.mode(), Permission::AcceptEdits);
    }

    #[test]
    fn only_a_failed_step_can_be_retried() {
        let (clock, example) = example();
        let nothing = |run: &Id| {
            let reply = retry(&example, run);
            assert!(
                matches!(reply, Reply::Problem(Problem::NothingToRetry)),
                "{reply:?}"
            );
        };
        // This one passed.
        nothing(&runs(&example)[1].id);
        let id = Id::random();
        let job = key().id;
        ask(
            &example,
            Request::RunJob {
                id: id.clone(),
                job,
            },
        );
        go(&clock, &example, 1);
        assert_eq!(runs(&example)[0].state, RunState::Working);
        nothing(&id);
        // The agent ended, so no step of Essorun failed.
        vps(&example).fail_work(&id);
        assert_eq!(runs(&example)[0].state, RunState::Failed);
        nothing(&id);
        let reply = retry(&example, &Id::random());
        assert!(matches!(reply, Reply::Problem(Problem::NotFound { .. })));
    }

    #[test]
    fn a_repeated_check_says_that_it_was_repeated() {
        let (clock, example) = example();
        let failed = runs(&example)[0].id.clone();
        vps(&example).fail_next_check();
        assert!(matches!(retry(&example, &failed), Reply::Run(_)));
        let busy = retry(&example, &failed);
        assert!(matches!(busy, Reply::Problem(Problem::Busy)), "{busy:?}");
        go(&clock, &example, 20);
        let run = &runs(&example)[0];
        assert_eq!(run.state, RunState::Failed);
        assert_eq!(run.reason.as_deref(), Some("The repeated check failed."));
        assert!(matches!(retry(&example, &failed), Reply::Run(_)));
    }

    #[test]
    fn runs_that_wait_come_first_and_runs_that_did_nothing_never() {
        let settings = JobSettings {
            id: Id::random(),
            name: "Checks".into(),
            project: "shop".into(),
            agent: "codex".into(),
            message: "Check it.".into(),
            settings: BTreeMap::new(),
            schedule: Schedule {
                zone: "UTC".into(),
                repeat: Repeat::Hours {
                    every: 1,
                    start: Moment(0),
                },
            },
            result: JobResult::Commit,
            check: false,
            permission: None,
        };
        let mut job = ExampleJob::new(settings, Moment(0));
        let states = [RunState::NothingChanged, RunState::Skipped]
            .into_iter()
            .chain([RunState::Failed; MOST_UNSEEN + 5])
            .chain([RunState::Interrupted]);
        job.runs = (states.zip((0..100).rev()))
            .map(|(state, end)| RunInfo {
                id: Id::random(),
                job: job.job.id.clone(),
                planned: None,
                created: Moment(end),
                ended: Some(Moment(end)),
                state,
                reason: None,
                session: None,
                branch: None,
                commit: None,
                pushed: false,
                pull_request: None,
            })
            .collect();
        let waits = job.runs.last().unwrap().clone();
        job.seen.insert(waits.id.clone(), waits.ended.unwrap());
        let unseen = job.news().unseen.unwrap();
        assert_eq!(unseen.runs.len(), MOST_UNSEEN);
        assert_eq!(unseen.count as usize, MOST_UNSEEN + 6);
        assert_eq!(unseen.runs[0], waits);
        assert_eq!(unseen.runs[1], job.runs[2]);
        let mut others = unseen.runs[1..].iter();
        assert!(others.all(|run| run.state == RunState::Failed));
    }
}
