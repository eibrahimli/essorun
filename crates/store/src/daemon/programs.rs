//! The programs that belong to a session: the agent, Git and the setup command,
//! and everything they started. When the daemon is killed, it cannot end them. The next daemon does that, and finds them by number and start time.

use essorun_core::id::Id;
use rusqlite::params;

use super::{DaemonStore, Safety};
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Program {
    pub pid: i32,
    /// The system uses numbers again, so the number alone says nothing.
    pub started: u64,
}

impl DaemonStore {
    /// Replaces the list of one session. An empty list means that everything
    /// has ended.
    pub fn set_programs(&mut self, session: &Id, programs: &[Program]) -> Result<()> {
        // After a power cut, no program is left anyway.
        self.change(Safety::Soon, |db| {
            db.execute("DELETE FROM programs WHERE session = ?", [session.as_str()])?;
            let sql = "INSERT INTO programs (session, pid, started) VALUES (?, ?, ?)";
            let mut insert = db.prepare_cached(sql)?;
            for program in programs {
                let started = program.started.cast_signed();
                insert.execute(params![session.as_str(), program.pid, started])?;
            }
            Ok(())
        })
    }

    pub fn programs(&self) -> Result<Vec<Program>> {
        let mut all = self.db.prepare("SELECT pid, started FROM programs")?;
        let all = all.query_map([], |row| {
            Ok(Program {
                pid: row.get(0)?,
                started: row.get::<_, i64>(1)?.cast_unsigned(),
            })
        })?;
        Ok(all.collect::<Result<_, _>>()?)
    }

    pub fn forget_programs(&mut self) -> Result<()> {
        self.change(Safety::Soon, |db| {
            db.execute("DELETE FROM programs", [])?;
            Ok(())
        })
    }
}
