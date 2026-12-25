//! What is put right when the daemon starts. It cannot know how the last one
//! ended: it may have been stopped, killed, or lost its power.

use essorun_core::{
    api::{Item, Moment, SessionState},
    id::Id,
};

use super::{
    Change, DaemonStore, Safety, from_word,
    history::{append, close_questions},
    is_active,
    messages::count,
    save_state, to_id,
};
use crate::Result;

/// What the new daemon has to do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovery {
    /// These have a message that never reached the agent. It is sent now.
    pub resume: Vec<Id>,
    /// These were being deleted.
    pub delete: Vec<Id>,
}

/// For the user. The daemon says the same when it is stopped in the normal way.
pub const STOPPED: &str = "Essorun or this machine stopped in the middle of the answer. The agent may \
    have your last message already, so it is not sent again by itself. Look at what was done, and \
    send a new message to go on.";

const RESUMED: &str = "Essorun has started again. Your message had not reached the agent yet, so \
    it goes on by itself.";

impl DaemonStore {
    /// Every message that was being sent becomes `unknown`: nobody knows whether
    /// the agent got it. Running it a second time changes nothing.
    pub fn recover(&mut self, at: Moment) -> Result<Recovery> {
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
                close_questions(db, key, at)?;
                if count(db, key, "sending")? > 0 {
                    let sql = "UPDATE messages SET state = 'unknown'
                        WHERE session = ? AND state = 'sending'";
                    db.execute(sql, [key])?;
                    let next = Change::because(SessionState::Interrupted, STOPPED);
                    save_state(db, key, &next, at)?;
                } else if is_active(state) {
                    let text = RESUMED.into();
                    append(db, key, &[Item::Notice { text }], at)?;
                    recovery.resume.push(id);
                }
            }
            Ok(recovery)
        })
    }
}
