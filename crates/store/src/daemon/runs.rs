//! One time that a job is carried out.
//!
//! ```text
//! planned ─► preparing ─► working ⇄ needs-you ─► checking ─► committing ─► pushing ─► finished
//!                            ▲                      │
//!                            └── the check failed ──┘
//! ```
//!
//! While the agent works, the run follows its session: [`follow`] changes both
//! in the same transaction. The later steps come with a [`RunChange`], again
//! together with the state of the session. So the two can never disagree.
//!
//! Every step is saved before it starts. `recovery` says what a new daemon does
//! with each of them.

use essorun_core::{
    api::{Item, JobSettings, Moment, ProjectSettings, RunInfo, RunState, SessionState},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use super::{
    Change, DaemonStore, Safety, from_json, history, is_active, key, known_key,
    messages::OF_THE_RUN, moment, save_state, state, to_id, to_json,
};
use crate::{Error, Result};

/// How a run ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub state: RunState,
    pub reason: Option<String>,
}

impl Outcome {
    pub fn checks_failed(times: u32) -> Self {
        Self {
            state: RunState::Failed,
            reason: Some(format!("The check failed {times} times.")),
        }
    }
}

/// Where the branch of a run goes, when it becomes a pull request.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Target {
    /// It can hold a password, so it is never shown.
    pub address: String,
    /// The main branch there.
    pub main_branch: String,
    /// Such as `github.com/owner/name`.
    pub repository: String,
}

impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Target({}, {})", self.repository, self.main_branch)
    }
}

/// Everything that is needed to go on with a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub info: RunInfo,
    /// As they were when it started. `None` when its session is gone.
    pub settings: Option<JobSettings>,
    /// How it ends when the steps that still come go well.
    pub outcome: Option<Outcome>,
    /// The step that is done next when the user wants to go on.
    pub again: Option<RunState>,
    pub failed_checks: u32,
    /// Opaque workspace record. An empty string means it could not be saved.
    pub retry_files: Option<String>,
    /// How long the agent worked, in milliseconds.
    pub worked: u64,
    pub target: Option<Target>,
    /// A push was recorded, including before Essorun tracked who made it.
    pub pushed: bool,
    /// Essorun created the branch, and removal confirmed it was gone.
    pub branch_gone: bool,
    /// The session is hidden but its deletion may still need to finish.
    pub deleting: bool,
}

impl Run {
    /// Also recognizes runs saved before check-only retries existed.
    pub fn can_repeat_check(&self) -> bool {
        self.settings.as_ref().is_some_and(|job| job.check)
            && self.info.commit.is_some()
            && self.failed_checks > 0
            && self.outcome.as_ref() == Some(&Outcome::checks_failed(self.failed_checks))
    }
}

/// The next step of a run. What is `None` stays as it was, except for the reason
/// and `again`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunChange {
    pub state: RunState,
    /// For the user, when it is over.
    pub reason: Option<String>,
    pub outcome: Option<Outcome>,
    pub again: Option<RunState>,
    pub commit: Option<String>,
    pub pull_request: Option<String>,
    /// The check has failed once more.
    pub failed_check: bool,
    pub retry_files: Option<String>,
    /// What Essorun itself wants to tell the agent. It waits like every other
    /// message and goes to the agent at most once.
    pub message: Option<String>,
}

impl RunChange {
    pub fn to(state: RunState) -> Self {
        Self {
            state,
            reason: None,
            outcome: None,
            again: None,
            commit: None,
            pull_request: None,
            failed_check: false,
            retry_files: None,
            message: None,
        }
    }

    pub fn because(state: RunState, reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::to(state)
        }
    }
}

/// How [`DaemonStore::retry_run`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retried {
    Yes(Box<RunInfo>),
    NoRun,
    /// It did not fail in its last step, or its session is gone.
    Nothing,
    /// The session does something else at the moment.
    Busy,
}

const COLUMNS: &str = "runs.id, job, planned, runs.created, ended, runs.state, reason, \
     sessions.id, sessions.branch, commit_id, pull_request, \
     runs.settings, outcome, again, failed_checks, worked, remote, base, repository, pushed, \
     runs.session IS NOT NULL AND sessions.id IS NULL, retry_files, seen";

/// A session that is being deleted does not count any more.
const TABLES: &str = "runs LEFT JOIN sessions \
     ON sessions.key = runs.session AND NOT sessions.deleting";

/// The runs in [`JobInfo::unseen`](essorun_core::api::JobInfo::unseen). SQLite uses
/// the index `runs_to_see` only when both say the same.
const TO_SEE: &str = "(runs.state = 'interrupted' OR (seen = 0 \
     AND runs.state IN ('failed', 'finished', 'finished-not-checked')))";

/// The most of them that are not interrupted.
const MOST_UNSEEN: u32 = 20;

/// The same word that is used on the line to the devices.
pub(super) fn to_word(state: RunState) -> Result<String> {
    match serde_json::to_value(state) {
        Ok(serde_json::Value::String(word)) => Ok(word),
        _ => Err(Error::Unreadable),
    }
}

pub(super) fn from_word(word: &str) -> Result<RunState> {
    serde_json::from_value(word.into()).map_err(|_| Error::Unreadable)
}

fn read(row: &Row<'_>) -> rusqlite::Result<Result<Run>> {
    let (id, job, state): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(5)?);
    let (planned, created, ended) = (moment(row, 2)?, row.get(3)?, moment(row, 4)?);
    let (reason, session): (_, Option<String>) = (row.get(6)?, row.get(7)?);
    let (branch, commit, pull_request) = (row.get(8)?, row.get(9)?, row.get(10)?);
    let (settings, outcome): (Option<String>, Option<String>) = (row.get(11)?, row.get(12)?);
    let (again, failed_checks): (Option<String>, _) = (row.get(13)?, row.get(14)?);
    let (worked, remote, base): (i64, Option<_>, Option<_>) =
        (row.get(15)?, row.get(16)?, row.get(17)?);
    let (repository, pushed): (Option<_>, u32) = (row.get(18)?, row.get(19)?);
    let deleting = row.get(20)?;
    let (retry_files, seen) = (row.get(21)?, row.get(22)?);
    let build = || {
        Ok(Run {
            info: RunInfo {
                id: to_id(id)?,
                job: to_id(job)?,
                planned,
                created: Moment(created),
                ended,
                state: from_word(&state)?,
                reason,
                session: session.map(to_id).transpose()?,
                branch,
                commit,
                pull_request,
                pushed: pushed == 2,
                seen,
            },
            settings: settings.map(|text| from_json(&text)).transpose()?,
            outcome: outcome.map(|text| from_json(&text)).transpose()?,
            again: again.map(|word| from_word(&word)).transpose()?,
            failed_checks,
            retry_files,
            worked: u64::try_from(worked).unwrap_or(0),
            target: remote
                .zip(base)
                .zip(repository)
                .map(|((address, main_branch), repository)| Target {
                    address,
                    main_branch,
                    repository,
                }),
            pushed: matches!(pushed, 1 | 2),
            branch_gone: pushed == 3,
            deleting,
        })
    };
    Ok(build())
}

pub(super) fn find(db: &Connection, run: &Id) -> Result<Option<Run>> {
    let sql = format!("SELECT {COLUMNS} FROM {TABLES} WHERE runs.id = ?");
    let mut find = db.prepare_cached(&sql)?;
    find.query_row([run.as_str()], read).optional()?.transpose()
}

pub(super) fn known(db: &Connection, run: &Id) -> Result<RunInfo> {
    let run = find(db, run)?.ok_or(Error::WrongStep)?;
    Ok(run.info)
}

pub(super) fn newest(
    db: &Connection,
    job: &Id,
    before: Option<&Id>,
    most: u32,
) -> Result<Vec<RunInfo>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE job = ?1
            AND (?2 IS NULL OR runs.key < (SELECT key FROM runs WHERE id = ?2))
         ORDER BY runs.key DESC LIMIT ?3"
    );
    let mut all = db.prepare_cached(&sql)?;
    let before = before.map(Id::as_str);
    let all = all.query_map(params![job.as_str(), before, most], read)?;
    all.map(|run| Ok(run??.info)).collect()
}

/// Runs with a session to check, or that may have left a branch on GitHub.
pub(super) fn for_removal(db: &Connection, job: &Id) -> Result<Vec<Run>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE job = ? AND
           (runs.session IS NOT NULL OR
            (pushed != 3 AND (pushed != 0 OR pull_request IS NOT NULL OR again = 'pushing')))
         ORDER BY runs.key DESC"
    );
    let mut list = db.prepare_cached(&sql)?;
    let rows = list.query_map([job.as_str()], read)?;
    rows.map(|row| row?).collect()
}

/// The run that is not over. A job has at most one, and newer ones were skipped.
pub(super) fn active(db: &Connection, job: &Id) -> Result<Option<RunInfo>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE job = ? AND ended IS NULL
            ORDER BY runs.key DESC LIMIT 1"
    );
    let mut find = db.prepare_cached(&sql)?;
    let found = find
        .query_row([job.as_str()], read)
        .optional()?
        .transpose()?;
    Ok(found.map(|run| run.info))
}

/// The ended runs that the user should look at, and how many there are without
/// the limit.
pub(super) fn unseen(db: &Connection, job: &Id) -> Result<(Vec<RunInfo>, u32)> {
    let sql = format!(
        "SELECT count(*), count(*) FILTER (WHERE state = 'interrupted')
         FROM runs WHERE job = ? AND {TO_SEE}"
    );
    let mut count = db.prepare_cached(&sql)?;
    let (all, interrupted): (u32, u32) =
        count.query_row([job.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))?;
    if all == 0 {
        return Ok((Vec::new(), 0));
    }
    let mut list = db.prepare_cached(&list_unseen())?;
    let list = list.query_map(params![job.as_str(), interrupted + MOST_UNSEEN], read)?;
    let list: Result<_> = list.map(|run| Ok(run??.info)).collect();
    Ok((list?, all))
}

fn list_unseen() -> String {
    format!(
        "SELECT {COLUMNS} FROM {TABLES} WHERE job = ? AND {TO_SEE}
         ORDER BY runs.state = 'interrupted' DESC, runs.key DESC LIMIT ?"
    )
}

/// Something still happens by itself in a run of this job, or it waits for an
/// answer of the user.
pub(super) fn is_busy(db: &Connection, job: &str) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM runs WHERE job = ? AND ended IS NULL)";
    Ok(db.query_row(sql, [job], |row| row.get(0))?)
}

/// Runs that nobody can see any more: the job is gone, and the session too.
pub(super) fn forget_lost(db: &Connection) -> Result<()> {
    let sql = "DELETE FROM runs WHERE session IS NULL AND job NOT IN (SELECT id FROM jobs)";
    db.execute(sql, [])?;
    Ok(())
}

/// The session is gone for good. The message of the job was a part of it, and the
/// address of the remote can hold a password. The reason of a failure can repeat what
/// the agent or another program said.
pub(super) fn forget_text(db: &Connection, session: &Id) -> Result<()> {
    let sql = "UPDATE runs SET settings = NULL, remote = NULL, base = NULL, repository = NULL,
            answer_after = NULL, answer_through = NULL, check_prompt = NULL, outcome = NULL,
            retry_files = NULL,
            reason = CASE WHEN state = ?2 AND reason != ?3 THEN ?4 ELSE reason END
        WHERE id = ?1";
    let failed = to_word(RunState::Failed)?;
    db.execute(
        sql,
        params![session.as_str(), failed, DELETED, REASON_IS_GONE],
    )?;
    forget_lost(db)
}

const DELETED: &str = "You deleted its session before it was done.";
const REASON_IS_GONE: &str = "It failed. You deleted its session, and the reason with it.";

/// The state of the run to which this session belongs.
pub(super) fn state_of(db: &Connection, session: i64) -> Result<Option<RunState>> {
    let mut find = db.prepare_cached("SELECT state FROM runs WHERE session = ?")?;
    let found = find.query_row([session], |row| row.get::<_, String>(0));
    found.optional()?.map(|word| from_word(&word)).transpose()
}

/// The run waits until the user goes on with it. A message is only a talk then.
pub(super) fn waits_for_user(db: &Connection, session: i64) -> Result<bool> {
    Ok(state_of(db, session)? == Some(RunState::Interrupted))
}

/// Until the agent is done, the run says the same as its session. Nothing that
/// happens in the session wakes up a run that is over. Only [`go_on`] and
/// [`DaemonStore::retry_run`] do that.
pub(super) fn follow(db: &Connection, session: i64, now: SessionState, at: Moment) -> Result<()> {
    use RunState::{Interrupted, NeedsYou, Planned, Preparing, Working};
    let Some(old) = state_of(db, session)? else {
        return Ok(());
    };
    if !matches!(old, Planned | Preparing | Working | NeedsYou) {
        return Ok(());
    }
    let new = match now {
        SessionState::Preparing => Preparing,
        // It has not begun, and it waits for a free place.
        SessionState::Waiting if matches!(old, Planned | Preparing) => old,
        SessionState::Waiting | SessionState::Working => Working,
        SessionState::NeedsYou => NeedsYou,
        // Whoever ends the work says how the run goes on. Without that, it waits
        // for the user.
        SessionState::Ready | SessionState::Interrupted | SessionState::Failed => Interrupted,
    };
    if new != old {
        change(db, session, &RunChange::to(new), at)?;
    }
    Ok(())
}

/// Takes the next step. Something was achieved, so the restarts are counted from
/// the beginning again.
pub(super) fn change(db: &Connection, session: i64, next: &RunChange, at: Moment) -> Result<()> {
    let outcome = next.outcome.as_ref().map(to_json).transpose()?;
    let again = next.again.map(to_word).transpose()?;
    let ended = next.state.is_over().then_some(at.0);
    let sql = "UPDATE runs SET state = ?2, reason = ?3, ended = ?4, again = ?5, seen = 0,
            outcome = coalesce(?6, outcome), commit_id = coalesce(?7, commit_id),
            pull_request = coalesce(?8, pull_request), failed_checks = failed_checks + ?9,
            restarts = 0, stopping = CASE WHEN ?4 IS NULL THEN stopping ELSE 0 END,
            wanted = wanted OR state = ?10,
            check_prompt = CASE WHEN ?9 THEN ?11 ELSE check_prompt END,
            pushed = CASE WHEN ?2 = 'pushing' AND pushed = 3 THEN 0 ELSE pushed END,
            retry_files = coalesce(?12, retry_files)
        WHERE session = ?1";
    db.prepare_cached(sql)?.execute(params![
        session,
        to_word(next.state)?,
        next.reason,
        ended,
        again,
        outcome,
        next.commit,
        next.pull_request,
        next.failed_check,
        to_word(RunState::Interrupted)?,
        next.message,
        next.retry_files,
    ])?;
    if matches!(
        next.state,
        RunState::Failed | RunState::Interrupted | RunState::Skipped
    ) || next
        .outcome
        .as_ref()
        .is_some_and(|outcome| outcome.state == RunState::Failed)
    {
        super::queue::set_paused(db, session, true)?;
    }
    if next.state.is_over() {
        // What Essorun itself wanted to tell the agent has no meaning any more.
        // It must not stand before the next message of the user.
        let sql = "UPDATE messages SET state = 'dropped'
            WHERE session = ? AND state = 'waiting' AND own";
        db.prepare_cached(sql)?.execute([session])?;
    }
    if let Some(text) = &next.message {
        tell_agent(db, session, text, false, at)?;
    }
    Ok(())
}

/// Saves a message of our own. The user sees it in the history.
pub(super) fn tell_agent(
    db: &Connection,
    session: i64,
    text: &str,
    for_late_answer: bool,
    at: Moment,
) -> Result<Id> {
    let sql = "INSERT INTO messages (id, session, text, own) VALUES (?, ?, ?, ?)";
    let id = Id::random();
    let own = if for_late_answer { 2 } else { 1 };
    db.execute(sql, params![id.as_str(), session, text, own])?;
    let text = format!("Essorun wrote to the agent:\n{text}");
    history::append(db, session, &[Item::Notice { text }], at)?;
    Ok(id)
}

/// The user deletes the session, so the run cannot go on.
pub(super) fn end_with_session(db: &Connection, session: i64, at: Moment) -> Result<()> {
    if let Some(state) = state_of(db, session)?
        && (!state.is_over() || state == RunState::Interrupted)
    {
        let sql = "SELECT again = 'pushing' FROM runs WHERE session = ?";
        let stopped: Option<bool> = db.query_row(sql, [session], |row| row.get(0))?;
        let mut end = RunChange::because(RunState::Failed, DELETED);
        // The branch may be on the remote, and the removal of the job says so.
        end.again =
            (state == RunState::Pushing || stopped == Some(true)).then_some(RunState::Pushing);
        change(db, session, &end, at)?;
    }
    Ok(())
}

/// The user goes on with an interrupted run. `false` when this is not such a run.
/// The agent gets the task when it still waits, and `text` when it does not.
pub(super) fn go_on(db: &Connection, session: i64, text: &str, at: Moment) -> Result<bool> {
    if !waits_for_user(db, session)? {
        return Ok(false);
    }
    let sql = "SELECT again FROM runs WHERE session = ?";
    let again: Option<String> = db.query_row(sql, [session], |row| row.get(0))?;
    let step = match again {
        // The agent was done already.
        Some(step) => RunChange::to(from_word(&step)?),
        None => {
            let sql = format!(
                "SELECT EXISTS (SELECT 1 FROM messages
                WHERE session = ?1 AND state = 'waiting' AND ({OF_THE_RUN}))"
            );
            let task_or_repair_waits: bool = db.query_row(&sql, [session], |row| row.get(0))?;
            RunChange {
                message: (!task_or_repair_waits)
                    .then(|| with_check(db, session, text))
                    .transpose()?,
                ..RunChange::to(RunState::Working)
            }
        }
    };
    change(db, session, &step, at)?;
    Ok(true)
}

/// A repair message may never have reached the agent.
pub(super) fn with_check(db: &Connection, session: i64, text: &str) -> Result<String> {
    let sql = "SELECT check_prompt FROM runs WHERE session = ?";
    let check: Option<String> = db.query_row(sql, [session], |row| row.get(0))?;
    Ok(match check {
        Some(check) => format!("{text}\n\n{check}"),
        None => text.into(),
    })
}

/// Where a failed run begins again. The user can have worked with the agent since
/// then. So a run that would end as checked does not begin with the commit, but
/// with the check. A run that has already failed stays failed: a check cannot say
/// that an agent was done which was stopped after the longest time.
fn step_again(run: &Run) -> Option<RunState> {
    let has_check = run.settings.as_ref().is_some_and(|job| job.check);
    let has_failed = |end: &Outcome| end.state == RunState::Failed;
    match run.again {
        None if run.can_repeat_check() => Some(RunState::Checking),
        Some(RunState::Committing)
            if has_check && !run.outcome.as_ref().is_some_and(has_failed) =>
        {
            Some(RunState::Checking)
        }
        again => again,
    }
}

impl DaemonStore {
    /// A run by its id, which is also that of its session.
    pub fn run(&self, run: &Id) -> Result<Option<Run>> {
        find(&self.db, run)
    }

    /// The user has seen that the run ended at this moment. `false` when nothing
    /// changed: it is seen already, or it has gone on since then.
    pub fn see_run(&mut self, run: &Id, ended: Moment) -> Result<bool> {
        self.change(Safety::Soon, |db| {
            let sql = "UPDATE runs SET seen = 1 WHERE id = ? AND ended = ? AND seen = 0";
            Ok(db.execute(sql, params![run.as_str(), ended.0])? > 0)
        })
    }

    /// Where the branch will go. A second try keeps the first target.
    pub fn set_target(&mut self, session: &Id, target: &Target) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE runs SET remote = ?, base = ?, repository = ? WHERE session = ?
                AND (remote IS NULL OR base IS NULL OR repository IS NULL)";
            let (address, base) = (&target.address, &target.main_branch);
            db.execute(sql, params![address, base, target.repository, key])?;
            Ok(())
        })
    }

    /// The user stops the run while the agent works. It is saved before the agent
    /// hears it, so that no new daemon lets the agent go on.
    pub fn stop_run(&mut self, session: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            db.execute("UPDATE runs SET stopping = 1 WHERE session = ?", [key])?;
            Ok(())
        })
    }

    /// The branch is on the remote. A 2 records that Essorun created it.
    pub fn set_pushed(&mut self, session: &Id, created: bool) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let pushed = if created { 2 } else { 1 };
            let sql =
                "UPDATE runs SET pushed = CASE WHEN pushed = 3 THEN ?1 ELSE max(pushed, ?1) END
                WHERE session = ?2";
            db.execute(sql, params![pushed, key])?;
            Ok(())
        })
    }

    /// A 3 records that a branch Essorun created is gone from the remote.
    pub fn set_branch_gone(&mut self, run: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let sql = "UPDATE runs SET pushed = 3 WHERE id = ? AND pushed IN (2, 3)";
            if db.execute(sql, [run.as_str()])? == 0 {
                return Err(Error::WrongStep);
            }
            Ok(())
        })
    }

    /// How long the agent has worked so far, in milliseconds.
    pub fn set_worked(&mut self, session: &Id, worked: u64) -> Result<()> {
        let worked = i64::try_from(worked).unwrap_or(i64::MAX);
        self.change(Safety::Soon, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE runs SET worked = ? WHERE session = ?";
            db.execute(sql, params![worked, key])?;
            Ok(())
        })
    }

    /// Does the failed last step of a run again, or begins with the check when
    /// that step was the commit. Saves the current check command with the retry.
    pub fn retry_run(&mut self, run: &Id, note: &str, at: Moment) -> Result<Retried> {
        self.change(Safety::OnDisk, |db| {
            let Some(found) = find(db, run)? else {
                return Ok(Retried::NoRun);
            };
            if found.info.state == RunState::Checking && found.can_repeat_check() {
                return Ok(Retried::Busy);
            }
            let (RunState::Failed, Some(step)) = (found.info.state, step_again(&found)) else {
                return Ok(Retried::Nothing);
            };
            let Some(session) = key(db, run)? else {
                return Ok(Retried::Nothing);
            };
            if is_active(state(db, session)?) {
                return Ok(Retried::Busy);
            }
            let sql = "SELECT sessions.project_settings, projects.settings FROM sessions
                JOIN projects ON projects.name = sessions.project WHERE sessions.key = ?";
            let (saved, project): (String, String) =
                db.query_row(sql, [session], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut saved: ProjectSettings = from_json(&saved)?;
            let project: ProjectSettings = from_json(&project)?;
            if saved.check != project.check {
                saved.check = project.check;
                db.execute(
                    "UPDATE runs SET check_prompt = NULL WHERE session = ?",
                    [session],
                )?;
            }
            db.execute(
                "UPDATE sessions SET archived = 0, project_settings = ?2 WHERE key = ?1",
                params![session, to_json(&saved)?],
            )?;
            let next = Change::because(SessionState::Working, note);
            save_state(db, session, &next.with_run(RunChange::to(step)), at)?;
            super::queue::clear_empty_pause(db, session)?;
            Ok(Retried::Yes(Box::new(known(db, run)?)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A job can have thousands of runs, and every news of a job reads this list.
    #[test]
    fn the_unseen_runs_come_from_their_index_in_the_right_order() {
        let folder = tempfile::tempdir().unwrap();
        let store = DaemonStore::open(&folder.path().join("daemon.db")).unwrap();
        let sql = format!("EXPLAIN QUERY PLAN {}", list_unseen());
        let mut plan = store.db.prepare(&sql).unwrap();
        let plan = plan.query_map(params!["job", 20], |row| row.get::<_, String>(3));
        let plan: Vec<String> = plan.unwrap().map(Result::unwrap).collect();
        assert!(plan[0].contains("USING INDEX runs_to_see"), "{plan:?}");
        assert!(!plan.iter().any(|step| step.contains("B-TREE")), "{plan:?}");
    }
}
