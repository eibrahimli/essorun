use std::path::{Path, PathBuf};

use essorun_core::{
    api::{Item, Moment, NewSession, ProjectSettings, SessionInfo, SessionState},
    id::Id,
    permission::{self, Permission},
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{
    DaemonStore, Safety, from_json, from_word, history, key, known_key, runs, to_id, to_json,
    to_number, to_word,
};
use crate::{Error, Result, file::PATIENCE};

/// What the daemon chooses for a new session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub title: String,
    pub branch: String,
    pub workspace: PathBuf,
    /// A phone asks for it, and so for its permission mode.
    pub by_phone: bool,
}

/// How [`DaemonStore::start`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Started {
    New(SessionInfo),
    /// The same request came before.
    Exists(SessionInfo),
    /// The session was deleted. It must not come back.
    Deleted,
}

/// Everything that is needed to go on with a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub info: SessionInfo,
    /// Project settings saved at creation. A job retry refreshes the check command.
    pub project: ProjectSettings,
    /// `None` until the workspace is completely ready.
    pub start_commit: Option<String>,
    /// The agent's own name for the conversation. `None` before the first one.
    pub conversation: Option<String>,
    /// True when a message was sent in it, or may have been sent.
    pub talked: bool,
    /// The user wants it deleted, also when work could be lost.
    pub delete_anyway: bool,
    pub deleting: bool,
    /// A phone chose the permission mode.
    pub permission_by_phone: bool,
}

const COLUMNS: &str = "id, project, agent, title, state, archived, created, changed, branch, \
     workspace, newest, settings, start_commit, conversation, \
     EXISTS (SELECT 1 FROM messages WHERE session = sessions.key \
        AND state IN ('sending', 'done', 'unknown')), \
     deleting, (SELECT id FROM runs WHERE session = sessions.key), new_worktree, project_settings,
     (SELECT count(*) FROM messages WHERE session = sessions.key
        AND queued_at IS NOT NULL AND state = 'waiting'), queue_paused, queue_version, permission, permission_by_phone";

/// SQLite and our own words can both be wrong, so there are two kinds of errors.
fn read_details(row: &Row<'_>) -> rusqlite::Result<Result<Details>> {
    let (id, state): (String, String) = (row.get(0)?, row.get(4)?);
    let (workspace, settings): (String, String) = (row.get(9)?, row.get(11)?);
    let (project, title) = (row.get(1)?, row.get(3)?);
    let agent: String = row.get(2)?;
    let (archived, created, changed) = (row.get(5)?, row.get(6)?, row.get(7)?);
    let (branch, newest) = (row.get(8)?, row.get(10)?);
    let (start_commit, conversation) = (row.get(12)?, row.get(13)?);
    let (talked, deleting): (_, u32) = (row.get(14)?, row.get(15)?);
    let run: Option<String> = row.get(16)?;
    let new_worktree = row.get(17)?;
    let project_settings: String = row.get(18)?;
    let queue = essorun_core::api::QueueSummary {
        waiting: row.get(19)?,
        paused: row.get(20)?,
        version: to_number(row.get(21)?),
    };
    let permission: Option<String> = row.get(22)?;
    let permission_by_phone = row.get(23)?;
    let build = || {
        let permission = match permission {
            // An unknown word must never become a mode that the user did not choose.
            Some(word) => Permission::from_word(&word).ok_or(Error::Unreadable)?,
            None => permission::usual(&agent),
        };
        Ok(Details {
            info: SessionInfo {
                id: to_id(id)?,
                project,
                agent,
                title,
                state: from_word(&state)?,
                archived,
                created: Moment(created),
                changed: Moment(changed),
                branch,
                workspace: workspace.into(),
                new_worktree,
                run: run.map(to_id).transpose()?,
                newest: to_number(newest),
                settings: from_json(&settings)?,
                queue,
                permission: Some(permission),
            },
            project: from_json(&project_settings)?,
            start_commit,
            conversation,
            talked,
            delete_anyway: deleting >= 2,
            deleting: deleting != 0,
            permission_by_phone,
        })
    };
    Ok(build())
}

pub(super) fn info(db: &Connection, key: i64) -> Result<SessionInfo> {
    let sql = format!("SELECT {COLUMNS} FROM sessions WHERE key = ?");
    let mut find = db.prepare_cached(&sql)?;
    Ok(find.query_row([key], read_details)??.info)
}

/// The id belongs to a session, or to one that was deleted.
pub(super) fn is_used(db: &Connection, id: &Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM deleted_sessions WHERE id = ?1)
        OR EXISTS (SELECT 1 FROM sessions WHERE id = ?1)";
    Ok(db.query_row(sql, [id.as_str()], |row| row.get(0))?)
}

/// Two jobs can have the same name for Git and start at the same time. This adds
/// a number to the name of the branch until no other session has it.
pub(super) fn free_branch(db: &Connection, wanted: String) -> Result<String> {
    let sql = "SELECT EXISTS (SELECT 1 FROM sessions WHERE new_worktree AND branch = ?)";
    let mut find = db.prepare_cached(sql)?;
    let (mut branch, mut number) = (wanted.clone(), 1);
    while find.query_row([&branch], |row| row.get(0))? {
        number += 1;
        branch = format!("{wanted}-{number}");
    }
    Ok(branch)
}

/// Saves a new session together with its first message. The message has the same
/// id as the session. Returns the key.
pub(super) fn insert(
    db: &Connection,
    new: &NewSession,
    planned: &Planned,
    at: Moment,
) -> Result<i64> {
    db.execute(
        "INSERT INTO sessions (id, project, agent, title, state, created, changed,
            branch, workspace, settings, new_worktree, project_settings,
            permission, permission_by_phone)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10,
             (SELECT settings FROM projects WHERE name = ?2), ?11, ?12)",
        params![
            new.id.as_str(),
            new.project,
            new.agent,
            planned.title,
            to_word(SessionState::Preparing)?,
            at.0,
            planned.branch,
            planned.workspace.to_str().ok_or(Error::Unreadable)?,
            to_json(&new.settings)?,
            new.new_worktree,
            new.mode().word(),
            planned.by_phone,
        ],
    )?;
    let key = db.last_insert_rowid();
    db.execute(
        "INSERT INTO messages (id, session, text) VALUES (?, ?, ?)",
        params![new.id.as_str(), key, new.message],
    )?;
    let first = [
        Item::User {
            text: new.message.clone(),
            files: super::attachments::claim(db, &new.id, &new.files)?,
        },
        Item::State {
            state: SessionState::Preparing,
            reason: None,
        },
    ];
    history::append(db, key, &first, at)?;
    Ok(key)
}

impl DaemonStore {
    pub fn start(&mut self, new: &NewSession, planned: &Planned, at: Moment) -> Result<Started> {
        self.change(Safety::OnDisk, |db| {
            if let Some(key) = key(db, &new.id)? {
                return Ok(Started::Exists(info(db, key)?));
            }
            if is_used(db, &new.id)? {
                return Ok(Started::Deleted);
            }
            let key = insert(db, new, planned, at)?;
            Ok(Started::New(info(db, key)?))
        })
    }

    pub fn session(&self, session: &Id) -> Result<Option<SessionInfo>> {
        key(&self.db, session)?
            .map(|key| info(&self.db, key))
            .transpose()
    }

    /// Finds also a session that is just being deleted.
    pub fn details(&self, session: &Id) -> Result<Option<Details>> {
        let sql = format!("SELECT {COLUMNS} FROM sessions WHERE id = ?");
        let mut find = self.db.prepare_cached(&sql)?;
        let found = find.query_row([session.as_str()], read_details);
        found.optional()?.transpose()
    }

    /// The ids of all sessions, also of those that are being deleted.
    pub fn session_ids(&self) -> Result<Vec<Id>> {
        let mut all = self.db.prepare("SELECT id FROM sessions")?;
        let all = all.query_map([], |row| row.get(0))?;
        all.map(|id| to_id(id?)).collect()
    }

    /// Sessions ready for a file count, with the most recently changed first.
    pub fn file_count_ids(&self) -> Result<Vec<Id>> {
        let sql = "SELECT id FROM sessions WHERE NOT deleting AND start_commit IS NOT NULL
                   ORDER BY changed DESC, key DESC";
        let mut find = self.db.prepare_cached(sql)?;
        let rows = find.query_map([], |row| row.get(0))?;
        rows.map(|id| to_id(id?)).collect()
    }

    /// The archived sessions, or all others. The last changed one comes first.
    pub fn sessions(&self, archived: bool) -> Result<Vec<SessionInfo>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM sessions WHERE archived = ? AND NOT deleting
             ORDER BY changed DESC, key DESC"
        );
        let mut all = self.db.prepare_cached(&sql)?;
        let all = all.query_map([archived], read_details)?;
        all.map(|one| Ok(one??.info)).collect()
    }

    pub fn shares_checkout(&self, session: &Id, folder: &Path) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM sessions WHERE workspace = ? AND id != ?
            AND NOT new_worktree AND NOT archived AND NOT deleting)";
        let folder = folder.to_str().ok_or(Error::Unreadable)?;
        Ok(self
            .db
            .query_row(sql, params![folder, session.as_str()], |row| row.get(0))?)
    }

    pub fn rename(&mut self, session: &Id, title: &str) -> Result<Option<SessionInfo>> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, session)? else {
                return Ok(None);
            };
            db.execute(
                "UPDATE sessions SET title = ? WHERE key = ?",
                params![title, key],
            )?;
            Ok(Some(info(db, key)?))
        })
    }

    /// The workspace is made now. Returns `true` when an earlier try did not
    /// come to an end, so that something may be left of it.
    pub fn start_preparing(&mut self, session: &Id) -> Result<bool> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE sessions SET tries = tries + 1 WHERE key = ? RETURNING tries > 1";
            Ok(db.query_row(sql, [key], |row| row.get(0))?)
        })
    }

    /// The workspace is completely ready, with the setup command.
    pub fn prepared(&mut self, session: &Id, start_commit: &str) -> Result<()> {
        self.set_text(session, "start_commit", start_commit)
    }

    pub fn set_conversation(&mut self, session: &Id, conversation: &str) -> Result<()> {
        self.set_text(session, "conversation", conversation)
    }

    fn set_text(&mut self, session: &Id, column: &'static str, text: &str) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = format!("UPDATE sessions SET {column} = ? WHERE key = ?");
            db.execute(&sql, params![text, key])?;
            Ok(())
        })
    }

    /// Keeps what the user chose, such as the model. `None` takes it back.
    pub fn choose(
        &mut self,
        session: &Id,
        setting: &str,
        value: Option<&str>,
        at: Moment,
    ) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let mut settings = info(db, key)?.settings;
            match value {
                Some(value) => settings.insert(setting.into(), value.into()),
                None => settings.remove(setting),
            };
            let sql = "UPDATE sessions SET settings = ?, changed = ? WHERE key = ?";
            db.execute(sql, params![to_json(&settings)?, at.0, key])?;
            Ok(())
        })
    }

    /// What the agent may do from its next message on. `by_phone`: a phone chose it.
    /// The history gets these pieces together with it.
    pub fn set_permission(
        &mut self,
        session: &Id,
        permission: Permission,
        by_phone: bool,
        items: &[Item],
        at: Moment,
    ) -> Result<SessionInfo> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            history::append(db, key, items, at)?;
            let sql = "UPDATE sessions SET permission = ?, permission_by_phone = ?, changed = ?
                WHERE key = ?";
            db.execute(sql, params![permission.word(), by_phone, at.0, key])?;
            info(db, key)
        })
    }

    /// Keeps the branch for the workspace, which is not made yet. `false` when it
    /// belongs to another session.
    pub fn set_branch(&mut self, session: &Id, branch: &str) -> Result<bool> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE sessions SET branch = ?1 WHERE key = ?2 AND new_worktree
                AND NOT EXISTS (SELECT 1 FROM sessions WHERE new_worktree AND branch = ?1 AND key != ?2)";
            Ok(db.execute(sql, params![branch, key])? == 1)
        })
    }

    pub fn archive(&mut self, session: &Id, archived: bool, at: Moment) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            let sql = "UPDATE sessions SET archived = ?, changed = ? WHERE key = ?";
            db.execute(sql, params![archived, at.0, key])?;
            Ok(())
        })
    }

    /// From now on the session is gone for the devices. When the daemon dies
    /// before [`Self::forget`], the next one goes on with deleting.
    /// `anyway`: the user knows that work could be lost.
    pub fn start_deleting(&mut self, session: &Id, anyway: bool, at: Moment) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let key = known_key(db, session)?;
            mark_deleting(db, key, anyway, at)
        })
    }

    /// Also compare the record read just before looking at the work on disk.
    /// In particular, rename can write directly while that inspection runs.
    pub fn start_reviewed_delete(
        &mut self,
        checked: &SessionInfo,
        anyway: bool,
        at: Moment,
    ) -> Result<bool> {
        self.change(Safety::OnDisk, |db| {
            let Some(key) = key(db, &checked.id)? else {
                return Ok(false);
            };
            if &info(db, key)? != checked {
                return Ok(false);
            }
            mark_deleting(db, key, anyway, at)?;
            Ok(true)
        })
    }

    /// Removes everything about a session, except that its id was used.
    pub fn forget(&mut self, session: &Id) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            let sql = "INSERT OR IGNORE INTO deleted_sessions (id) VALUES (?)";
            db.execute(sql, [session.as_str()])?;
            db.execute("DELETE FROM sessions WHERE id = ?", [session.as_str()])?;
            runs::forget_text(db, session)
        })?;
        self.empty_log(PATIENCE)
    }
}

fn mark_deleting(db: &Connection, key: i64, anyway: bool, at: Moment) -> Result<()> {
    let how = if anyway { 2 } else { 1 };
    runs::end_with_session(db, key, at)?;
    let sql = "UPDATE sessions SET deleting = ? WHERE key = ?";
    db.execute(sql, params![how, key])?;
    Ok(())
}
