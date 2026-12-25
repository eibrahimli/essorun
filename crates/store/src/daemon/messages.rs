//! The way of a message to the agent.
//!
//! ```text
//! waiting ──► sending ──► done       the agent answered
//!    │           └──────► unknown    it may have reached the agent
//!    └──► dropped                    the user stopped it before it was sent
//! ```
//!
//! [`DaemonStore::take_message`] is the only way to get the text of a message
//! out of the database. It writes `sending` on the disk first, and it only
//! takes messages that are `waiting`. So no text can be taken twice, whatever
//! happens afterwards. The one way back to `waiting` is
//! [`DaemonStore::give_back`], for the case that the text certainly never left
//! the daemon.

use essorun_core::{
    api::{Item, Moment, SessionState},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Change, DaemonStore, Safety, history, is_active, key, known_key, save_state, state, to_id,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageEnd {
    /// The agent answered, perhaps with an error.
    Done,
    /// Nobody knows how much of it was carried out.
    Unknown,
}

/// How [`DaemonStore::say`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    New,
    /// The same request came before. There is nothing to do.
    Again,
    Busy,
    /// Another session has a message with this id.
    IdInUse,
    NoSession,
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
            if let Some(owner) = owner(db, id)? {
                return Ok(if owner == key {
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

    /// True when the same request came before.
    pub fn was_said(&self, session: &Id, id: &Id) -> Result<bool> {
        let key = key(&self.db, session)?;
        Ok(key.is_some() && owner(&self.db, id)? == key)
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
            let taken = db
                .query_row(
                    "UPDATE messages SET state = 'sending'
                     WHERE state = 'waiting' AND number =
                        (SELECT min(number) FROM messages WHERE session = ? AND state = 'waiting')
                     RETURNING id, text",
                    [key],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?;
            let Some((id, text)) = taken else {
                return Ok(None);
            };
            save_state(db, key, &Change::to(SessionState::Working), at)?;
            let receipt = Receipt {
                id: to_id(id)?,
                session: session.clone(),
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
            history::append(db, key, items, at)?;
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
        let key = key(&self.db, session)?;
        Ok(key.map_or(Ok(0), |key| count(&self.db, key, "waiting"))? > 0)
    }
}

/// The session to which a message belongs.
fn owner(db: &Connection, message: &Id) -> Result<Option<i64>> {
    let sql = "SELECT session FROM messages WHERE id = ?";
    let found = db.query_row(sql, [message.as_str()], |row| row.get(0));
    Ok(found.optional()?)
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
