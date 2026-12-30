//! The writing connection marks rows inside the same transaction that changes
//! them. These triggers and their table live only on that connection.

use essorun_core::id::Id;
use rusqlite::Connection;

use super::{DaemonStore, to_id};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Mark {
    Session(Id),
    SessionGone(Id),
    CountFiles(Id),
    Job(Id),
    Project(String),
}

pub(super) type Observer = Box<dyn Fn(Vec<Mark>) + Send>;

impl DaemonStore {
    pub fn observe(&mut self, observer: impl Fn(Vec<Mark>) + Send + 'static) -> Result<()> {
        self.db.execute_batch(
            "PRAGMA temp_store = MEMORY;
             CREATE TEMP TABLE machine_marks (
                kind TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (kind, name)
             ) WITHOUT ROWID;",
        )?;
        let tables: &[(&str, &[(&str, &str)])] = &[
            ("sessions", &[("session", "id")]),
            ("jobs", &[("job", "id")]),
            ("projects", &[("project", "name")]),
            // A run appears in the job list and in the session that belongs to it.
            ("runs", &[("job", "job"), ("session", "id")]),
        ];
        for (table, marks) in tables {
            for (event, rows) in [
                ("INSERT", &["new"][..]),
                ("UPDATE", &["old", "new"][..]),
                ("DELETE", &["old"][..]),
            ] {
                let event = if *table == "sessions" && event == "UPDATE" {
                    // Copy counters and durability marks leave the watch row unchanged.
                    "UPDATE OF id, project, agent, title, state, archived, deleting, created,
                               changed, newest, branch, workspace, settings, new_worktree, queue_version"
                } else {
                    event
                };
                let operation = event.split_whitespace().next().unwrap();
                let mut sql = format!(
                    "CREATE TEMP TRIGGER mark_{table}_{operation} AFTER {event} ON main.{table} BEGIN "
                );
                for row in rows {
                    for (kind, column) in *marks {
                        sql.push_str(&format!(
                            "INSERT INTO machine_marks VALUES ('{kind}', {row}.{column})
                             ON CONFLICT DO NOTHING; "
                        ));
                    }
                }
                sql.push_str("END;");
                self.db.execute_batch(&sql)?;
            }
        }
        self.db.execute_batch(
            "CREATE TEMP TRIGGER mark_hidden_session AFTER UPDATE OF deleting ON main.sessions
             WHEN old.deleting = 0 AND new.deleting <> 0 BEGIN
                INSERT INTO machine_marks VALUES ('gone', new.id) ON CONFLICT DO NOTHING;
             END;
             CREATE TEMP TRIGGER mark_count_after_turn AFTER UPDATE OF state ON main.messages
             WHEN old.state = 'sending' AND new.state IN ('done', 'unknown') BEGIN
                INSERT INTO machine_marks
                   SELECT 'count', id FROM sessions WHERE key = new.session AND NOT deleting
                   ON CONFLICT DO NOTHING;
             END;
             CREATE TEMP TRIGGER mark_count_after_commit AFTER UPDATE OF commit_id ON main.runs
             WHEN new.commit_id IS NOT old.commit_id BEGIN
                INSERT INTO machine_marks VALUES ('count', new.id) ON CONFLICT DO NOTHING;
             END;",
        )?;
        self.observer = Some(Box::new(observer));
        Ok(())
    }
}

pub(super) fn marks(db: &Connection) -> Result<Vec<Mark>> {
    let mut statement = db.prepare_cached("DELETE FROM temp.machine_marks RETURNING kind, name")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
    rows.map(|row| {
        let (kind, name) = row?;
        match kind.as_str() {
            "session" => Ok(Mark::Session(to_id(name)?)),
            "gone" => Ok(Mark::SessionGone(to_id(name)?)),
            "count" => Ok(Mark::CountFiles(to_id(name)?)),
            "job" => Ok(Mark::Job(to_id(name)?)),
            "project" => Ok(Mark::Project(name)),
            _ => Err(Error::Unreadable),
        }
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{
        daemon::{DaemonStore, to_json},
        file::Safety,
    };

    #[test]
    fn copy_bookkeeping_does_not_make_session_news() {
        use essorun_core::api::{Moment, ProjectSettings};

        let dir = tempfile::tempdir().unwrap();
        let mut store = DaemonStore::open(&dir.path().join("store")).unwrap();
        let id = Id::random();
        store
            .change(Safety::Soon, |db| {
                let settings = ProjectSettings {
                    name: "p".into(),
                    folder: "/sample".into(),
                    main_branch: Some("main".into()),
                    copy: Vec::new(),
                    setup: None,
                    check: None,
                };
                let settings = to_json(&settings)?;
                db.execute("INSERT INTO projects VALUES ('p', ?)", [&settings])?;
                db.execute(
                    "INSERT INTO sessions (id, project, agent, title, state, created, changed,
                    branch, workspace, settings, newest, project_settings)
                 VALUES (?, 'p', 'codex', 'test', 'ready', 0, 0, 'main', '/sample', '{}', 1, ?)",
                    [id.as_str(), &settings],
                )?;
                Ok(())
            })
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let received = seen.clone();
        store
            .observe(move |marks| received.lock().unwrap().extend(marks))
            .unwrap();
        store.copy_state(&id).unwrap().unwrap();
        store.change(Safety::OnDisk, |db| {
            db.execute("UPDATE sessions SET copy_sent_entry = 1, copy_sent_state = 1, copy_split = 1 WHERE id = ?", [id.as_str()])?;
            Ok(())
        }).unwrap();
        assert!(store.set_pairing_reviewed(None, 0).unwrap());
        assert!(
            seen.lock().unwrap().is_empty(),
            "{:?}",
            seen.lock().unwrap()
        );

        store.rename(&id, "visible").unwrap();
        assert_eq!(*seen.lock().unwrap(), [Mark::Session(id.clone())]);
        let checked = store.session(&id).unwrap().unwrap();
        assert!(
            store
                .start_reviewed_delete(&checked, false, Moment(1))
                .unwrap()
        );
        assert!(seen.lock().unwrap().contains(&Mark::SessionGone(id)));
    }

    #[test]
    fn a_rename_after_the_review_read_prevents_marking_a_delete() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = DaemonStore::open(&dir.path().join("store")).unwrap();
        let id = Id::random();
        store
            .change(Safety::Soon, |db| {
                let settings = essorun_core::api::ProjectSettings {
                    name: "p".into(),
                    folder: "/sample".into(),
                    main_branch: Some("main".into()),
                    copy: Vec::new(),
                    setup: None,
                    check: None,
                };
                db.execute(
                    "INSERT INTO projects VALUES ('p', ?)",
                    [to_json(&settings)?],
                )?;
                db.execute(
                    "INSERT INTO sessions (id, project, agent, title, state, created, changed,
                    branch, workspace, settings, project_settings)
                 VALUES (?, 'p', 'codex', 'before', 'ready', 0, 0, 'main', '/sample', '{}',
                    (SELECT settings FROM projects WHERE name = 'p'))",
                    [id.as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        let checked = store.session(&id).unwrap().unwrap();
        store.rename(&id, "after").unwrap();
        assert!(
            !store
                .start_reviewed_delete(&checked, false, essorun_core::api::Moment(1))
                .unwrap()
        );
        assert_eq!(store.session(&id).unwrap().unwrap().title, "after");
    }

    #[test]
    fn only_a_committed_change_reaches_the_reader() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("store");
        let mut writer = DaemonStore::open(&file).unwrap();
        let reader = DaemonStore::open_to_read(&file).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let received = seen.clone();
        writer
            .observe(move |marks| received.lock().unwrap().extend(marks))
            .unwrap();

        let insert = |db: &rusqlite::Connection| {
            db.execute("INSERT INTO projects VALUES ('p', '{}')", [])?;
            Ok(())
        };
        let undone: crate::Result<()> = writer.change(Safety::Soon, |db| {
            insert(db)?;
            Err(crate::Error::WrongStep)
        });
        assert!(undone.is_err());
        assert!(seen.lock().unwrap().is_empty());

        writer.change(Safety::Soon, |db| insert(db)).unwrap();
        assert_eq!(*seen.lock().unwrap(), [Mark::Project("p".into())]);
        assert!(
            reader
                .db
                .query_row("SELECT 1 FROM projects", [], |_| Ok(()))
                .is_ok()
        );

        seen.lock().unwrap().clear();
        writer
            .change(Safety::Soon, |db| {
                db.execute("UPDATE projects SET settings = '{\"name\":\"p\"}'", [])?;
                db.execute("DELETE FROM projects", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(*seen.lock().unwrap(), [Mark::Project("p".into())]);
        assert_eq!(
            reader
                .db
                .query_row("SELECT count(*) FROM projects", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }
}
