//! The way of a message to the agent.
//!
//! ```text
//! waiting ──► sending ──► done       the agent answered
//!    │           └──────► unknown    it may have reached the agent
//!    └──► dropped                    the user does not want it any more
//! ```
//!
//! [`DaemonStore::take_message`] is the only way to get a message for the agent.
//! It writes `sending` first and only takes messages that are `waiting`.
//! [`DaemonStore::give_back`] puts a message back only when it certainly never
//! left the daemon. A queued message keeps its history entry if it is taken again.

use essorun_core::{
    api::{Item, Moment, QueuedFile, RunState, SessionState},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Attached, Change, DaemonStore, RunChange, Safety, attachments, from_json, from_number, history,
    is_active, key, known_key, late_answers, queue, runs, save_state, state, to_id,
};
use crate::{Error, Result};

/// A message that goes to the agent now.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Message {
    pub text: String,
    pub files: Vec<Attached>,
    pub receipt: Receipt,
}

/// Names a message that was taken, without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub id: Id,
    pub queued: bool,
    session: Id,
    /// The number of the last entry before the answer.
    after: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageEnd {
    /// The agent answered, perhaps with an error.
    Done,
    /// Nobody knows how much of it was carried out.
    Unknown,
}

/// How [`DaemonStore::say`] and [`DaemonStore::go_on`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    New,
    /// The same request came before. There is nothing to do.
    Again,
    Queued {
        paused: bool,
    },
    QueueFull,
    Busy,
    /// There is another message with this id, or in another session.
    IdInUse,
    NoSession,
    /// The user wanted to go on, but there is nothing to send.
    NothingWaits,
    NeedsAnswer,
}

impl DaemonStore {
    /// Saves another message and opens an archived session again. `next` is the
    /// state of the session from now on.
    pub fn say(
        &mut self,
        session: &Id,
        id: &Id,
        text: &str,
        files: &[Id],
        next: &Change,
        at: Moment,
    ) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(Said::NoSession);
            };
            if let Some(again) = repeated(db, key, id, text, files, false)? {
                return Ok(again);
            }
            let late = late_answers::pending(db, key)?;
            if !late && is_active(state(db, key)?) {
                return Ok(Said::Busy);
            }
            if !files.is_empty() && runs::state_of(db, key)?.is_some() {
                return Err(Error::Attachment("a job cannot have attached files".into()));
            }
            let sql = "INSERT INTO messages (id, session, text) VALUES (?, ?, ?)";
            db.execute(sql, params![id.as_str(), key, text])?;
            let files = attachments::claim(db, id, files)?;
            db.execute("UPDATE sessions SET archived = 0 WHERE key = ?", [key])?;
            let mut next = next.clone();
            if late {
                history::close_questions(db, key, at)?;
                if runs::state_of(db, key)? == Some(RunState::NeedsYou) {
                    let stopped = RunChange::because(
                        RunState::Interrupted,
                        "You sent a new message while the run waited for an answer.",
                    );
                    next = next.with_run(stopped);
                }
            }
            history::append(
                db,
                key,
                &[Item::User {
                    text: text.into(),
                    files,
                }],
                at,
            )?;
            save_state(db, key, &next, at)?;
            queue::clear_empty_pause(db, key)?;
            Ok(Said::New)
        })
    }

    /// The user wants the waiting messages to be sent now. `next` is the state of
    /// the session from now on.
    ///
    /// When there is none that could be sent, an interrupted run goes on: with the
    /// step after the work, with its task, or with `text`, a message of our own.
    /// Ordinary messages go first. They can be questions about the run.
    /// The work of a run that goes on is published before its queue can be sent.
    pub fn go_on(&mut self, session: &Id, next: &Change, text: &str, at: Moment) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            if late_answers::pending(db, key)? {
                return Ok(Said::NeedsAnswer);
            }
            if ready(db, key)?.is_empty()
                && !queue::eligible(db, key)?
                && !runs::go_on(db, key, text, at)?
            {
                return Ok(Said::NothingWaits);
            }
            queue::set_paused(db, key, false)?;
            db.execute("UPDATE sessions SET archived = 0 WHERE key = ?", [key])?;
            // A run that has just taken a later step stays in it.
            save_state(db, key, next, at)?;
            Ok(Said::New)
        })
    }

    /// Takes the oldest waiting message and marks it as `sending`. This is on
    /// the disk before the text is returned.
    pub fn take_message(&mut self, session: &Id, at: Moment) -> Result<Option<Message>> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(None);
            };
            // An agent works on one message at a time.
            if count(db, key, "sending")? > 0 || late_answers::pending(db, key)? {
                return Ok(None);
            }
            let which = which_are_ready(db, key)?;
            let sql = format!(
                "UPDATE messages SET state = 'sending' WHERE state = 'waiting' AND number =
                    (SELECT number FROM messages
                        WHERE session = ?1 AND state = 'waiting' AND ({which}) AND {QUEUE_CAN_SEND}
                        ORDER BY {SEND_ORDER} LIMIT 1)
                 RETURNING id, text, queued_at IS NOT NULL,
                    queued_at IS NOT NULL AND NOT queued_in_history"
            );
            let taken = db.query_row(&sql, [key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            });
            let taken = taken.optional()?;
            let Some((id, text, queued, needs_history)) = taken else {
                return Ok(None);
            };
            let id = to_id(id)?;
            let files = attachments::for_message(db, &id)?;
            if needs_history {
                history::append(
                    db,
                    key,
                    &[Item::User {
                        text: text.clone(),
                        files: files.iter().map(|one| one.info.clone()).collect(),
                    }],
                    at,
                )?;
                db.execute(
                    "UPDATE messages SET queued_in_history = 1 WHERE id = ?",
                    [id.as_str()],
                )?;
            }
            save_state(db, key, &Change::to(SessionState::Working), at)?;
            let sql = "SELECT newest FROM sessions WHERE key = ?";
            let after = db.query_row(sql, [key], |row| row.get(0))?;
            let receipt = Receipt {
                id,
                queued,
                session: session.clone(),
                after,
            };
            Ok(Some(Message {
                text,
                files,
                receipt,
            }))
        })
    }

    /// Only for a message that certainly never left the daemon.
    pub fn give_back(&mut self, message: &Receipt) -> Result<()> {
        self.change(Safety::OnDisk, |db| leave_sending(db, message, "waiting"))
    }

    /// The turn is over. The last entries, the end of the message and the new
    /// state of the session are saved together.
    pub fn finish(
        &mut self,
        message: &Receipt,
        end: MessageEnd,
        items: &[Item],
        next: &Change,
        at: Moment,
    ) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let word = match end {
                MessageEnd::Done => "done",
                MessageEnd::Unknown => "unknown",
            };
            leave_sending(db, message, word)?;
            let key = known_key(db, &message.session)?;
            let through = history::append(db, key, items, at)?;
            let works = [Some(RunState::Working), Some(RunState::NeedsYou)];
            if works.contains(&runs::state_of(db, key)?) {
                // An answer without words leaves the last words as they are.
                let sql = r#"UPDATE runs SET answer_after = ?2, answer_through = ?3
                    WHERE session = ?1 AND EXISTS (SELECT 1 FROM entries WHERE session = ?1
                        AND number > ?2 AND number <= ?3 AND item GLOB '{"text"*')"#;
                db.execute(sql, params![key, message.after, from_number(through)])?;
            }
            if next.state != SessionState::NeedsYou {
                history::close_questions(db, key, at)?;
            } else if end != MessageEnd::Done {
                return Err(Error::WrongStep);
            }
            save_state(db, key, next, at)
        })
    }

    /// Drops waiting messages and saves the notice. A repeated Stop can leave
    /// the queue alone and still drop ordinary waiting messages.
    pub fn drop_waiting(
        &mut self,
        session: &Id,
        next: &Change,
        at: Moment,
        keep_queue: bool,
    ) -> Result<usize> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let ready = which_are_ready(db, key)?;
            let which = if ready_ordinary(db, key)?.is_empty() {
                ALL
            } else {
                ready
            };
            let which = if keep_queue {
                format!("queued_at IS NULL AND ({which})")
            } else {
                format!("queued_at IS NOT NULL OR ({which})")
            };
            let sql = format!(
                "UPDATE messages SET state = 'dropped'
                 WHERE session = ?1 AND state = 'waiting' AND ({which})
                 RETURNING CASE WHEN queued_at IS NOT NULL AND NOT queued_in_history THEN id END"
            );
            let mut drop = db.prepare(&sql)?;
            let dropped = drop
                .query_map([key], |row| row.get::<_, Option<String>>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            for id in dropped.iter().flatten() {
                queue::remember_cancelled(db, &to_id(id.clone())?, at)?;
            }
            save_state(db, key, next, at)?;
            Ok(dropped.len())
        })
    }

    pub fn has_waiting(&self, session: &Id) -> Result<bool> {
        Ok(!self.waiting(session)?.is_empty())
    }

    /// The agent does not know the conversation of this session any more. May a new
    /// one begin? Only when the agent never said anything, so that nothing is
    /// lost, and when the next message is from the user: our own ones speak about
    /// a task that a new conversation does not know.
    pub fn may_begin_again(&self, session: &Id) -> Result<bool> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(false);
        };
        let which = which_are_ready(&self.db, key)?;
        let sql = r#"SELECT NOT EXISTS (SELECT 1 FROM messages WHERE session = ?1 AND state = 'done')
            AND NOT EXISTS (SELECT 1 FROM entries WHERE session = ?1 AND (item GLOB '{"text"*'
                OR item GLOB '{"thought"*' OR item GLOB '{"tool"*' OR item GLOB '{"plan"*'
                OR item GLOB '{"question"*'))
            AND coalesce((SELECT NOT own FROM messages
                WHERE session = ?1 AND state = 'waiting' AND"#;
        let sql =
            format!("{sql} ({which}) AND {QUEUE_CAN_SEND} ORDER BY {SEND_ORDER} LIMIT 1), 0)");
        Ok(self.db.query_row(&sql, [key], |row| row.get(0))?)
    }

    /// The beginnings of all messages that wait, in the order in which they go
    /// to the agent. They are only to name them.
    pub fn waiting(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| waiting(&self.db, key, ALL))
    }

    pub fn ordinary_waiting(&self, session: &Id) -> Result<Vec<String>> {
        key(&self.db, session)?.map_or(Ok(Vec::new()), |key| {
            waiting(&self.db, key, "queued_at IS NULL")
        })
    }

    /// The ordinary messages written by the user, for the existing recovery notices.
    pub fn waiting_from_user(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| from_user_waits(&self.db, key))
    }

    /// The user messages to name when Cancel drops them.
    pub fn droppable_from_user(&self, session: &Id) -> Result<Vec<String>> {
        key(&self.db, session)?.map_or(Ok(Vec::new()), |key| waiting(&self.db, key, FROM_USER))
    }

    pub fn ready_normal_messages(&self, session: &Id) -> Result<Vec<String>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(Vec::new());
        };
        ready_ordinary(&self.db, key)
    }

    /// The same, but only what goes to the agent now.
    pub fn ready_messages(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| ready(&self.db, key))
    }

    /// The agent did not get the first message of the session yet. In a run, this is
    /// the task.
    pub fn task_waits(&self, session: &Id) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ? AND state = 'waiting')";
        let waits = self.db.query_row(sql, [session.as_str()], |row| row.get(0));
        Ok(waits?)
    }
}

/// Ordinary messages and Essorun's own retries go first. A normal Say
/// cannot unpause the queue, so it only starts the ordinary-message path.
const QUEUE_CAN_SEND: &str = "(queued_at IS NULL OR NOT
    (SELECT queue_paused FROM sessions WHERE key = ?1))";
const SEND_ORDER: &str = "queued_at IS NOT NULL, number";

/// These say which waiting messages count, for the session `?1`.
const ALL: &str = "TRUE";
/// The task of a run has the id of its session.
const FROM_USER: &str = "NOT own AND NOT (id = (SELECT id FROM sessions WHERE key = ?1) \
     AND EXISTS (SELECT 1 FROM runs WHERE session = ?1))";
// own = 2 is a retry Essorun wrote for a late answer, including in a talk.
const FOR_TALK: &str = "queued_at IS NULL AND (own = 2 OR
    (NOT own AND id <> (SELECT id FROM sessions WHERE key = ?1)))";
pub(super) const OF_THE_RUN: &str =
    "queued_at IS NULL AND (own OR id = (SELECT id FROM sessions WHERE key = ?1))";

/// A run sends its own messages while it works. While it waits for Continue, it
/// can send ordinary talk. Queued talk waits until the run ends.
fn which_are_ready(db: &Connection, key: i64) -> Result<&'static str> {
    Ok(match runs::state_of(db, key)? {
        Some(RunState::Interrupted) => FOR_TALK,
        Some(run) if !run.is_over() => OF_THE_RUN,
        _ => ALL,
    })
}

pub(super) fn from_user_waits(db: &Connection, key: i64) -> Result<Vec<String>> {
    descriptions(
        db,
        key,
        "waiting",
        &format!("queued_at IS NULL AND ({FROM_USER})"),
    )
}

pub(super) fn ready(db: &Connection, key: i64) -> Result<Vec<String>> {
    descriptions(
        db,
        key,
        "waiting",
        &format!("({}) AND {QUEUE_CAN_SEND}", which_are_ready(db, key)?),
    )
}

pub(super) fn ready_ordinary(db: &Connection, key: i64) -> Result<Vec<String>> {
    descriptions(
        db,
        key,
        "waiting",
        &format!("queued_at IS NULL AND ({})", which_are_ready(db, key)?),
    )
}

fn waiting(db: &Connection, key: i64, which: &'static str) -> Result<Vec<String>> {
    descriptions(db, key, "waiting", which)
}

/// The first accepted Say decides whether this id belongs to the queue.
pub(super) fn repeated(
    db: &Connection,
    key: i64,
    id: &Id,
    text: &str,
    files: &[Id],
    opted_in: bool,
) -> Result<Option<Said>> {
    let sql = "SELECT session, text, queued_at IS NOT NULL AND state = 'waiting',
               removed_at IS NOT NULL, removed_files FROM messages WHERE id = ?";
    let row = db
        .query_row(sql, [id.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, bool>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .optional()?;
    let Some((owner, old_text, queued, removed, removed_files)) = row else {
        return Ok(None);
    };
    if owner != key || (!(removed && removed_files.is_none()) && old_text != text) {
        return Ok(Some(Said::IdInUse));
    }
    let same_files = match removed_files {
        Some(saved) => from_json::<Vec<QueuedFile>>(&saved)?
            .iter()
            .map(|one| &one.id)
            .eq(files),
        None if removed => true, // The retained id is all that remains after expiry.
        None => attachments::for_message(db, id)?
            .iter()
            .map(|one| &one.id)
            .eq(files),
    };
    Ok(Some(if !same_files {
        Said::IdInUse
    } else if queued && opted_in {
        Said::Queued {
            paused: queue::paused(db, key)?,
        }
    } else {
        Said::Again
    }))
}

pub(super) fn beginnings(db: &Connection, key: i64, state: &str) -> Result<Vec<String>> {
    descriptions(db, key, state, ALL)
}

fn descriptions(db: &Connection, key: i64, state: &str, which: &str) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT id, substr(text, 1, 1000) FROM messages
         WHERE session = ?1 AND state = ?2 AND {which} ORDER BY {SEND_ORDER}"
    );
    let mut all = db.prepare_cached(&sql)?;
    let rows = all.query_map(params![key, state], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|row| {
        let (id, text) = row?;
        if !text.trim().is_empty() {
            return Ok(text);
        }
        let names = attachments::for_message(db, &to_id(id)?)?
            .into_iter()
            .map(|file| file.info.name)
            .collect::<Vec<_>>();
        Ok(if names.is_empty() {
            text
        } else {
            names.join(", ")
        })
    })
    .collect()
}

pub(super) fn count(db: &Connection, key: i64, state: &str) -> Result<i64> {
    let sql = "SELECT count(*) FROM messages WHERE session = ? AND state = ?";
    let mut count = db.prepare_cached(sql)?;
    Ok(count.query_row(params![key, state], |row| row.get(0))?)
}

fn leave_sending(db: &Connection, message: &Receipt, next: &str) -> Result<()> {
    let sql = "UPDATE messages SET state = ? WHERE id = ? AND state = 'sending'";
    match db.execute(sql, params![next, message.id.as_str()])? {
        1 => Ok(()),
        _ => Err(Error::WrongStep),
    }
}
