//! Jobs, and the moment at which one of them starts.
//!
//! A planned time never runs twice, because of three things:
//!
//! 1. The next time of a job is saved. It is never calculated from the clock
//!    again.
//! 2. The new run, its session with the message, and the next time of the job
//!    are one transaction on the disk. Nothing is started before that.
//! 3. The database refuses a second run for the same planned time.

use essorun_core::{
    api::{JobInfo, JobSettings, Moment, NewSession, RunInfo, RunState},
    id::Id,
    schedule::{Skipped, Step},
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{DaemonStore, Planned, Safety, from_json, moment, runs, sessions, to_id, to_json};
use crate::{Error, Result, file::PATIENCE};

/// So many runs come with a job in the list.
const LAST_RUNS: u32 = 5;

/// How [`DaemonStore::add_job`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    New(JobInfo),
    /// The same request came before.
    Exists(JobInfo),
    /// It was removed. It must not come back.
    Removed,
    NameInUse,
    NoProject,
}

/// How [`DaemonStore::change_job`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    Done(Box<JobInfo>),
    Missing,
    NameInUse,
    NoProject,
}

/// What [`DaemonStore::decide`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    /// The time of the job has not come, or somebody else decided already.
    Wait,
    Started(RunInfo),
    Skipped(RunInfo),
}

/// How [`DaemonStore::run_now`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunNow {
    New(RunInfo),
    /// The same request came before.
    Exists(RunInfo),
    /// The last run of this job is not over.
    Busy,
    NoJob,
    IdInUse,
}

/// Chooses the title, the branch and the folder for a run. The moment is the
/// planned time, or the time when the user started it.
pub type Plan<'a> = &'a dyn Fn(&JobSettings, Moment) -> Planned;

struct Job {
    settings: JobSettings,
    paused: bool,
    next: Option<Moment>,
    decided: Option<Moment>,
    /// A phone chose its permission mode, or wrote its task.
    by_phone: bool,
}

const COLUMNS: &str = "settings, paused, next, decided, permission_by_phone";

fn read(row: &Row<'_>) -> rusqlite::Result<Result<Job>> {
    let settings: String = row.get(0)?;
    let paused = row.get(1)?;
    let (next, decided) = (moment(row, 2)?, moment(row, 3)?);
    let by_phone = row.get(4)?;
    let build = |settings| Job {
        settings,
        paused,
        next,
        decided,
        by_phone,
    };
    Ok(from_json(&settings).map(build))
}

fn find(db: &Connection, job: &Id) -> Result<Option<Job>> {
    let sql = format!("SELECT {COLUMNS} FROM jobs WHERE id = ?");
    let mut find = db.prepare_cached(&sql)?;
    find.query_row([job.as_str()], read).optional()?.transpose()
}

impl Job {
    /// The first time after `now` that nobody has decided about. When the clock
    /// went back, the times that already ran come again, and they do not count.
    fn next_after(&self, now: Moment) -> Option<Moment> {
        let after = self.decided.map_or(now, |decided| decided.max(now));
        self.settings.schedule.next_after(after)
    }

    fn info(self, db: &Connection) -> Result<JobInfo> {
        let (unseen, unseen_count) = runs::unseen(db, &self.settings.id)?;
        Ok(JobInfo {
            unseen,
            unseen_count,
            last_runs: runs::newest(db, &self.settings.id, None, LAST_RUNS)?,
            active_run: runs::active(db, &self.settings.id)?.map(Box::new),
            job: self.settings,
            paused: self.paused,
            next: self.next,
        })
    }
}

fn info(db: &Connection, job: &Id) -> Result<Option<JobInfo>> {
    find(db, job)?.map(|job| job.info(db)).transpose()
}

fn exists(db: &Connection, sql: &str, values: impl rusqlite::Params) -> Result<bool> {
    let sql = format!("SELECT EXISTS ({sql})");
    Ok(db.query_row(&sql, values, |row| row.get(0))?)
}

fn has_name(db: &Connection, name: &str, except: &Id) -> Result<bool> {
    let sql = "SELECT 1 FROM jobs WHERE name = ? AND id != ?";
    exists(db, sql, params![name, except.as_str()])
}

fn has_project(db: &Connection, name: &str) -> Result<bool> {
    exists(db, "SELECT 1 FROM projects WHERE name = ?", [name])
}

/// The run and its session, with the message of the job. They have the same id.
fn start(
    db: &Connection,
    id: &Id,
    Job {
        settings: job,
        by_phone,
        ..
    }: &Job,
    planned: Option<Moment>,
    now: Moment,
    plan: Plan<'_>,
) -> Result<RunInfo> {
    let new = NewSession {
        files: Vec::new(),
        id: id.clone(),
        project: job.project.clone(),
        agent: job.agent.clone(),
        message: job.message.clone(),
        new_worktree: true,
        settings: job.settings.clone(),
        permission: job.permission,
    };
    let mut chosen = plan(job, planned.unwrap_or(now));
    chosen.by_phone = *by_phone;
    chosen.branch = sessions::free_branch(db, chosen.branch)?;
    let session = sessions::insert(db, &new, &chosen, now)?;
    db.execute(
        "INSERT INTO runs (id, job, planned, created, state, session, settings)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            id.as_str(),
            job.id.as_str(),
            planned.map(|planned| planned.0),
            now.0,
            runs::to_word(RunState::Planned)?,
            session,
            to_json(job)?,
        ],
    )?;
    runs::known(db, id)
}

impl DaemonStore {
    /// `by_phone`: a phone asks for it.
    pub fn add_job(&mut self, job: &JobSettings, by_phone: bool, now: Moment) -> Result<Added> {
        let settings = to_json(job)?;
        self.change(Safety::OnDisk, |db| {
            if let Some(job) = info(db, &job.id)? {
                return Ok(Added::Exists(job));
            }
            let sql = "SELECT 1 FROM removed_jobs WHERE id = ?";
            if exists(db, sql, [job.id.as_str()])? {
                return Ok(Added::Removed);
            }
            if has_name(db, &job.name, &job.id)? {
                return Ok(Added::NameInUse);
            }
            if !has_project(db, &job.project)? {
                return Ok(Added::NoProject);
            }
            let next = job.schedule.next_after(now).map(|next| next.0);
            let sql = "INSERT INTO jobs (id, name, project, settings, next, permission_by_phone)
                VALUES (?, ?, ?, ?, ?, ?)";
            let id = job.id.as_str();
            db.execute(
                sql,
                params![id, job.name, job.project, settings, next, by_phone],
            )?;
            info(db, &job.id)?.map(Added::New).ok_or(Error::WrongStep)
        })
    }

    pub fn job(&self, job: &Id) -> Result<Option<JobInfo>> {
        info(&self.db, job)
    }

    /// All jobs, by their names.
    pub fn jobs(&self) -> Result<Vec<JobInfo>> {
        let sql = format!("SELECT {COLUMNS} FROM jobs ORDER BY name");
        let mut all = self.db.prepare_cached(&sql)?;
        let all = all.query_map([], read)?;
        all.map(|job| job??.info(&self.db)).collect()
    }

    /// A run that already works keeps the old settings. Only another schedule
    /// changes the next time, so that no change can make a job miss it. Without
    /// `by_phone`, a computer changed something else than the permission mode.
    pub fn change_job(
        &mut self,
        new: &JobSettings,
        by_phone: Option<bool>,
        now: Moment,
    ) -> Result<Changed> {
        let settings = to_json(new)?;
        self.change(Safety::OnDisk, |db| {
            let Some(mut job) = find(db, &new.id)? else {
                return Ok(Changed::Missing);
            };
            if has_name(db, &new.name, &new.id)? {
                return Ok(Changed::NameInUse);
            }
            if !has_project(db, &new.project)? {
                return Ok(Changed::NoProject);
            }
            let is_new_time = job.settings.schedule != new.schedule;
            job.settings = new.clone();
            job.by_phone = by_phone.unwrap_or(job.by_phone);
            if is_new_time && !job.paused {
                job.next = job.next_after(now);
            }
            let sql = "UPDATE jobs SET name = ?, project = ?, settings = ?, next = ?,
                permission_by_phone = ? WHERE id = ?";
            let (id, next) = (new.id.as_str(), job.next.map(|next| next.0));
            let (name, project) = (&new.name, &new.project);
            db.execute(
                sql,
                params![name, project, settings, next, job.by_phone, id],
            )?;
            Ok(Changed::Done(Box::new(job.info(db)?)))
        })
    }

    /// `None` when there is no such job.
    pub fn pause_job(&mut self, id: &Id, paused: bool, now: Moment) -> Result<Option<JobInfo>> {
        self.change(Safety::OnDisk, |db| {
            let Some(mut job) = find(db, id)? else {
                return Ok(None);
            };
            if job.paused != paused {
                job.paused = paused;
                job.next = (!paused).then(|| job.next_after(now)).flatten();
                let sql = "UPDATE jobs SET paused = ?, next = ? WHERE id = ?";
                let next = job.next.map(|next| next.0);
                db.execute(sql, params![paused, next, id.as_str()])?;
            }
            job.info(db).map(Some)
        })
    }

    /// Pauses the schedule and tells recovery to stop the active run if the
    /// daemon dies before its cancellation ends.
    pub fn pause_for_removal(&mut self, job: &Id) -> Result<Option<JobInfo>> {
        self.change(Safety::OnDisk, |db| {
            let Some(mut found) = find(db, job)? else {
                return Ok(None);
            };
            let id = job.as_str();
            db.execute("UPDATE jobs SET paused = 1, next = NULL WHERE id = ?", [id])?;
            db.execute(
                "UPDATE runs SET stopping = 1 WHERE job = ? AND ended IS NULL",
                [id],
            )?;
            found.paused = true;
            found.next = None;
            found.info(db).map(Some)
        })
    }

    pub fn runs_to_remove(&self, job: &Id) -> Result<Vec<runs::Run>> {
        runs::for_removal(&self.db, job)
    }

    /// The job has been paused and its run stopped. `false` when there was never
    /// such a job.
    pub fn remove_job(&mut self, job: &Id) -> Result<bool> {
        let removed = self.change(Safety::OnDisk, |db| {
            let id = job.as_str();
            if db.execute("DELETE FROM jobs WHERE id = ?", [id])? == 0 {
                return exists(db, "SELECT 1 FROM removed_jobs WHERE id = ?", [id]);
            }
            db.execute("INSERT INTO removed_jobs (id) VALUES (?)", [id])?;
            runs::forget_lost(db)?;
            Ok(true)
        })?;
        if removed {
            self.empty_log(PATIENCE)?;
        }
        Ok(removed)
    }

    /// When the next job starts.
    pub fn next_time(&self) -> Result<Option<Moment>> {
        let sql = "SELECT min(next) FROM jobs";
        let next: Option<i64> = self.db.query_row(sql, [], |row| row.get(0))?;
        Ok(next.map(Moment))
    }

    /// The jobs whose time has come, the oldest time first.
    pub fn due_jobs(&self, now: Moment) -> Result<Vec<Id>> {
        let sql = "SELECT id FROM jobs WHERE next <= ? ORDER BY next, key";
        let mut due = self.db.prepare_cached(sql)?;
        let due = due.query_map([now.0], |row| row.get(0))?;
        due.map(|id| to_id(id?)).collect()
    }

    /// Decides about the next planned time of a job, and saves everything about
    /// it in one step. `run` is the id for a new run. `full` is the reason why no
    /// run may start now. `why` writes the other reasons for the user.
    pub fn decide(
        &mut self,
        job: &Id,
        run: &Id,
        now: Moment,
        full: Option<&str>,
        plan: Plan<'_>,
        why: &dyn Fn(Skipped) -> String,
    ) -> Result<Decided> {
        self.change(Safety::OnDisk, |db| {
            let Some(job) = find(db, job)? else {
                return Ok(Decided::Wait);
            };
            let Some(planned) = job.next else {
                return Ok(Decided::Wait);
            };
            let id = job.settings.id.as_str();
            let busy = runs::is_busy(db, id)?;
            let (next, reason) = match job.settings.schedule.step(planned, now, busy) {
                Step::Wait => return Ok(Decided::Wait),
                Step::Start { next } => (next, full.map(Into::into)),
                Step::Skip { why: skipped, next } => (next, Some(why(skipped))),
            };
            let sql = "UPDATE jobs SET next = ?, decided = ? WHERE id = ?";
            db.execute(sql, params![next.map(|next| next.0), planned.0, id])?;
            let Some(reason) = reason else {
                let run = start(db, run, &job, Some(planned), now, plan)?;
                return Ok(Decided::Started(run));
            };
            let skipped = runs::to_word(RunState::Skipped)?;
            db.execute(
                "INSERT INTO runs (id, job, planned, created, ended, state, reason)
                 VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)",
                params![run.as_str(), id, planned.0, now.0, skipped, reason],
            )?;
            Ok(Decided::Skipped(runs::known(db, run)?))
        })
    }

    /// Starts a job because the user wants it. Its next planned time stays.
    pub fn run_now(&mut self, run: &Id, job: &Id, now: Moment, plan: Plan<'_>) -> Result<RunNow> {
        self.change(Safety::OnDisk, |db| {
            if let Some(known) = runs::find(db, run)? {
                return Ok(if known.info.job == *job {
                    RunNow::Exists(known.info)
                } else {
                    RunNow::IdInUse
                });
            }
            let Some(job) = find(db, job)? else {
                return Ok(RunNow::NoJob);
            };
            if sessions::is_used(db, run)? {
                return Ok(RunNow::IdInUse);
            }
            if runs::is_busy(db, job.settings.id.as_str())? {
                return Ok(RunNow::Busy);
            }
            let run = start(db, run, &job, None, now, plan)?;
            Ok(RunNow::New(run))
        })
    }

    /// The runs of a job, the newest one first, or those that are older than
    /// `before`. `None` when there is no such job.
    pub fn runs(&self, job: &Id, before: Option<&Id>, most: u32) -> Result<Option<Vec<RunInfo>>> {
        if find(&self.db, job)?.is_none() {
            return Ok(None);
        }
        runs::newest(&self.db, job, before, most).map(Some)
    }
}
