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
//! - `jobs`: work that starts by itself. This is where a planned time is
//!   protected from running twice.
//! - `runs`: the steps of one time that a job is carried out.
//!
//! Every function needs only a moment, but it waits for the disk, so call it
//! from a thread that may wait.

mod attachments;
mod history;
mod jobs;
mod late_answers;
mod messages;
mod news;
pub use news::Mark;
mod programs;
mod projects;
mod queue;
mod recovery;
mod remote;
mod runs;
mod sessions;

use std::{collections::HashSet, path::Path, time::Duration};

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

pub use attachments::{Attached, Discarded, Piece, unlink_uploads};
pub use jobs::{Added, Changed, Decided, Plan, RunNow};
pub use late_answers::{LateAnswer, LatePermission, LateRetry};
pub use messages::{Message, MessageEnd, Receipt, Said};
pub use programs::Program;
pub use projects::Removed;
pub use queue::TakeBack;
pub use recovery::{Reason, Recovery};
pub use remote::{Blocked, CopyHead, Pairing};
pub use runs::{Outcome, Retried, Run, RunChange, Target};
pub use sessions::{Details, Planned, Started};

/// Each step leads to the next version. A step that was once released is never
/// changed.
const STEPS: [&str; 9] = [
    include_str!("tables-1.sql"),
    include_str!("tables-2.sql"),
    include_str!("tables-3.sql"),
    include_str!("tables-4.sql"),
    include_str!("tables-5.sql"),
    include_str!("tables-6.sql"),
    include_str!("tables-7.sql"),
    include_str!("tables-8.sql"),
    include_str!("tables-9.sql"),
];

/// The new state of a session, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub state: SessionState,
    /// For the user. It is shown in the history.
    pub reason: Option<String>,
    /// The step that the run of this session takes at the same moment. Without
    /// it, the run follows the session.
    pub run: Option<Box<RunChange>>,
    pause_queue: bool,
}

impl Change {
    pub fn with_retry_files(mut self, files: Option<String>) -> Self {
        if let Some(run) = &mut self.run {
            run.retry_files = files;
        }
        self
    }

    pub fn to(state: SessionState) -> Self {
        Self {
            state,
            reason: None,
            run: None,
            pause_queue: false,
        }
    }

    pub fn because(state: SessionState, reason: impl Into<String>) -> Self {
        Self {
            reason: Some(reason.into()),
            ..Self::to(state)
        }
    }

    pub fn with_paused_queue(mut self) -> Self {
        self.pause_queue = true;
        self
    }

    pub fn with_run(mut self, run: RunChange) -> Self {
        self.run = Some(Box::new(run));
        self
    }
}

pub struct DaemonStore {
    db: Connection,
    unsaved_commands: HashSet<Id>,
    /// A deleted text can still be in the write-ahead file.
    text_left: bool,
    observer: Option<news::Observer>,
}

impl DaemonStore {
    pub fn open(file: &Path) -> Result<Self> {
        let db = file::open(file, &STEPS)?;
        // Perhaps the last daemon was killed before it could empty that file.
        let text_left = true;
        Ok(Self {
            db,
            text_left,
            unsaved_commands: HashSet::new(),
            observer: None,
        })
    }

    /// A second connection, so that reading a long history never waits for the
    /// disk. Changes are refused.
    pub fn open_to_read(file: &Path) -> Result<Self> {
        let db = file::open_to_read(file)?;
        let text_left = false;
        Ok(Self {
            db,
            text_left,
            unsaved_commands: HashSet::new(),
            observer: None,
        })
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
        if let Some(observer) = &self.observer {
            let (result, marks) = file::change(&mut self.db, safety, |db| {
                let result = work(db)?;
                Ok((result, news::marks(db)?))
            })?;
            if !marks.is_empty() {
                observer(marks);
            }
            Ok(result)
        } else {
            file::change(&mut self.db, safety, work)
        }
    }

    /// Makes several reads see the same version of the database.
    pub fn read_together<T>(&self, read: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let view = self.db.unchecked_transaction()?;
        let result = read(self)?;
        view.commit()?;
        Ok(result)
    }

    /// Call this again and again: a deleted text stays in the write-ahead file when
    /// somebody was just reading. Does nothing when there is none.
    pub fn clear_deleted_text(&mut self) -> Result<()> {
        if self.text_left {
            self.empty_log(Duration::ZERO)?;
        }
        Ok(())
    }

    fn empty_log(&mut self, patience: Duration) -> Result<()> {
        self.text_left = true;
        self.db.busy_timeout(patience)?;
        let empty = "PRAGMA wal_checkpoint(TRUNCATE)";
        let somebody_reads = self.db.query_row(empty, [], |row| row.get(0));
        self.db.busy_timeout(file::PATIENCE)?;
        self.text_left = somebody_reads?;
        Ok(())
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

/// Saves the state, and what it means for the run of this session. An entry in
/// the history is made only when it is new.
fn save_state(db: &Connection, key: i64, change: &Change, at: Moment) -> Result<()> {
    if change.pause_queue
        || matches!(
            change.state,
            SessionState::Failed | SessionState::Interrupted
        )
    {
        queue::set_paused(db, key, true)?;
    }
    if change.state != SessionState::NeedsYou && late_answers::pending(db, key)? {
        history::close_questions(db, key, at)?;
    }
    match &change.run {
        Some(run) => runs::change(db, key, run, at)?,
        None => runs::follow(db, key, change.state, at)?,
    }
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

/// Empty when the column is.
fn moment(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<Option<Moment>> {
    Ok(row.get::<_, Option<i64>>(column)?.map(Moment))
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

#[cfg(test)]
mod tests {
    use essorun_core::api::{Entry, JobResult, JobSettings, ProjectSettings};

    use super::*;

    /// Written by a daemon that knew no jobs yet: a session that was being sent
    /// a message, one with a waiting message, one that is ready, and one that is
    /// being deleted.
    const FILLED: &str = r#"
        INSERT INTO projects VALUES ('my-app', '{"name":"my-app","folder":"/projects/my-app",
            "main_branch":"main","copy":[".env"],"setup":null,"check":"npm test"}');
        INSERT INTO sessions (key, id, project, agent, title, state, deleting, created, changed,
            newest, durable, branch, workspace, tries, start_commit, conversation, settings) VALUES
            (1, '0000000000000001', 'my-app', 'codex', 'one', 'working', 0, 1, 2, 2, 2,
                'essorun/session/1', '/w/1', 1, 'abc', 'talk', '{"model":"small"}'),
            (2, '0000000000000002', 'my-app', 'codex', 'two', 'preparing', 0, 1, 3, 2, 2,
                'essorun/session/2', '/w/2', 0, NULL, NULL, '{}'),
            (3, '0000000000000003', 'my-app', 'claude-code', 'three', 'ready', 0, 1, 4, 3, 2,
                'essorun/session/3', '/w/3', 1, 'abc', 'talk', '{}'),
            (4, '0000000000000004', 'my-app', 'codex', 'four', 'ready', 1, 1, 5, 0, 0,
                'essorun/session/4', '/w/4', 1, 'abc', 'talk', '{}');
        INSERT INTO messages (id, session, text, state) VALUES
            ('0000000000000001', 1, 'one', 'sending'), ('0000000000000002', 2, 'two', 'waiting'),
            ('0000000000000003', 3, 'three', 'done');
        INSERT INTO entries VALUES
            (1, 1, 1, '{"user":{"text":"one"}}'),
            (1, 2, 1, '{"state":{"state":"working","reason":null}}'),
            (2, 1, 1, '{"user":{"text":"two"}}'),
            (2, 2, 1, '{"state":{"state":"preparing","reason":null}}'),
            (3, 1, 1, '{"user":{"text":"three"}}'),
            (3, 2, 1, '{"text":{"text":"done"}}'),
            (3, 3, 1, '{"state":{"state":"ready","reason":null}}');
        INSERT INTO deleted_sessions VALUES ('0000000000000005');
        INSERT INTO programs VALUES ('0000000000000001', 'boot', 123, 456);
    "#;

    #[test]
    fn a_command_is_remembered_on_disk_or_refused_in_memory() {
        use essorun_core::{
            command::{NotSaved, SeenCommands},
            keys::SigningKey,
        };

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let mut store = DaemonStore::open(&file).unwrap();
        let signer = SigningKey::random().signer();
        let saved = Id::random();
        let refused = Id::random();
        assert_eq!(store.remember(&saved, signer), Ok(true));
        store.db.pragma_update(None, "query_only", true).unwrap();
        assert_eq!(store.remember(&refused, signer), Err(NotSaved));
        store.db.pragma_update(None, "query_only", false).unwrap();
        assert_eq!(store.remember(&refused, signer), Ok(false));
        drop(store);
        let mut store = DaemonStore::open(&file).unwrap();
        assert_eq!(store.remember(&saved, signer), Ok(false));
        assert_eq!(store.remember(&refused, signer), Ok(true));
    }

    #[test]
    fn a_lost_command_counts_until_it_is_shown_and_a_running_one_after_that() {
        use essorun_core::{command::SeenCommands, keys::SigningKey};

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let signer = SigningKey::random().signer();
        let mut store = DaemonStore::open(&file).unwrap();
        let (lost, done, running) = (Id::random(), Id::random(), Id::random());
        store.remember(&lost, signer).unwrap();
        store.remember(&done, signer).unwrap();
        store.command_done(&done).unwrap();
        for _ in 0..2 {
            drop(store);
            store = DaemonStore::open(&file).unwrap();
            assert_eq!(store.lost_commands().unwrap(), 1);
        }
        store.remember(&running, signer).unwrap();
        store.lost_commands_shown().unwrap();
        assert_eq!(store.lost_commands().unwrap(), 1);
        store.lost_commands_shown().unwrap();
        assert_eq!(store.lost_commands().unwrap(), 0);
        for id in [lost, done, running] {
            assert_eq!(store.remember(&id, signer), Ok(false));
        }
    }

    #[test]
    fn remote_tables_upgrade_existing_sessions_and_track_state_changes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..1]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        let mut store = DaemonStore::open(&file).unwrap();
        let id = to_id("0000000000000003".into()).unwrap();
        let counter = |store: &DaemonStore| {
            store
                .db
                .query_row(
                    "SELECT copy_number FROM sessions WHERE id = ?",
                    [id.as_str()],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        };
        let first = counter(&store);
        assert!(first > 0);
        store.rename(&id, "new title").unwrap();
        assert_eq!(counter(&store), first + 1);
        drop(store);
        assert_eq!(counter(&DaemonStore::open(&file).unwrap()), first + 1);
    }

    #[test]
    fn step_five_adds_copy_records_to_older_sessions() {
        for version in [3, 4] {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("daemon.db");
            let old = file::open(&file, &STEPS[..3]).unwrap();
            old.execute_batch(FILLED).unwrap();
            drop(old);
            drop(file::open(&file, &STEPS[..version]).unwrap());
            let new = file::open(&file, &STEPS).unwrap();
            let records = new
            .query_row(
                "SELECT count(*) FROM sessions WHERE copy_sent_entry = 0 AND copy_sent_state = 0",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap();
            assert_eq!(records, 4);
            assert_eq!(
                new.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                    .unwrap(),
                9
            );
            let settings: String = new
                .query_row(
                    "SELECT project_settings FROM sessions WHERE key = 3",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                serde_json::from_str::<ProjectSettings>(&settings)
                    .unwrap()
                    .check
                    .as_deref(),
                Some("npm test")
            );
        }
    }

    #[test]
    fn step_six_preserves_ordinary_waiting_messages_and_counts_queue_changes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..3]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        drop(file::open(&file, &STEPS[..5]).unwrap());
        let mut store = DaemonStore::open(&file).unwrap();
        let session = to_id("0000000000000002".into()).unwrap();
        assert_eq!(
            store.session(&session).unwrap().unwrap().queue,
            Default::default()
        );
        let recovery = store.recover(Moment(10), &|_, _, _| "why".into()).unwrap();
        assert!(recovery.resume.contains(&session));
        let queued = Id::random();
        let before = store.session(&session).unwrap().unwrap().queue;
        let copy_number = |store: &DaemonStore| -> i64 {
            store
                .db
                .query_row(
                    "SELECT copy_number FROM sessions WHERE id = ?",
                    [session.as_str()],
                    |row| row.get(0),
                )
                .unwrap()
        };
        let copy = copy_number(&store);
        assert!(matches!(
            store.enqueue(&session, &queued, "later", &[], None, Moment(11)),
            Ok(Said::Queued { paused: false })
        ));
        let after = store.session(&session).unwrap().unwrap().queue;
        assert_eq!(after.waiting, 1);
        assert!(!after.paused && after.version > before.version);
        let recovery = store.recover(Moment(12), &|_, _, _| "why".into()).unwrap();
        assert!(recovery.resume.contains(&session));
        assert!(store.session(&session).unwrap().unwrap().queue.paused);
        assert!(copy_number(&store) > copy);
        let ordinary = store.take_message(&session, Moment(13)).unwrap().unwrap();
        assert!(!ordinary.receipt.queued);
        assert_eq!(ordinary.text, "two");
        assert_eq!(
            store.queue(&session, None).unwrap().unwrap().messages[0].id,
            queued
        );
    }

    #[test]
    fn step_seven_keeps_a_queued_message_from_version_six() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..3]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        let old = file::open(&file, &STEPS[..6]).unwrap();
        old.execute_batch(
            "INSERT INTO messages (id, session, text, state, queued_at)
                 VALUES ('0000000000000004', 3, 'queued before upgrade', 'waiting', 10);
             UPDATE sessions SET queue_paused = 1 WHERE key = 3;",
        )
        .unwrap();
        let snapshot = |db: &rusqlite::Connection| {
            db.query_row(
                "SELECT m.number, m.text, m.state, m.queued_at,
                        s.queue_paused, s.queue_version, s.copy_number
                 FROM messages m JOIN sessions s ON s.key = m.session
                 WHERE m.id = '0000000000000004'",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            )
            .unwrap()
        };
        let queued = snapshot(&old);
        drop(old);

        let store = DaemonStore::open(&file).unwrap();
        assert_eq!(
            store
                .db
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            9
        );
        // The state of a session now says its mode, so it gets a new number.
        let (number, text, state, at, paused, version, copy) = queued;
        let queued = (number, text, state, at, paused, version, copy + 1);
        assert_eq!(snapshot(&store.db), queued);
        let session = to_id("0000000000000003".into()).unwrap();
        let queue = store.queue(&session, None).unwrap().unwrap();
        assert_eq!(queue.messages.len(), 1);
        assert_eq!(queue.messages[0].id.as_str(), "0000000000000004");
    }

    #[test]
    fn taken_text_and_unused_files_expire_but_the_message_id_still_counts() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..1]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        let mut store = DaemonStore::open(&file).unwrap();
        let session = to_id("0000000000000001".into()).unwrap();
        let (message, request, upload) = (Id::random(), Id::random(), Id::random());
        store
            .db
            .execute(
                "INSERT INTO attachments(id, name, size, received, created, kind)
             VALUES (?1, 'notes.txt', 0, 0, 0, ?2)",
                params![
                    upload.as_str(),
                    to_json(&essorun_core::api::FileKind::File).unwrap()
                ],
            )
            .unwrap();
        let files = [upload.clone()];
        assert!(matches!(
            store.enqueue(&session, &message, "editable", &files, None, Moment(5)),
            Ok(Said::Queued { .. })
        ));
        let taken = store
            .take_back(&session, &request, &message, Moment(10))
            .unwrap();
        assert!(matches!(&taken, TakeBack::Taken(reply) if reply.files[0].id == upload));
        let next = Change::to(SessionState::Working);
        assert!(matches!(
            store.say(&session, &message, "editable", &files, &next, Moment(11)),
            Ok(Said::Again)
        ));
        assert!(matches!(
            store.enqueue(&session, &message, "different", &files, None, Moment(11)),
            Ok(Said::IdInUse)
        ));
        store.expire_removed_messages(Moment(86_400_009)).unwrap();
        assert_eq!(
            store
                .take_back(&session, &request, &message, Moment(86_400_009))
                .unwrap(),
            taken
        );
        store.expire_removed_messages(Moment(86_400_010)).unwrap();
        assert_eq!(store.discarded_uploads().unwrap().len(), 1);
        assert_eq!(
            store
                .take_back(&session, &request, &message, Moment(86_400_011))
                .unwrap(),
            TakeBack::Gone
        );
        assert!(matches!(
            store.enqueue(
                &session,
                &message,
                "different",
                &[],
                None,
                Moment(86_400_012)
            ),
            Ok(Said::Again)
        ));
        assert!(
            store
                .queue(&session, None)
                .unwrap()
                .unwrap()
                .messages
                .is_empty()
        );
    }

    #[test]
    fn cancelled_queue_text_and_unused_files_expire_but_the_message_id_still_counts() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..1]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        let mut store = DaemonStore::open(&file).unwrap();
        let session = to_id("0000000000000003".into()).unwrap();
        let (message, seen, reused) = (Id::random(), Id::random(), Id::random());
        let (upload, kept, reclaimed) = (Id::random(), Id::random(), Id::random());
        for id in [&upload, &kept, &reclaimed] {
            store
                .db
                .execute(
                    "INSERT INTO attachments(id, name, size, received, created, kind)
                 VALUES (?1, 'notes.txt', 0, 0, 0, ?2)",
                    params![
                        id.as_str(),
                        to_json(&essorun_core::api::FileKind::File).unwrap()
                    ],
                )
                .unwrap();
        }
        store
            .enqueue(
                &session,
                &seen,
                "in history",
                std::slice::from_ref(&kept),
                None,
                Moment(5),
            )
            .unwrap();
        let first = store.take_message(&session, Moment(6)).unwrap().unwrap();
        store.give_back(&first.receipt).unwrap();
        let files = [upload, reclaimed.clone()];
        assert!(matches!(
            store.enqueue(
                &session,
                &message,
                "cancelled text",
                &files,
                None,
                Moment(7)
            ),
            Ok(Said::Queued { .. })
        ));
        let next = Change::to(SessionState::Ready);
        store
            .drop_waiting(&session, &next, Moment(10), false)
            .unwrap();
        let text = |store: &DaemonStore, id: &Id| -> String {
            store
                .db
                .query_row(
                    "SELECT text FROM messages WHERE id = ?",
                    [id.as_str()],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert!(matches!(
            store.enqueue(
                &session,
                &reused,
                "new message",
                &[reclaimed],
                None,
                Moment(11)
            ),
            Ok(Said::Queued { .. })
        ));
        assert!(matches!(
            store.enqueue(
                &session,
                &message,
                "cancelled text",
                &files,
                None,
                Moment(12)
            ),
            Ok(Said::Again)
        ));
        store.expire_removed_messages(Moment(86_400_009)).unwrap();
        assert_eq!(text(&store, &message), "cancelled text");
        assert!(store.discarded_uploads().unwrap().is_empty());
        store.expire_removed_messages(Moment(86_400_010)).unwrap();
        assert_eq!(text(&store, &message), "");
        assert_eq!(text(&store, &seen), "in history");
        assert_eq!(attachments::for_message(&store.db, &seen).unwrap().len(), 1);
        assert_eq!(
            attachments::for_message(&store.db, &reused).unwrap().len(),
            1
        );
        assert_eq!(store.discarded_uploads().unwrap().len(), 1);
        assert!(matches!(
            store.enqueue(
                &session,
                &message,
                "different",
                &[],
                None,
                Moment(86_400_011)
            ),
            Ok(Said::Again)
        ));
    }

    #[test]
    fn a_database_of_step_two_keeps_old_sessions_in_worktrees() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..2]).unwrap();
        old.execute_batch(FILLED).unwrap();
        assert!(old.prepare("SELECT new_worktree FROM sessions").is_err());
        drop(old);
        let store = DaemonStore::open(&file).unwrap();
        let all = store.sessions(false).unwrap();
        assert!(all.len() == 3 && all.iter().all(|one| one.new_worktree));
    }

    /// From version 7, which every daemon had before the user could choose a mode.
    #[test]
    fn step_eight_keeps_the_mode_that_every_old_session_and_job_had() {
        use essorun_core::{api::RunState, permission::Permission};

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let first = file::open(&file, &STEPS[..1]).unwrap();
        first.execute_batch(FILLED).unwrap();
        drop(first);
        let old = file::open(&file, &STEPS[..7]).unwrap();
        let job = r#"{"id":"000000000000000a","name":"nightly","project":"my-app",
            "agent":"claude-code","message":"work","settings":{"model":"small"},
            "schedule":{"repeat":{"daily":{"time":"07:15"}},"zone":"Europe/Berlin"},
            "result":"commit","check":false}"#;
        old.execute(
            "INSERT INTO jobs (id, name, project, settings, next)
             VALUES ('000000000000000a', 'nightly', 'my-app', ?, 20)",
            [job],
        )
        .unwrap();
        old.execute(
            "INSERT INTO runs (id, job, created, state, session, settings)
             VALUES ('0000000000000003', '000000000000000a', 0, 'interrupted', 3, ?)",
            [job],
        )
        .unwrap();
        let numbers = |db: &Connection| -> Vec<(i64, i64, i64)> {
            let sql = "SELECT copy_number, copy_sent_state, changed FROM sessions ORDER BY key";
            let mut all = db.prepare(sql).unwrap();
            let all = all.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
            all.unwrap().map(Result::unwrap).collect()
        };
        old.execute("UPDATE sessions SET copy_sent_state = copy_number", [])
            .unwrap();
        let before = numbers(&old);
        drop(old);

        for _ in 0..2 {
            let store = DaemonStore::open(&file).unwrap();
            // The text of a state is new, so its number is new too, and only once.
            let after = numbers(&store.db);
            assert_eq!(before.len(), after.len());
            for (old, new) in before.iter().zip(&after) {
                assert_eq!((old.0 + 1, old.1, old.2), *new);
            }
            let modes = |store: &DaemonStore| -> Vec<(String, Option<Permission>)> {
                let all = store.sessions(false).unwrap().into_iter();
                all.map(|one| (one.title, one.permission)).collect()
            };
            assert_eq!(
                modes(&store),
                [
                    ("three".into(), Some(Permission::AcceptEdits)),
                    ("two".into(), Some(Permission::Ask)),
                    ("one".into(), Some(Permission::Ask)),
                ]
            );
            let jobs = store.jobs().unwrap();
            assert_eq!(jobs[0].job.permission, None);
            assert_eq!(jobs[0].job.mode(), Permission::AcceptEdits);
            assert_eq!(jobs[0].next, Some(Moment(20)));
            assert_eq!(jobs[0].last_runs[0].state, RunState::Interrupted);
            let id = to_id("0000000000000003".into()).unwrap();
            let details = store.details(&id).unwrap().unwrap();
            assert!(!details.permission_by_phone);
            assert_eq!(details.info.settings.len(), 0);
            let kept: Option<String> = store
                .db
                .query_row("SELECT permission FROM sessions WHERE key = 3", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(kept, None, "the user never chose it");
        }
    }

    #[test]
    fn in_step_nine_the_user_has_seen_all_runs_that_ended_before() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let first = file::open(&file, &STEPS[..1]).unwrap();
        first.execute_batch(FILLED).unwrap();
        drop(first);
        let old = file::open(&file, &STEPS[..8]).unwrap();
        let job = r#"{"id":"000000000000000a","name":"nightly","project":"my-app",
            "agent":"codex","message":"work",
            "schedule":{"repeat":{"daily":{"time":"07:15"}},"zone":"Europe/Berlin"},
            "result":"commit","check":false}"#;
        old.execute(
            "INSERT INTO jobs (id, name, project, settings)
             VALUES ('000000000000000a', 'nightly', 'my-app', ?)",
            [job],
        )
        .unwrap();
        old.execute_batch(
            "INSERT INTO runs (id, job, created, ended, state) VALUES
                ('0000000000000011', '000000000000000a', 0, 1, 'finished'),
                ('0000000000000012', '000000000000000a', 0, 1, 'interrupted'),
                ('0000000000000013', '000000000000000a', 0, 1, 'failed'),
                ('0000000000000014', '000000000000000a', 0, NULL, 'working');",
        )
        .unwrap();
        drop(old);

        for _ in 0..2 {
            let store = DaemonStore::open(&file).unwrap();
            let job = store.jobs().unwrap().remove(0);
            let seen: Vec<bool> = job.last_runs.iter().map(|run| run.seen).collect();
            assert_eq!(seen, [false, true, true, true]);
            // Only the one that still waits for the user.
            assert_eq!((job.unseen.len(), job.unseen_count), (1, 1));
            assert_eq!(job.unseen[0].id.as_str(), "0000000000000012");
        }
    }

    /// A damaged or newer word must not become a mode that nobody chose.
    #[test]
    fn an_unknown_mode_is_an_error_and_no_other_mode() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let first = file::open(&file, &STEPS[..1]).unwrap();
        first.execute_batch(FILLED).unwrap();
        drop(first);
        let store = DaemonStore::open(&file).unwrap();
        store
            .db
            .execute("UPDATE sessions SET permission = 'plan' WHERE key = 3", [])
            .unwrap();
        let id = to_id("0000000000000003".into()).unwrap();
        assert!(matches!(store.session(&id), Err(Error::Unreadable)));
    }

    #[test]
    fn a_database_without_jobs_is_brought_to_the_newest_version() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("daemon.db");
        let old = file::open(&file, &STEPS[..1]).unwrap();
        old.execute_batch(FILLED).unwrap();
        drop(old);
        let old = file::open(&file, &STEPS[..3]).unwrap();
        let run = Id::random();
        old.execute(
            "INSERT INTO runs (id, job, created, ended, state, session)
             VALUES (?1, ?1, 0, 1, 'failed', 3)",
            [run.as_str()],
        )
        .unwrap();
        drop(old);

        let id = |number: u8| Id::try_from(format!("{number:016}")).unwrap();
        let mut store = DaemonStore::open(&file).unwrap();
        let all = store.sessions(false).unwrap();
        let titles: Vec<&str> = all.iter().map(|one| one.title.as_str()).collect();
        assert_eq!(titles, ["three", "two", "one"]);
        assert_eq!(all[0].run.as_ref(), Some(&run));
        assert!(all[1..].iter().all(|one| one.run.is_none()));
        let record: Option<String> = store
            .db
            .query_row(
                "SELECT retry_files FROM runs WHERE id = ?",
                [run.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(record, None);
        let entries = |store: &DaemonStore, number| -> Vec<Entry> {
            store.read(&id(number), 0, 100).unwrap().unwrap().1
        };
        assert_eq!(entries(&store, 3).len(), 3);
        assert_eq!(store.programs("boot").unwrap()[0].pid, 123);
        let project: ProjectSettings = store.project("my-app").unwrap().unwrap();
        assert_eq!(project.check.as_deref(), Some("npm test"));
        assert_eq!(store.details(&id(2)).unwrap().unwrap().project, project);

        // The rules for messages are the same as before.
        let recovery = store.recover(Moment(10), &|_, _, _| "why".into()).unwrap();
        assert_eq!(
            (recovery.resume, recovery.delete),
            (vec![id(2)], vec![id(4)])
        );
        let state = store.session(&id(1)).unwrap().unwrap().state;
        assert_eq!(state, SessionState::Interrupted);
        let message = store.take_message(&id(2), Moment(11)).unwrap().unwrap();
        assert_eq!(message.text, "two");

        let job = JobSettings {
            id: Id::random(),
            name: "nightly".into(),
            project: "my-app".into(),
            agent: "codex".into(),
            message: "work".into(),
            settings: Default::default(),
            schedule: serde_json::from_str(
                r#"{"repeat":{"daily":{"time":"07:15"}},"zone":"Europe/Berlin"}"#,
            )
            .unwrap(),
            result: JobResult::Commit,
            check: false,
            permission: None,
        };
        assert!(matches!(
            store.add_job(&job, false, Moment(0)),
            Ok(Added::New(_))
        ));

        // An older daemon must not touch it any more.
        drop(store);
        assert!(matches!(file::open(&file, &STEPS[..1]), Err(Error::TooNew)));
    }
}
