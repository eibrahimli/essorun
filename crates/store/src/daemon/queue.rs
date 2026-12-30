use essorun_core::{
    api::{Item, Moment, QueueInfo, QueuedFile, QueuedMessage, RunState, TakenBack},
    id::Id,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Change, DaemonStore, Safety, Said, attachments, from_json, history, is_active, key, known_key,
    messages, runs, save_state, state, to_id, to_json, to_number,
};
use crate::{Error, Result};

#[derive(Debug, PartialEq, Eq)]
pub enum TakeBack {
    Taken(TakenBack),
    Gone,
    Sending,
    IdInUse,
}

impl DaemonStore {
    pub fn expire_removed_messages(&mut self, now: Moment) -> Result<()> {
        let before = now.0.saturating_sub(86_400_000);
        let expired =
            "SELECT id FROM messages WHERE removed_at <= ?1 AND removed_files IS NOT NULL";
        let exists = format!("SELECT EXISTS ({expired})");
        if !self
            .db
            .query_row(&exists, [before], |row| row.get::<_, bool>(0))?
        {
            return Ok(());
        }
        self.change(Safety::OnDisk, |db| {
            let discard = format!(
                "UPDATE attachments SET discarded = 1, kind = NULL
                                   WHERE message IN ({expired})"
            );
            db.execute(&discard, [before])?;
            let clear = format!(
                "UPDATE messages SET text = '', removed_files = NULL
                                 WHERE id IN ({expired})"
            );
            db.execute(&clear, [before])?;
            Ok(())
        })?;
        self.text_left = true;
        Ok(())
    }

    pub fn queue_is_ready(&self, session: &Id) -> Result<bool> {
        key(&self.db, session)?.map_or(Ok(false), |key| ready(&self.db, key))
    }

    /// Saves an opted-in message. A busy session leaves waking the queue to the
    /// turn or run that is already in progress.
    pub fn enqueue(
        &mut self,
        session: &Id,
        id: &Id,
        text: &str,
        files: &[Id],
        next: Option<&Change>,
        at: Moment,
    ) -> Result<Said> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(Said::NoSession);
            };
            if let Some(again) = messages::repeated(db, key, id, text, files, true)? {
                return Ok(again);
            }
            let run = runs::state_of(db, key)?;
            if run.is_some() && !files.is_empty() {
                return Err(Error::Attachment("a job cannot have attached files".into()));
            }
            let waiting: u32 = db.query_row(
                "SELECT count(*) FROM messages
                 WHERE session = ? AND queued_at IS NOT NULL AND state = 'waiting'",
                [key],
                |row| row.get(0),
            )?;
            if waiting >= 50 {
                return Ok(Said::QueueFull);
            }
            db.execute(
                "INSERT INTO messages (id, session, text, queued_at) VALUES (?, ?, ?, ?)",
                params![id.as_str(), key, text, at.0],
            )?;
            attachments::claim(db, id, files)?;
            let paused = paused(db, key)?;
            if let Some(next) = next
                && !paused
                && !is_active(state(db, key)?)
                && run_allows_queue(run)
            {
                db.execute("UPDATE sessions SET archived = 0 WHERE key = ?", [key])?;
                save_state(db, key, next, at)?;
                return Ok(Said::New);
            }
            Ok(Said::Queued { paused })
        })
    }

    pub fn queue(&self, session: &Id, after: Option<&Id>) -> Result<Option<QueueInfo>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(None);
        };
        let mut query = self.db.prepare_cached(
            "SELECT id, text, queued_at FROM messages
             WHERE session = ?1 AND queued_at IS NOT NULL AND state = 'waiting'
             AND number > coalesce((SELECT number FROM messages WHERE session = ?1 AND id = ?2), 0)
             ORDER BY number",
        )?;
        let rows = query.query_map(params![key, after.map(Id::as_str)], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, Moment(row.get(2)?)))
        })?;
        let (paused, version) = self.db.query_row(
            "SELECT queue_paused, queue_version FROM sessions WHERE key = ?",
            [key],
            |row| Ok((row.get(0)?, to_number(row.get(1)?))),
        )?;
        let mut page = QueueInfo {
            session: session.clone(),
            paused,
            version,
            messages: Vec::new(),
            next: None,
        };
        // Leave room for the reply header and the remote envelope. One message
        // can use up to 6 MiB when all its bytes need JSON escaping.
        const PAGE_BYTES: usize = 15 * 1024 * 1024;
        let mut bytes = 0;
        for row in rows {
            let (id, text, added) = row?;
            let id = to_id(id)?;
            let files = message_files(&self.db, &id)?;
            let message = QueuedMessage {
                id,
                text,
                files,
                added,
            };
            bytes += to_json(&message)?.len() + 1;
            if bytes > PAGE_BYTES {
                page.next = page.messages.last().map(|one| one.id.clone());
                break;
            }
            page.messages.push(message);
        }
        Ok(Some(page))
    }

    pub fn take_back(
        &mut self,
        session: &Id,
        id: &Id,
        message: &Id,
        at: Moment,
    ) -> Result<TakeBack> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(TakeBack::Gone);
            };
            let old: Option<String> = db
                .query_row(
                    "SELECT id FROM messages WHERE take_id = ?",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if old.as_deref().is_some_and(|old| old != message.as_str()) {
                return Ok(TakeBack::IdInUse);
            }
            let row = db
                .query_row(
                    "SELECT state, text, take_id, removed_files FROM messages
                 WHERE session = ? AND id = ? AND queued_at IS NOT NULL",
                    params![key, message.as_str()],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()?;
            let Some((state, text, take_id, removed_files)) = row else {
                return Ok(TakeBack::Gone);
            };
            let files = match state.as_str() {
                "waiting" => {
                    let files = message_files(db, message)?;
                    db.execute(
                        "UPDATE messages SET state = 'dropped', take_id = ?, removed_at = ?,
                         removed_files = ? WHERE id = ?",
                        params![id.as_str(), at.0, to_json(&files)?, message.as_str()],
                    )?;
                    files
                }
                "dropped" if take_id.as_deref() == Some(id.as_str()) && removed_files.is_some() => {
                    from_json(&removed_files.ok_or(Error::Unreadable)?)?
                }
                "dropped" => return Ok(TakeBack::Gone),
                _ => return Ok(TakeBack::Sending),
            };
            Ok(TakeBack::Taken(TakenBack {
                id: id.clone(),
                session: session.clone(),
                message: message.clone(),
                text,
                files,
            }))
        })
    }

    pub fn unpause_queue(&mut self, session: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            set_paused(db, known_key(db, session)?, false).map(|_| ())
        })
    }

    pub fn pause_queue(&mut self, session: &Id, items: &[Item], at: Moment) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            history::append(db, key, items, at)?;
            set_paused(db, key, true)?;
            Ok(())
        })
    }
}

pub(super) fn set_paused(db: &Connection, key: i64, paused: bool) -> Result<bool> {
    let sql = format!(
        "UPDATE sessions SET queue_paused = ?2
        WHERE key = ?1 AND queue_paused <> ?2 AND (?2 OR NOT {INTERRUPTED_RUN})"
    );
    Ok(db.prepare_cached(&sql)?.execute(params![key, paused])? != 0)
}

pub(super) fn paused(db: &Connection, key: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT queue_paused FROM sessions WHERE key = ?",
        [key],
        |row| row.get(0),
    )?)
}

const HAS_WAITING: &str = "EXISTS (SELECT 1 FROM messages WHERE session = sessions.key
    AND queued_at IS NOT NULL AND state = 'waiting')";
const INTERRUPTED_RUN: &str = "EXISTS (SELECT 1 FROM runs WHERE session = sessions.key
    AND state = 'interrupted')";

/// A pause protects queued work and a run that still needs Continue.
pub(super) fn clear_empty_pause(db: &Connection, key: i64) -> Result<()> {
    let sql = format!(
        "UPDATE sessions SET queue_paused = 0
        WHERE key = ? AND queue_paused AND NOT ({HAS_WAITING} OR {INTERRUPTED_RUN})"
    );
    db.execute(&sql, [key])?;
    Ok(())
}

pub(super) fn recover_pauses(db: &Connection) -> Result<()> {
    let paused = format!("({HAS_WAITING} OR {INTERRUPTED_RUN})");
    let sql = format!(
        "UPDATE sessions SET queue_paused = {paused}
        WHERE queue_paused <> {paused}"
    );
    db.execute(&sql, [])?;
    Ok(())
}

fn message_files(db: &Connection, message: &Id) -> Result<Vec<QueuedFile>> {
    Ok(attachments::for_message(db, message)?
        .into_iter()
        .map(|file| QueuedFile {
            id: file.id,
            info: file.info,
        })
        .collect())
}

pub(super) fn remember_cancelled(db: &Connection, message: &Id, at: Moment) -> Result<()> {
    let files = message_files(db, message)?;
    db.execute(
        "UPDATE messages SET removed_at = ?, removed_files = ? WHERE id = ?",
        params![at.0, to_json(&files)?, message.as_str()],
    )?;
    Ok(())
}

pub(super) fn ready(db: &Connection, key: i64) -> Result<bool> {
    Ok(!paused(db, key)? && !super::late_answers::pending(db, key)? && eligible(db, key)?)
}

fn run_allows_queue(run: Option<RunState>) -> bool {
    run.is_none_or(|run| run != RunState::Interrupted && run.is_over())
}

/// There is a queued message the session can send if the user unpauses it.
pub(super) fn eligible(db: &Connection, key: i64) -> Result<bool> {
    if !run_allows_queue(runs::state_of(db, key)?) {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM messages WHERE session = ?
         AND queued_at IS NOT NULL AND state = 'waiting')",
        [key],
        |row| row.get(0),
    )?)
}
