//! The way of a message to the agent.
//!
//! ```text
//! waiting ──► sending ──► done       the agent answered
//!    │           └──────► unknown    it may have reached the agent
//!    └──► dropped                    the user does not want it any more
//! ```
//!
//! [`DaemonStore::take_message`] is the only way to get the text of a message
//! out of the database. It writes `sending` on the disk first, and it only
//! takes messages that are `waiting`. So no text can be taken twice, whatever
//! happens afterwards. The one way back to `waiting` is
//! [`DaemonStore::give_back`], for the case that the text certainly never left
//! the daemon.

use essorun_core::{
    api::{Item, Moment, RunState, SessionState},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Change, DaemonStore, Safety, from_number, history, is_active, key, known_key, runs, save_state,
    state, to_id,
};
use crate::{Error, Result};

/// A message that goes to the agent now.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Message {
    pub text: String,
    pub receipt: Receipt,
}

/// Names a message that was taken, without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    id: Id,
    session: Id,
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
    Busy,
    /// There is another message with this id, or in another session.
    IdInUse,
    NoSession,
    /// The user wanted to go on, but there is nothing to send.
    NothingWaits,
}

impl DaemonStore {
    /// Saves another message and opens an archived session again. `next` is the
    /// state of the session from now on.
    pub fn say(
        &mut self,
        session: &Id,
        id: &Id,
        text: &str,
        next: &Change,
        at: Moment,
    ) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(Said::NoSession);
            };
            if let Some((owner, old_text)) = find(db, id)? {
                return Ok(if owner == key && old_text == text {
                    Said::Again
                } else {
                    Said::IdInUse
                });
            }
            if is_active(state(db, key)?) {
                return Ok(Said::Busy);
            }
            let sql = "INSERT INTO messages (id, session, text) VALUES (?, ?, ?)";
            db.execute(sql, params![id.as_str(), key, text])?;
            db.execute("UPDATE sessions SET archived = 0 WHERE key = ?", [key])?;
            history::append(db, key, &[Item::User { text: text.into() }], at)?;
            save_state(db, key, next, at)?;
            Ok(Said::New)
        })
    }

    /// The user wants the waiting messages to be sent now. `next` is the state of
    /// the session from now on.
    ///
    /// When none waits, an interrupted run goes on all the same: with the step
    /// after the work, or with `text`, a message of our own.
    pub fn go_on(&mut self, session: &Id, next: &Change, text: &str, at: Moment) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            if is_active(state(db, key)?) {
                return Ok(Said::Busy);
            }
            let waiting = count(db, key, "waiting")? > 0;
            if !runs::go_on(db, key, waiting, text, at)? && !waiting {
                return Ok(Said::NothingWaits);
            }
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
            if count(db, key, "sending")? > 0 {
                return Ok(None);
            }
            let paused = runs::state_of(db, key)? == Some(RunState::Interrupted);
            let taken = db
                .query_row(
                    "UPDATE messages SET state = 'sending'
                     WHERE state = 'waiting' AND number =
                        (SELECT min(number) FROM messages WHERE session = ?1 AND state = 'waiting'
                         AND (NOT ?2 OR (NOT own AND id <> ?3)))
                     RETURNING id, text",
                    params![key, paused, session.as_str()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            let Some((id, text)) = taken else {
                return Ok(None);
            };
            save_state(db, key, &Change::to(SessionState::Working), at)?;
            let after =
                db.query_row("SELECT newest FROM sessions WHERE key = ?", [key], |row| {
                    row.get(0)
                })?;
            let receipt = Receipt {
                id: to_id(id)?,
                session: session.clone(),
                after,
            };
            Ok(Some(Message { text, receipt }))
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
            if matches!(
                runs::state_of(db, key)?,
                Some(RunState::Working | RunState::NeedsYou)
            ) {
                let sql = r#"UPDATE runs SET answer_start = ?2, answer_end = ?3 WHERE session = ?1
                    AND EXISTS (SELECT 1 FROM entries WHERE session = ?1 AND number > ?2
                                AND number <= ?3 AND item GLOB '{"text"*')"#;
                db.execute(sql, params![key, message.after, from_number(through)])?;
            }
            history::close_questions(db, key, at)?;
            save_state(db, key, next, at)
        })
    }

    /// The user does not want the waiting messages any more. Says how many
    /// there were.
    pub fn drop_waiting(&mut self, session: &Id, next: &Change, at: Moment) -> Result<usize> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql =
                "UPDATE messages SET state = 'dropped' WHERE session = ? AND state = 'waiting'";
            let dropped = db.execute(sql, [key])?;
            save_state(db, key, next, at)?;
            Ok(dropped)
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
        let sql = r#"SELECT NOT EXISTS (SELECT 1 FROM messages WHERE session = ?1 AND state = 'done')
            AND NOT EXISTS (SELECT 1 FROM entries WHERE session = ?1 AND (item GLOB '{"text"*'
                OR item GLOB '{"thought"*' OR item GLOB '{"tool"*' OR item GLOB '{"plan"*'
                OR item GLOB '{"question"*'))
            AND coalesce((SELECT NOT own FROM messages
                WHERE session = ?1 AND state = 'waiting' ORDER BY number LIMIT 1), 0)"#;
        Ok(self.db.query_row(sql, [key], |row| row.get(0))?)
    }

    /// Like [`Self::waiting`], but only what the user wrote.
    pub fn waiting_from_user(&self, session: &Id) -> Result<Vec<String>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(Vec::new());
        };
        let sql = "SELECT substr(text, 1, 1000) FROM messages
            WHERE session = ? AND state = 'waiting' AND NOT own ORDER BY number";
        let mut all = self.db.prepare_cached(sql)?;
        let all = all.query_map([key], |row| row.get(0))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// The beginnings of all messages that wait, in the order in which they go
    /// to the agent. They are only to name them.
    pub fn waiting(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| beginnings(&self.db, key, "waiting"))
    }

    /// What can be sent now. A chat in an interrupted run leaves its task alone.
    pub fn ready_messages(&self, session: &Id) -> Result<Vec<String>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(Vec::new());
        };
        if runs::state_of(&self.db, key)? != Some(RunState::Interrupted) {
            return beginnings(&self.db, key, "waiting");
        }
        let sql = "SELECT substr(text, 1, 1000) FROM messages
                   WHERE session = ? AND state = 'waiting' AND NOT own AND id <> ?
                   ORDER BY number";
        let mut read = self.db.prepare_cached(sql)?;
        let all = read.query_map(params![key, session.as_str()], |row| row.get(0))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    pub fn task_waits(&self, session: &Id) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ? AND state = 'waiting')";
        Ok(self
            .db
            .query_row(sql, [session.as_str()], |row| row.get(0))?)
    }
}

/// The session to which a message belongs, and its text.
fn find(db: &Connection, message: &Id) -> Result<Option<(i64, String)>> {
    let sql = "SELECT session, text FROM messages WHERE id = ?";
    let found = db.query_row(sql, [message.as_str()], |row| {
        Ok((row.get(0)?, row.get(1)?))
    });
    Ok(found.optional()?)
}

pub(super) fn beginnings(db: &Connection, key: i64, state: &str) -> Result<Vec<String>> {
    let sql = "SELECT substr(text, 1, 1000) FROM messages
        WHERE session = ? AND state = ? ORDER BY number";
    let mut all = db.prepare_cached(sql)?;
    let all = all.query_map(params![key, state], |row| row.get(0))?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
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
