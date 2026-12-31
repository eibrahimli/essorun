//! What is put right when the daemon starts. It cannot know how the last one
//! ended: it may have been stopped, killed, or lost its power.
//!
//! # A normal session
//!
//! A message that was being sent becomes `unknown`, and the user decides. An
//! ordinary message that still waits is sent now. Each queue with waiting
//! messages is paused.
//!
//! # A run of a job
//!
//! Nobody may be there at night, so more happens by itself. But the message of
//! the job is never sent a second time either:
//!
//! | On the disk | What the new daemon does |
//! | --- | --- |
//! | the task still waits | The agent never got it. The run begins again, or is skipped when it would be more than 10 minutes late. A session with messages from the user is kept |
//! | a message was being sent, also when a question was open | It becomes `unknown`. The agent gets a new message in the same conversation, which asks it to look at what is done and to finish |
//! | the same with a message that the user wrote | It becomes `unknown`, and the user decides |
//! | a later ordinary message still waits | It follows the usual recovery rules |
//! | checking, committing or pushing | The step is done again. Committing and pushing look first whether it was already done |
//!
//! After three starts in a row without any progress, the run waits for the user:
//! perhaps the run itself is what kills the daemon.

use essorun_core::{
    api::{Item, Moment, RunState, SessionState},
    id::Id,
    schedule::LATEST,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Change, DaemonStore, RunChange, Safety, from_word,
    history::{append, close_questions},
    is_active,
    messages::{beginnings, from_user_waits, ready_ordinary},
    queue, runs, save_state, to_id,
};
use crate::Result;

/// What the new daemon has to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    /// These have a message that never reached the agent, or a run that goes on.
    pub resume: Vec<Id>,
    /// Runs that wait for a retry or must reopen work before they show that they wait.
    pub reopen_work: Vec<Id>,
    /// These were being deleted, or belong to a run that is skipped now.
    pub delete: Vec<Id>,
}

/// Writes the text for the user from the beginning of the message that is unknown
/// now, and from the beginnings of those that the user can send now. The id is
/// there when a run waits until the user goes on with it.
pub type Reason<'a> = &'a dyn Fn(&str, &[String], Option<&Id>) -> String;

const RESUMED: &str = "Essorun has started again. Your message had not reached the agent yet, so \
    it goes on by itself.";

const RUN_BEGINS: &str = "Essorun has started again. The agent had not got the task yet, so the \
    run begins now.";

const RUN_GOES_ON: &str = "Essorun has started again, and the run goes on.";

/// For the agent.
const FINISH: &str = "Essorun was restarted while you worked. Look at what is already done, and \
    then finish the task. Do not repeat what is done.";

const TOO_LATE: &str = "Essorun or this machine stopped before the agent got the task. When it \
    ran again, the run was more than 10 minutes late.";

const TOO_OFTEN: &str = "Essorun or this machine stopped four times in a row during this run, so \
    it does not go on by itself.";

/// The same for the history, with the command that helps.
fn stopped_too_often(command: &str, id: &Id) -> String {
    format!(
        "{TOO_OFTEN} Run essorun {command} {} to go on with it.",
        id.short()
    )
}

/// So many times in a row a run goes on by itself.
const MOST_RESTARTS: u32 = 3;

/// A run that is not over.
struct Busy {
    state: RunState,
    /// When it should have started, or when the user started it.
    since: Moment,
    restarts: u32,
    /// The user went on with it by hand.
    wanted: bool,
    /// The user stopped it just before that.
    stopping: bool,
}

fn busy_run(db: &Connection, session: i64) -> Result<Option<Busy>> {
    let sql = "SELECT state, coalesce(planned, created), restarts, wanted, stopping FROM runs
        WHERE session = ? AND ended IS NULL";
    let found = db.query_row(sql, [session], |row| {
        let state: String = row.get(0)?;
        Ok((state, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
    });
    let Some((state, since, restarts, wanted, stopping)) = found.optional()? else {
        return Ok(None);
    };
    Ok(Some(Busy {
        state: runs::from_word(&state)?,
        since: Moment(since),
        restarts,
        wanted,
        stopping,
    }))
}

/// Nobody knows whether the agent got the message that was being sent. Returns
/// its beginning.
fn forget_sending(db: &Connection, key: i64) -> Result<Option<String>> {
    let sending = beginnings(db, key, "sending")?.into_iter().next();
    if sending.is_some() {
        let sql = "UPDATE messages SET state = 'unknown' WHERE session = ? AND state = 'sending'";
        db.execute(sql, [key])?;
    }
    Ok(sending)
}

impl DaemonStore {
    /// What waits behind an unknown message still waits, but only the user may
    /// send it now, because it was written before anybody knew this. Running it a
    /// second time changes nothing in a normal session.
    pub fn recover(&mut self, at: Moment, reason: Reason<'_>) -> Result<Recovery> {
        self.change(Safety::OnDisk, |db| {
            let mut recovery = Recovery::default();
            let sql = "SELECT key, id, state, deleting FROM sessions ORDER BY key";
            let mut all = db.prepare(sql)?;
            let mut rows = all.query([])?;
            while let Some(row) = rows.next()? {
                let key: i64 = row.get(0)?;
                let id = to_id(row.get(1)?)?;
                let state = from_word(&row.get::<_, String>(2)?)?;
                if row.get::<_, i64>(3)? != 0 {
                    recovery.delete.push(id);
                    continue;
                }
                if super::late_answers::pending(db, key)? {
                    continue;
                }
                close_questions(db, key, at)?;
                if let Some(run) = busy_run(db, key)? {
                    match recover_run(db, key, &id, &run, reason, at)? {
                        Next::GoOn => recovery.resume.push(id),
                        Next::Remove => recovery.delete.push(id),
                        Next::Reopen => recovery.reopen_work.push(id),
                        Next::Wait => {}
                    }
                } else if let Some(unknown) = forget_sending(db, key)? {
                    let run = runs::waits_for_user(db, key)?.then_some(&id);
                    let text = reason(&unknown, &ready_ordinary(db, key)?, run);
                    let next = Change::because(SessionState::Interrupted, text);
                    save_state(db, key, &next, at)?;
                } else if is_active(state) {
                    if ready_ordinary(db, key)?.is_empty() {
                        save_state(db, key, &Change::to(SessionState::Ready), at)?;
                    } else {
                        let text = RESUMED.into();
                        append(db, key, &[Item::Notice { text }], at)?;
                        recovery.resume.push(id);
                    }
                }
            }
            let sql = "SELECT sessions.id FROM runs JOIN sessions ON sessions.key = runs.session
                WHERE runs.ended IS NOT NULL AND runs.again IN ('checking', 'committing')
                AND sessions.deleting = 0";
            let mut paused = db.prepare(sql)?;
            let mut paused = paused.query([])?;
            while let Some(row) = paused.next()? {
                recovery.reopen_work.push(to_id(row.get(0)?)?);
            }
            queue::recover_pauses(db)?;
            Ok(recovery)
        })
    }

    /// The workspace picture is ready. A run that died repeatedly can now wait for the user.
    pub fn finish_reopening(&mut self, id: &Id, items: &[Item], at: Moment) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = super::known_key(db, id)?;
            append(db, key, items, at)?;
            if let Some(run) = busy_run(db, key)?
                && run.restarts >= MOST_RESTARTS
                && matches!(run.state, RunState::Checking | RunState::Committing)
            {
                stop_at_step(db, key, id, run.state, run.stopping, at)?;
            }
            Ok(())
        })
    }
}

enum Next {
    GoOn,
    /// Reopen work before the run waits.
    Reopen,
    /// The user has to look at it.
    Wait,
    /// It never began, so nothing in its session is worth keeping.
    Remove,
}

fn recover_run(
    db: &Connection,
    key: i64,
    id: &Id,
    run: &Busy,
    reason: Reason<'_>,
    at: Moment,
) -> Result<Next> {
    if run.state == RunState::Checking
        && runs::find(db, id)?.is_some_and(|run| run.can_repeat_check())
    {
        // The check may have run already. Another attempt needs a new request.
        let short = "Essorun restarted during the repeated check.";
        let text = format!("{short} Run essorun job retry {} to try again.", id.short());
        let next = Change::because(SessionState::Failed, text)
            .with_run(RunChange::because(RunState::Failed, short));
        save_state(db, key, &next, at)?;
        return Ok(Next::Wait);
    }
    let too_often = run.restarts >= MOST_RESTARTS;
    let note = |text: &str| append(db, key, &[Item::Notice { text: text.into() }], at);
    let next = if matches!(
        run.state,
        RunState::Checking | RunState::Committing | RunState::Pushing
    ) {
        if run.stopping || too_often {
            if run.state != RunState::Pushing && !run.stopping {
                return Ok(Next::Reopen);
            }
            stop_at_step(db, key, id, run.state, run.stopping, at)?;
            return Ok(Next::Wait);
        }
        note(RUN_GOES_ON)?;
        Next::GoOn
    } else if let Some(unknown) = forget_sending(db, key)? {
        if run.stopping || too_often {
            let text = if too_often {
                stopped_too_often("continue", id)
            } else {
                reason(&unknown, &from_user_waits(db, key)?, Some(id))
            };
            interrupt(db, key, text, at)?;
            return Ok(Next::Wait);
        }
        let mut step = RunChange::to(RunState::Working);
        step.message = Some(runs::with_check(db, key, FINISH)?);
        let next = Change::because(SessionState::Working, RUN_GOES_ON);
        save_state(db, key, &next.with_run(step), at)?;
        Next::GoOn
    } else if run.stopping || too_often {
        let text = if run.stopping {
            format!(
                "The run was stopped. Run essorun continue {} to go on with it.",
                id.short()
            )
        } else {
            stopped_too_often("continue", id)
        };
        interrupt(db, key, text, at)?;
        return Ok(Next::Wait);
    } else if has_begun(db, key)? {
        note(RUN_GOES_ON)?;
        Next::GoOn
    } else if !run.wanted && is_too_late(run.since, at) {
        return skip(db, key, id, at);
    } else {
        note(RUN_BEGINS)?;
        Next::GoOn
    };
    // After the steps above, because each of them begins to count again.
    let sql = "UPDATE runs SET restarts = ? WHERE session = ?";
    db.execute(sql, params![run.restarts + 1, key])?;
    Ok(next)
}

fn is_too_late(since: Moment, now: Moment) -> bool {
    now > since && u128::from(now.0.abs_diff(since.0)) > LATEST.as_millis()
}

/// The agent got a message of this session, or perhaps got one.
fn has_begun(db: &Connection, key: i64) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM messages
        WHERE session = ? AND state IN ('sending', 'done', 'unknown'))";
    Ok(db.query_row(sql, [key], |row| row.get(0))?)
}

fn interrupt(db: &Connection, key: i64, text: String, at: Moment) -> Result<()> {
    let step = RunChange::because(RunState::Interrupted, STOPPED);
    let next = Change::because(SessionState::Interrupted, text);
    save_state(db, key, &next.with_run(step), at)
}

/// The text in the list of runs. It holds nothing from the session.
const STOPPED: &str = "Essorun or this machine stopped in the middle. The run waits for you.";

fn stop_at_step(
    db: &Connection,
    key: i64,
    id: &Id,
    state: RunState,
    stopping: bool,
    at: Moment,
) -> Result<()> {
    // After the work, there is no conversation that could go on.
    let (end, session, command) = match state {
        RunState::Checking => (RunState::Interrupted, SessionState::Interrupted, "continue"),
        _ => (RunState::Failed, SessionState::Failed, "job retry"),
    };
    let (short, text) = if stopping {
        let short = "The run was stopped.";
        let more = if state == RunState::Pushing {
            " Its branch or pull request may already be on the remote."
        } else {
            ""
        };
        (
            short,
            format!(
                "{short}{more} Run essorun {command} {} to go on with it.",
                id.short()
            ),
        )
    } else {
        (TOO_OFTEN, stopped_too_often(command, id))
    };
    let mut step = RunChange::because(end, short);
    step.again = Some(state);
    let next = Change::because(session, text);
    save_state(db, key, &next.with_run(step), at)
}

/// Keep the session if it has received messages of the user.
fn skip(db: &Connection, key: i64, id: &Id, at: Moment) -> Result<Next> {
    let step = RunChange::because(RunState::Skipped, TOO_LATE);
    let has_messages = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE session = ?1 AND id <> ?2 AND NOT own)",
        params![key, id.as_str()],
        |row| row.get::<_, bool>(0),
    )?;
    if has_messages {
        db.execute(
            "UPDATE messages SET state = 'dropped' WHERE id = ? AND state = 'waiting'",
            [id.as_str()],
        )?;
        let next = Change::because(
            SessionState::Ready,
            format!("The run was skipped. {TOO_LATE}"),
        )
        .with_run(step);
        save_state(db, key, &next, at)?;
        return Ok(Next::Wait);
    }
    runs::change(db, key, &step, at)?;
    let sql = "UPDATE runs SET session = NULL, settings = NULL WHERE session = ?";
    db.execute(sql, [key])?;
    db.execute("UPDATE sessions SET deleting = 2 WHERE key = ?", [key])?;
    Ok(Next::Remove)
}
