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
    Attached, Change, DaemonStore, RunChange, Safety, attachments, from_number, history, is_active,
    key, known_key, late_answers, runs, save_state, state, to_id,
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
            if let Some((owner, old_text)) = find(db, id)? {
                let old_files = attachments::for_message(db, id)?;
                return Ok(
                    if owner == key
                        && old_text == text
                        && old_files.iter().map(|one| &one.id).eq(files)
                    {
                        Said::Again
                    } else {
                        Said::IdInUse
                    },
                );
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
            Ok(Said::New)
        })
    }

    /// The user wants the waiting messages to be sent now. `next` is the state of
    /// the session from now on.
    ///
    /// When there is none that could be sent, an interrupted run goes on: with the
    /// step after the work, with its task, or with `text`, a message of our own.
    /// What the user wrote goes first and alone. It can be a question about this
    /// run, and the work of a run that goes on is published.
    pub fn go_on(&mut self, session: &Id, next: &Change, text: &str, at: Moment) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            if late_answers::pending(db, key)? {
                return Ok(Said::NeedsAnswer);
            }
            if ready(db, key)?.is_empty() && !runs::go_on(db, key, text, at)? {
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
            if count(db, key, "sending")? > 0 || late_answers::pending(db, key)? {
                return Ok(None);
            }
            let which = which_are_ready(db, key)?;
            let sql = format!(
                "UPDATE messages SET state = 'sending' WHERE state = 'waiting' AND number =
                    (SELECT min(number) FROM messages
                        WHERE session = ?1 AND state = 'waiting' AND {which})
                 RETURNING id, text"
            );
            let taken = db.query_row(&sql, [key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            });
            let taken = taken.optional()?;
            let Some((id, text)) = taken else {
                return Ok(None);
            };
            save_state(db, key, &Change::to(SessionState::Working), at)?;
            let sql = "SELECT newest FROM sessions WHERE key = ?";
            let after = db.query_row(sql, [key], |row| row.get(0))?;
            let id = to_id(id)?;
            let files = attachments::for_message(db, &id)?;
            let receipt = Receipt {
                id,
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

    /// The user does not want the waiting messages any more: those that could be
    /// sent now, or else all. Says how many there were.
    pub fn drop_waiting(&mut self, session: &Id, next: &Change, at: Moment) -> Result<usize> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let which = match ready(db, key)?.is_empty() {
                true => ALL,
                false => which_are_ready(db, key)?,
            };
            let sql = format!(
                "UPDATE messages SET state = 'dropped'
                 WHERE session = ?1 AND state = 'waiting' AND {which}"
            );
            let dropped = db.execute(&sql, [key])?;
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
        let which = which_are_ready(&self.db, key)?;
        let sql = r#"SELECT NOT EXISTS (SELECT 1 FROM messages WHERE session = ?1 AND state = 'done')
            AND NOT EXISTS (SELECT 1 FROM entries WHERE session = ?1 AND (item GLOB '{"text"*'
                OR item GLOB '{"thought"*' OR item GLOB '{"tool"*' OR item GLOB '{"plan"*'
                OR item GLOB '{"question"*'))
            AND coalesce((SELECT NOT own FROM messages
                WHERE session = ?1 AND state = 'waiting' AND"#;
        let sql = format!("{sql} {which} ORDER BY number LIMIT 1), 0)");
        Ok(self.db.query_row(&sql, [key], |row| row.get(0))?)
    }

    /// The beginnings of all messages that wait, in the order in which they go
    /// to the agent. They are only to name them.
    pub fn waiting(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| waiting(&self.db, key, ALL))
    }

    /// The same, but only what the user wrote, and not the task of a run.
    pub fn waiting_from_user(&self, session: &Id) -> Result<Vec<String>> {
        let key = key(&self.db, session)?;
        key.map_or(Ok(Vec::new()), |key| from_user_waits(&self.db, key))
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

/// These say which waiting messages count, for the session `?1`.
const ALL: &str = "TRUE";
/// The task of a run has the id of its session.
const FROM_USER: &str = "NOT own AND NOT (id = (SELECT id FROM sessions WHERE key = ?1) \
     AND EXISTS (SELECT 1 FROM runs WHERE session = ?1))";
// own = 2 is a retry Essorun wrote for a late answer, including in a talk.
const FOR_TALK: &str = "(own = 2 OR (NOT own AND id <> (SELECT id FROM sessions WHERE key = ?1)))";
const OF_THE_RUN: &str = "(own OR id = (SELECT id FROM sessions WHERE key = ?1))";

/// A talk and the work of a run never mix, because the work is published. What the
/// user wrote waits as long as the run works. While the run waits for the user, it is
/// the other way round, and the task waits.
fn which_are_ready(db: &Connection, key: i64) -> Result<&'static str> {
    Ok(match runs::state_of(db, key)? {
        Some(RunState::Interrupted) => FOR_TALK,
        Some(run) if !run.is_over() => OF_THE_RUN,
        _ => ALL,
    })
}

pub(super) fn from_user_waits(db: &Connection, key: i64) -> Result<Vec<String>> {
    waiting(db, key, FROM_USER)
}

pub(super) fn ready(db: &Connection, key: i64) -> Result<Vec<String>> {
    waiting(db, key, which_are_ready(db, key)?)
}

fn waiting(db: &Connection, key: i64, which: &'static str) -> Result<Vec<String>> {
    descriptions(db, key, "waiting", which)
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
    descriptions(db, key, state, ALL)
}

fn descriptions(
    db: &Connection,
    key: i64,
    state: &str,
    which: &'static str,
) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT id, substr(text, 1, 1000) FROM messages
         WHERE session = ?1 AND state = ?2 AND {which} ORDER BY number"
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
