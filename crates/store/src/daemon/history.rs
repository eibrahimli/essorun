//! The entries of a session. They are only added, and their numbers have no
//! gaps, because the newest number is changed in the same transaction.
//!
//! Pieces of an answer are not forced to the disk one by one. A power cut can
//! take the last ones away, and then new entries get their numbers. On this
//! machine that is no problem. But another machine that already has entry 57
//! would never ask for the new entry 57. So an entry may leave this machine only
//! when it is not newer than [`DaemonStore::durable_up_to`].

use essorun_core::{
    api::{AnswerChoice, Entry, Item, Moment, SessionInfo, SessionState, ToolStep},
    id::Id,
};
use rusqlite::{Connection, params};

use super::{
    Change, DaemonStore, Safety, from_json, from_number, key, known_key, save_state, sessions,
    to_json, to_number,
};
use crate::Result;

/// One part of the history is cut short when it gets larger than this.
const LARGE_PART: usize = 1024 * 1024;

/// Adds entries in a change that is forced to the disk, and returns the number
/// of the last one. Forcing it takes everything with it that was saved before.
pub(super) fn append(db: &Connection, key: i64, items: &[Item], at: Moment) -> Result<u64> {
    let newest = append_soon(db, key, items, at)?;
    let sql = "UPDATE sessions SET durable = newest WHERE key = ?";
    db.prepare_cached(sql)?.execute([key])?;
    Ok(newest)
}

/// Adds entries that a power cut may take away.
fn append_soon(db: &Connection, key: i64, items: &[Item], at: Moment) -> Result<u64> {
    let sql = "SELECT newest FROM sessions WHERE key = ?";
    let mut number: i64 = db.prepare_cached(sql)?.query_row([key], |row| row.get(0))?;
    let sql = "INSERT INTO entries (session, number, at, item) VALUES (?, ?, ?, ?)";
    let mut insert = db.prepare_cached(sql)?;
    for item in items {
        number += 1;
        insert.execute(params![key, number, at.0, to_json(item)?])?;
    }
    let sql = "UPDATE sessions SET newest = ?, changed = ? WHERE key = ?";
    db.prepare_cached(sql)?
        .execute(params![number, at.0, key])?;
    Ok(to_number(number))
}

/// The agent is gone or done, so nobody waits for these answers any more.
pub(super) fn close_questions(db: &Connection, key: i64, at: Moment) -> Result<()> {
    let sql = "SELECT number FROM open_questions WHERE session = ? ORDER BY number";
    let mut open = db.prepare_cached(sql)?;
    let open = open.query_map([key], |row| row.get::<_, i64>(0))?;
    let answers: Vec<Item> = open
        .map(|question| {
            Ok(Item::Answered {
                question: to_number(question?),
                choice: None,
            })
        })
        .collect::<Result<_>>()?;
    if !answers.is_empty() {
        db.execute("DELETE FROM open_questions WHERE session = ?", [key])?;
        append(db, key, &answers, at)?;
    }
    Ok(())
}

impl DaemonStore {
    /// Adds pieces of the history. They survive the end of our program, but the
    /// last ones can be lost in a power cut.
    pub fn add(&mut self, session: &Id, items: &[Item], at: Moment) -> Result<u64> {
        self.change(Safety::Soon, |db| {
            let key = known_key(db, session)?;
            append_soon(db, key, items, at)
        })
    }

    /// The number of the newest entry that certainly survives a power cut.
    pub fn durable_up_to(&self, session: &Id) -> Result<Option<u64>> {
        Ok(self
            .newest_and_durable(session)?
            .map(|(_, durable)| durable))
    }

    /// Forces all entries of the session to the disk and returns the number of
    /// the newest one. Call this before entries leave the machine.
    pub fn make_durable(&mut self, session: &Id) -> Result<Option<u64>> {
        match self.newest_and_durable(session)? {
            Some((newest, durable)) if newest > durable => {}
            nothing_to_do => return Ok(nothing_to_do.map(|(newest, _)| newest)),
        }
        // Advancing durability leaves the session's watch row unchanged.
        crate::file::change(&mut self.db, Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE sessions SET durable = newest WHERE key = ? RETURNING newest";
            let newest = db.query_row(sql, [key], |row| row.get(0))?;
            Ok(Some(to_number(newest)))
        })
    }

    fn newest_and_durable(&self, session: &Id) -> Result<Option<(u64, u64)>> {
        let Some(key) = key(&self.db, session)? else {
            return Ok(None);
        };
        let sql = "SELECT newest, durable FROM sessions WHERE key = ?";
        let mut find = self.db.prepare_cached(sql)?;
        let found = find.query_row([key], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Some((to_number(found.0), to_number(found.1))))
    }

    /// Adds the last pieces and then the new state.
    pub fn set_state(
        &mut self,
        session: &Id,
        next: &Change,
        items: &[Item],
        at: Moment,
    ) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            append(db, key, items, at)?;
            save_state(db, key, next, at)
        })
    }

    /// Saves a question of the agent and returns its number.
    pub fn ask(
        &mut self,
        session: &Id,
        step: ToolStep,
        choices: Vec<AnswerChoice>,
        at: Moment,
    ) -> Result<u64> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let number = append(db, key, &[Item::Question { step, choices }], at)?;
            let sql = "INSERT INTO open_questions (session, number) VALUES (?, ?)";
            db.execute(sql, params![key, from_number(number)])?;
            save_state(db, key, &Change::to(SessionState::NeedsYou), at)?;
            Ok(number)
        })
    }

    /// Saves an answer and the new state, if there is one. `false` means that
    /// somebody else was faster, or that there is no such question. Then nothing
    /// is changed.
    pub fn answer(
        &mut self,
        session: &Id,
        question: u64,
        choice: &str,
        next: Option<&Change>,
        at: Moment,
    ) -> Result<bool> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "DELETE FROM open_questions WHERE session = ? AND number = ?";
            if db.execute(sql, params![key, from_number(question)])? == 0 {
                return Ok(false);
            }
            let answer = Item::Answered {
                question,
                choice: Some(choice.into()),
            };
            append(db, key, &[answer], at)?;
            if let Some(next) = next {
                save_state(db, key, next, at)?;
            }
            Ok(true)
        })
    }

    /// Whether this choice is already recorded for the exact question.
    pub fn has_answer(&self, session: &Id, question: u64, choice: &str) -> Result<bool> {
        let Some(key) = super::key(&self.db, session)? else {
            return Ok(false);
        };
        let sql = "SELECT EXISTS(SELECT 1 FROM entries WHERE session = ?1 AND number > ?2
            AND json_extract(item, '$.answered.question') = ?3
            AND json_extract(item, '$.answered.choice') = ?4)";
        let number = from_number(question);
        Ok(self
            .db
            .query_row(sql, params![key, number, number, choice], |row| row.get(0))?)
    }

    /// The last text that the agent wrote without a break while it worked on this
    /// run. What it said to the user in between or later does not count. Empty when
    /// it wrote nothing.
    pub fn run_answer(&self, run: &Id) -> Result<String> {
        let sql = "SELECT item FROM entries JOIN runs USING (session)
            WHERE runs.id = ? AND number > answer_after AND number <= answer_through
            ORDER BY number DESC";
        let mut read = self.db.prepare_cached(sql)?;
        let mut rows = read.query([run.as_str()])?;
        let (mut pieces, mut size) = (Vec::new(), 0);
        while let Some(row) = rows.next()? {
            match from_json(&row.get::<_, String>(0)?)? {
                Item::Text { text } => {
                    size += text.len();
                    pieces.push(text);
                    if size > LARGE_PART {
                        break;
                    }
                }
                _ if pieces.is_empty() => {}
                _ => break,
            }
        }
        pieces.reverse();
        Ok(pieces.concat())
    }

    /// The session as it is now, and at most `most` entries after the number
    /// `after`. There are fewer when they are large, but at least one if there
    /// is one.
    pub fn read(
        &self,
        session: &Id,
        after: u64,
        most: u32,
    ) -> Result<Option<(SessionInfo, Vec<Entry>)>> {
        // Both must come from the same moment.
        let db = self.db.unchecked_transaction()?;
        let Some(key) = key(&db, session)? else {
            return Ok(None);
        };
        let info = sessions::info(&db, key)?;
        let sql = "SELECT number, at, item FROM entries
            WHERE session = ? AND number > ? ORDER BY number LIMIT ?";
        let mut read = db.prepare_cached(sql)?;
        let mut rows = read.query(params![key, from_number(after), most])?;
        let (mut entries, mut size) = (Vec::new(), 0);
        while let Some(row) = rows.next()? {
            let item = row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?;
            size += item.len();
            if size > LARGE_PART && !entries.is_empty() {
                break;
            }
            entries.push(Entry {
                number: to_number(row.get(0)?),
                at: Moment(row.get(1)?),
                item: from_json(item)?,
            });
        }
        Ok(Some((info, entries)))
    }
}
