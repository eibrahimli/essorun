//! What the daemon keeps on its machine.
//!
//! The functions follow the life of a session:
//!
//! - `projects`: the folders and commands that the user set.
//! - `sessions`: making, listing, archiving and deleting sessions.
//! - `messages`: the way of a message to the agent. This is where a message is
//!   protected from being sent twice.
//! - `history`: the entries that a user sees, and the open questions.
//! - `recovery`: what is put right when the daemon starts.
//! - `programs`: which programs a daemon must end when the last one could not.
//!
//! Every function needs only a moment, but it waits for the disk, so call it
//! from a thread that may wait.

mod history;
mod messages;
mod programs;
mod projects;
mod recovery;
mod sessions;

use std::path::Path;

use essorun_core::{
    api::{Moment, SessionState},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    Error, Result,
    file::{self, Safety},
};

pub use messages::{Message, MessageEnd, Receipt, Said};
pub use programs::Program;
pub use projects::Removed;
pub use recovery::{Recovery, STOPPED};
pub use sessions::{Details, Planned, Started};

/// Each step leads to the next version. A step that was once released is never
/// changed.
const STEPS: [&str; 1] = [include_str!("tables-1.sql")];

/// The new state of a session, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub state: SessionState,
    /// For the user. It is shown in the history.
    pub reason: Option<String>,
}

impl Change {
    pub fn to(state: SessionState) -> Self {
        Self {
            state,
            reason: None,
        }
    }

    pub fn because(state: SessionState, reason: impl Into<String>) -> Self {
        Self {
            state,
            reason: Some(reason.into()),
        }
    }
}

pub struct DaemonStore {
    db: Connection,
}

impl DaemonStore {
    pub fn open(file: &Path) -> Result<Self> {
        let db = file::open(file, &STEPS)?;
        Ok(Self { db })
    }

    /// A second connection, so that reading a long history never waits for the
    /// disk. Changes are refused.
    pub fn open_to_read(file: &Path) -> Result<Self> {
        let db = file::open_to_read(file)?;
        Ok(Self { db })
    }

    /// Lets a test see what happens when the disk is full.
    #[doc(hidden)]
    #[cfg(debug_assertions)]
    pub fn limit_size(&mut self, pages: u32) -> Result<()> {
        // SQLite answers with the new limit.
        self.db
            .pragma_update_and_check(None, "max_page_count", pages, |_| Ok(()))?;
        Ok(())
    }

    fn change<T>(
        &mut self,
        safety: Safety,
        work: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        file::change(&mut self.db, safety, work)
    }
}

/// The short number of a session inside the database. Deleted sessions and
/// those that are being deleted have none.
fn key(db: &Connection, session: &Id) -> Result<Option<i64>> {
    let sql = "SELECT key FROM sessions WHERE id = ? AND NOT deleting";
    let mut find = db.prepare_cached(sql)?;
    let found = find.query_row([session.as_str()], |row| row.get(0));
    Ok(found.optional()?)
}

fn known_key(db: &Connection, session: &Id) -> Result<i64> {
    key(db, session)?.ok_or(Error::WrongStep)
}

fn state(db: &Connection, key: i64) -> Result<SessionState> {
    let sql = "SELECT state FROM sessions WHERE key = ?";
    let text: String = db.prepare_cached(sql)?.query_row([key], |row| row.get(0))?;
    from_word(&text)
}

/// True while something happens in the session or will happen by itself.
fn is_active(state: SessionState) -> bool {
    match state {
        SessionState::Preparing
        | SessionState::Waiting
        | SessionState::Working
        | SessionState::NeedsYou => true,
        SessionState::Ready | SessionState::Interrupted | SessionState::Failed => false,
    }
}

/// Saves the state. An entry in the history is made only when it is new.
fn save_state(db: &Connection, key: i64, change: &Change, at: Moment) -> Result<()> {
    if state(db, key)? == change.state && change.reason.is_none() {
        return Ok(());
    }
    let word = to_word(change.state)?;
    let sql = "UPDATE sessions SET state = ? WHERE key = ?";
    db.prepare_cached(sql)?.execute(params![word, key])?;
    let item = essorun_core::api::Item::State {
        state: change.state,
        reason: change.reason.clone(),
    };
    history::append(db, key, std::slice::from_ref(&item), at)?;
    Ok(())
}

fn to_json(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::Unreadable)
}

fn from_json<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|_| Error::Unreadable)
}

/// The same word that is used on the line to the devices.
fn to_word(state: SessionState) -> Result<String> {
    match serde_json::to_value(state) {
        Ok(serde_json::Value::String(word)) => Ok(word),
        _ => Err(Error::Unreadable),
    }
}

fn from_word(word: &str) -> Result<SessionState> {
    serde_json::from_value(word.into()).map_err(|_| Error::Unreadable)
}

fn to_id(text: String) -> Result<Id> {
    Id::try_from(text).map_err(|_| Error::Unreadable)
}

/// SQLite knows only numbers with a sign.
fn to_number(number: i64) -> u64 {
    u64::try_from(number).unwrap_or(0)
}

fn from_number(number: u64) -> i64 {
    i64::try_from(number).unwrap_or(i64::MAX)
}
