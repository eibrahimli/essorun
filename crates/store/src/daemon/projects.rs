use essorun_core::api::{ChangeProject, Edit, ProjectSettings};
use rusqlite::{Connection, OptionalExtension, params};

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
    /// Returns the existing name when it matches, ignoring letter case.
    pub fn add_project(&mut self, project: &ProjectSettings) -> Result<Option<String>> {
        let settings = to_json(project)?;
        self.change(Safety::OnDisk, |db| {
            // The cache uses this name as a folder. Check in the same write
            // transaction as the insert, so another writer cannot claim it.
            let sql = "SELECT name FROM projects WHERE name = ?1 COLLATE NOCASE
                       ORDER BY name = ?1 DESC, name LIMIT 1";
            let taken = db
                .query_row(sql, [&project.name], |row| row.get(0))
                .optional()?;
            if taken.is_some() {
                return Ok(taken);
            }
            db.execute(
                "INSERT INTO projects (name, settings) VALUES (?, ?)",
                params![project.name, settings],
            )?;
            Ok(None)
        })
    }

    pub fn projects(&self) -> Result<Vec<ProjectSettings>> {
        let sql = "SELECT settings FROM projects ORDER BY name";
        let mut all = self.db.prepare_cached(sql)?;
        let all = all.query_map([], |row| row.get::<_, String>(0))?;
        all.map(|text| from_json(&text?)).collect()
    }

    pub fn project(&self, name: &str) -> Result<Option<ProjectSettings>> {
        project(&self.db, name)
    }

    /// Applies a validated edit to the current row. The daemon resolves main
    /// branch discovery to a branch name before calling this.
    pub fn change_project(&mut self, edit: ChangeProject) -> Result<Option<ProjectSettings>> {
        self.change(Safety::OnDisk, |db| {
            let Some(mut settings) = project(db, &edit.project)? else {
                return Ok(None);
            };
            edit.main_branch.apply(&mut settings.main_branch);
            edit.setup.apply(&mut settings.setup);
            edit.check.apply(&mut settings.check);
            match edit.copy {
                Edit::Keep => {}
                Edit::Remove => settings.copy.clear(),
                Edit::Set(copy) => settings.copy = copy,
            }
            db.execute(
                "UPDATE projects SET settings = ? WHERE name = ?",
                params![to_json(&settings)?, edit.project],
            )?;
            Ok(Some(settings))
        })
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

fn project(db: &Connection, name: &str) -> Result<Option<ProjectSettings>> {
    let sql = "SELECT settings FROM projects WHERE name = ?";
    let mut find = db.prepare_cached(sql)?;
    let found = find.query_row([name], |row| row.get::<_, String>(0));
    found.optional()?.map(|text| from_json(&text)).transpose()
}
