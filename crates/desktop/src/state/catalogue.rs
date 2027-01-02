//! The lists and project pages made from machine news.

use crate::{
    clock::{Clock, DAY, MINUTE, age, minutes},
    daemon::{Failure, Job, Key, MAC_NOT_RUNNING, MachineId, Session},
    local::Local,
    memory::Memory,
};
use essorun_core::{
    api::{Moment, ProjectSettings, RunInfo, RunState, SessionInfo, SessionState, Status},
    id::Id,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub struct Machine {
    pub id: MachineId,
    pub name: String,
    pub status: Option<Status>,
    pub modes: BTreeMap<String, String>,
    pub connected: bool,
    /// It is waiting for a snapshot.
    pub asking: bool,
    pub failure: Option<Failure>,
    pub projects: Vec<ProjectSettings>,
    pub sessions: BTreeMap<Id, SessionRow>,
    pub jobs: BTreeMap<Id, Job>,
}

impl Machine {
    pub fn new(id: MachineId, name: String) -> Self {
        Self {
            id,
            name,
            status: None,
            modes: BTreeMap::new(),
            connected: false,
            asking: true,
            failure: None,
            projects: Vec::new(),
            sessions: BTreeMap::new(),
            jobs: BTreeMap::new(),
        }
    }

    pub(super) fn replace_projects(&mut self, mut projects: Vec<ProjectSettings>) {
        let order: BTreeMap<_, _> = self
            .projects
            .iter()
            .enumerate()
            .map(|(index, project)| (project.name.as_str(), index))
            .collect();
        projects.sort_by_key(|project| {
            order
                .get(project.name.as_str())
                .copied()
                .unwrap_or(usize::MAX)
        });
        self.projects = projects;
    }

    pub fn working(&self) -> usize {
        self.sessions
            .values()
            .filter(|row| row.session.info.state == SessionState::Working)
            .count()
    }

    pub fn is_mac(&self) -> bool {
        self.name
            .split_whitespace()
            .any(|word| matches!(word, "Mac" | "MacBook"))
    }

    /// The local daemon, including the Mac in the example.
    pub fn is_this_mac(&self) -> bool {
        self.id == Local::id() || cfg!(feature = "example") && self.id.0 == "mac"
    }

    /// The local daemon has gone away or there was no socket to connect to.
    pub fn not_running(&self) -> bool {
        self.is_this_mac()
            && (self.failure == Some(Failure::Offline)
                || self.failure == Some(Failure::NoAnswer) && self.status.is_some())
    }

    /// The next time of a job. While the machine is away, nobody knows what came
    /// after a time that is over.
    pub fn next_run(&self, job: &Job, now: Moment) -> Option<Moment> {
        job.info.next.filter(|at| self.connected || *at > now)
    }

    /// Why nothing can be asked of it now.
    pub fn away(&self) -> Option<String> {
        if self.connected {
            None
        } else if self.not_running() {
            Some(MAC_NOT_RUNNING.into())
        } else {
            Some(format!("{} is not answering.", self.name))
        }
    }

    pub fn run(&self, job: &Id, run: &Id) -> Option<(&Job, &RunInfo)> {
        let job = self.jobs.get(job)?;
        Some((job, job.run(run)?))
    }

    /// The job that started this session.
    pub fn job_of(&self, session: &SessionInfo) -> Option<&Job> {
        let run = session.run.as_ref()?;
        self.jobs.values().find(|job| job.run(run).is_some())
    }
}

#[derive(Clone, Debug)]
pub struct SessionRow {
    pub key: Key,
    pub session: Session,
    pub since: Moment,
}

impl SessionRow {
    pub fn open(&self) -> bool {
        !self.session.info.archived && is_open(self.session.info.state)
    }

    pub fn needs_you(&self) -> bool {
        !self.session.info.archived
            && match self.session.info.state {
                SessionState::NeedsYou | SessionState::Interrupted => true,
                SessionState::Failed => self.session.info.run.is_none(),
                _ => false,
            }
    }

    pub fn age(&self, clock: &Clock) -> String {
        age(self.since, clock.now())
    }

    pub fn time(&self, clock: &Clock) -> String {
        if self.session.info.state == SessionState::Failed {
            return format!("failed {}", clock.time(self.since));
        }
        let age = || self.age(clock);
        if self.open() {
            match self.session.info.state {
                SessionState::NeedsYou => format!("needs you, {}", age()),
                SessionState::Interrupted => format!("interrupted, {}", age()),
                SessionState::Working => format!("working, {}", age()),
                SessionState::Preparing => "Preparing".into(),
                SessionState::Waiting => "Waiting".into(),
                _ => clock.date(self.session.info.changed),
            }
        } else {
            clock.date(self.session.info.changed)
        }
    }

    /// The time without the word that the mark already says.
    pub fn short_time(&self, clock: &Clock) -> String {
        match self.session.info.state {
            SessionState::Failed => clock.time(self.since),
            SessionState::NeedsYou | SessionState::Interrupted | SessionState::Working
                if self.open() =>
            {
                self.age(clock)
            }
            _ => self.time(clock),
        }
    }

    pub fn files(&self) -> Option<String> {
        if self.session.info.state == SessionState::Failed {
            return Some("Stopped with an error".into());
        }
        Some(match self.session.changed_files? {
            0 => "Nothing changed".into(),
            1 => "1 file changed".into(),
            count => format!("{count} files changed"),
        })
    }
}

/// A project with its machines and, for the list, its recent sessions.
pub struct Project<'a> {
    pub name: &'a str,
    pub machines: Vec<&'a Machine>,
    pub folded: bool,
    pub sessions: Vec<&'a SessionRow>,
}

#[derive(Default)]
pub struct ProjectSessions<'a> {
    pub open: Vec<&'a SessionRow>,
    pub earlier: Vec<&'a SessionRow>,
    pub archived: Vec<&'a SessionRow>,
}

pub enum Need<'a> {
    Session(&'a SessionRow),
    Run {
        machine: &'a Machine,
        job: &'a Job,
        run: &'a RunInfo,
    },
}

impl Need<'_> {
    pub fn time(&self, clock: &Clock) -> String {
        let now = clock.now();
        let waiting = |since| {
            if minutes(since, now) == 0 {
                "now".into()
            } else {
                age(since, now)
            }
        };
        match self {
            Self::Session(row) if row.session.info.state == SessionState::Failed => row.time(clock),
            Self::Session(row) => waiting(row.since),
            Self::Run { run, .. } if waits(run) => waiting(run_time(run)),
            Self::Run { run, .. } => {
                format!("{} {}", run_word(run.state), clock.time(run_time(run)))
            }
        }
    }
}

fn waits(run: &RunInfo) -> bool {
    matches!(run.state, RunState::NeedsYou | RunState::Interrupted)
}

/// What the user should look at once. A run that did nothing is no news.
fn is_result(state: RunState) -> bool {
    matches!(
        state,
        RunState::Failed | RunState::Finished | RunState::FinishedNotChecked
    )
}

fn run_time(run: &RunInfo) -> Moment {
    run.ended.unwrap_or(run.created)
}

fn run_word(state: RunState) -> &'static str {
    match state {
        RunState::Failed => "failed",
        RunState::Finished => "passed",
        _ => "finished",
    }
}

pub fn needs_you(machines: &[Machine]) -> Vec<Need<'_>> {
    let mut sessions: Vec<_> = machines
        .iter()
        .flat_map(|machine| machine.sessions.values())
        .filter(|row| row.needs_you())
        .collect();
    sessions.sort_by_key(|row| (std::cmp::Reverse(row.since), &row.key));
    let mut found: Vec<_> = machines
        .iter()
        .flat_map(|machine| {
            machine.jobs.values().flat_map(move |job| {
                job.runs()
                    .filter(|run| {
                        // The same conversation can be there already, with its question.
                        let session = run.session.as_ref();
                        let row = session.and_then(|id| machine.sessions.get(id));
                        !row.is_some_and(SessionRow::needs_you)
                            && (waits(run) || is_result(run.state) && job.is_unseen(&run.id))
                    })
                    .map(move |run| (machine, job, run))
            })
        })
        .collect();
    found.sort_by_key(|(_, _, run)| {
        (
            !waits(run),
            run.state != RunState::Failed,
            std::cmp::Reverse(run.ended),
            &run.id,
        )
    });
    sessions
        .into_iter()
        .map(Need::Session)
        .chain(
            found
                .into_iter()
                .map(|(machine, job, run)| Need::Run { machine, job, run }),
        )
        .collect()
}

pub fn projects<'a>(machines: &'a [Machine], memory: &Memory, now: Moment) -> Vec<Project<'a>> {
    let mut seen = BTreeSet::new();
    machines
        .iter()
        .flat_map(|machine| &machine.projects)
        .filter(|project| seen.insert(project.name.as_str()))
        .map(|project| {
            let name = &project.name;
            let with_project: Vec<_> = machines
                .iter()
                .filter(|machine| machine.projects.iter().any(|project| project.name == *name))
                .collect();
            let sessions = project_sessions(machines, name);
            Project {
                name,
                machines: with_project,
                folded: memory.folded.contains(name),
                sessions: sessions
                    .earlier
                    .iter()
                    .copied()
                    .filter(|row| row.needs_you())
                    .chain(sessions.open)
                    .chain(sessions.earlier.iter().copied().filter(|row| {
                        !row.needs_you() && now.0.saturating_sub(row.session.info.changed.0) < DAY
                    }))
                    .collect(),
            }
        })
        .collect()
}

pub fn project_sessions<'a>(machines: &'a [Machine], name: &str) -> ProjectSessions<'a> {
    let mut found = ProjectSessions::default();
    for row in machines
        .iter()
        .flat_map(|machine| machine.sessions.values())
    {
        let info = &row.session.info;
        if info.project != name || info.run.is_some() {
            continue;
        }
        if info.archived {
            found.archived.push(row);
        } else if row.open() {
            found.open.push(row);
        } else {
            found.earlier.push(row);
        }
    }
    found
        .open
        .sort_by_key(|row| (!row.needs_you(), row.since, &row.key));
    for rows in [&mut found.earlier, &mut found.archived] {
        rows.sort_by_key(|row| (std::cmp::Reverse(row.session.info.changed), &row.key));
    }
    found
}

pub fn next_job(machines: &[Machine], now: Moment) -> Option<Moment> {
    machines
        .iter()
        .flat_map(|machine| machine.jobs.values().map(move |job| (machine, job)))
        .filter(|(_, job)| !job.info.paused)
        .filter_map(|(machine, job)| machine.next_run(job, now))
        .min()
}

pub fn is_open(state: SessionState) -> bool {
    works(state) || state == SessionState::Interrupted
}

/// Whether a stop would end something. A question waits in the middle of the work.
pub fn works(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Preparing
            | SessionState::Waiting
            | SessionState::Working
            | SessionState::NeedsYou
    )
}

pub fn next_minute(since: Moment, now: Moment) -> Moment {
    Moment(
        since
            .0
            .saturating_add(minutes(since, now).saturating_add(1).saturating_mul(MINUTE)),
    )
}

pub fn next_change(machines: &[Machine], clock: &Clock) -> Option<Moment> {
    let now = clock.now();
    machines
        .iter()
        .flat_map(|machine| machine.sessions.values())
        .filter_map(|row| {
            let info = &row.session.info;
            let working = info.state == SessionState::Working;
            if row.open() {
                (row.needs_you() || working && info.run.is_none())
                    .then(|| next_minute(row.since, now))
            } else {
                (info.run.is_none() && !info.archived && !row.needs_you())
                    .then(|| Moment(info.changed.0.saturating_add(DAY)))
            }
        })
        .chain(
            needs_you(machines)
                .into_iter()
                .filter_map(|need| match need {
                    Need::Run { run, .. } if waits(run) => Some(next_minute(run_time(run), now)),
                    _ => None,
                }),
        )
        .chain(
            (machines.iter().filter(|machine| !machine.connected))
                .flat_map(|machine| machine.jobs.values())
                .filter_map(|job| job.info.next),
        )
        .chain(clock.midnight())
        .filter(|at| *at > now)
        .min()
}

/// Names the settings that can be chosen in the app.
pub const MODEL: &str = "model";
pub const REASONING: &str = "thought_level";
