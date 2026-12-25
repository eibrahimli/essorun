use essorun_core::api::ProjectSettings;
use rusqlite::{OptionalExtension, params};

use super::{DaemonStore, from_json, to_json};
use crate::{Result, file::Safety};

/// How [`DaemonStore::remove_project`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    Done,
    Missing,
    /// It still has jobs or sessions, perhaps archived ones.
    InUse,
}

impl DaemonStore {
    /// `false` means that there is already a project with this name.
    pub fn add_project(&mut self, project: &ProjectSettings) -> Result<bool> {
        let settings = to_json(project)?;
        self.change(Safety::OnDisk, |db| {
            let sql = "INSERT OR IGNORE INTO projects (name, settings) VALUES (?, ?)";
            Ok(db.execute(sql, params![project.name, settings])? == 1)
        })
    }

    pub fn projects(&self) -> Result<Vec<ProjectSettings>> {
        let sql = "SELECT settings FROM projects ORDER BY name";
        let mut all = self.db.prepare_cached(sql)?;
        let all = all.query_map([], |row| row.get::<_, String>(0))?;
        all.map(|text| from_json(&text?)).collect()
    }

    pub fn project(&self, name: &str) -> Result<Option<ProjectSettings>> {
        let sql = "SELECT settings FROM projects WHERE name = ?";
        let mut find = self.db.prepare_cached(sql)?;
        let found = find.query_row([name], |row| row.get::<_, String>(0));
        found.optional()?.map(|text| from_json(&text)).transpose()
    }

    pub fn remove_project(&mut self, name: &str) -> Result<Removed> {
        self.change(Safety::OnDisk, |db| {
            let sql = "SELECT EXISTS (SELECT 1 FROM sessions WHERE project = ?1)
                OR EXISTS (SELECT 1 FROM jobs WHERE project = ?1)";
            if db.query_row(sql, [name], |row| row.get(0))? {
                return Ok(Removed::InUse);
            }
            let gone = db.execute("DELETE FROM projects WHERE name = ?", [name])?;
            Ok(if gone == 1 {
                Removed::Done
            } else {
                Removed::Missing
            })
        })
    }
}
