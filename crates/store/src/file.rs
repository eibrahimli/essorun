//! Opening a database file and bringing its tables to the newest version.

use std::{
    fs::OpenOptions, io, os::unix::fs::OpenOptionsExt, path::Path, sync::Mutex, time::Duration,
};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::{Error, Result};

/// How long to wait when the other connection is just writing.
pub const PATIENCE: Duration = Duration::from_secs(5);
/// A write-ahead file that grew larger is made small again.
const LARGEST_LOG: i64 = 16 * 1024 * 1024;

/// How sure we must be that a change survives a power cut. Both kinds survive
/// the end of our own program, also with `kill -9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Safety {
    /// It is on the disk before we go on.
    OnDisk,
    /// The system writes it within a few seconds. A power cut can lose the last
    /// changes, but never the order of them.
    Soon,
}

/// Opens or creates the file. Only the user can read it. `steps` are the SQL
/// commands that lead from one version of the tables to the next one.
pub fn open(file: &Path, steps: &[&str]) -> Result<Connection> {
    let mut db = connect(file, true)?;
    db.busy_timeout(PATIENCE)?;
    upgrade_possible(&db, steps)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "journal_size_limit", LARGEST_LOG)?;
    db.pragma_update(None, "foreign_keys", true)?;
    // A deleted text is overwritten and not only forgotten.
    db.pragma_update(None, "secure_delete", true)?;
    // On the Mac, a normal "write this to the disk" is only a wish.
    db.pragma_update(None, "fullfsync", true)?;
    db.pragma_update(None, "checkpoint_fullfsync", true)?;
    db.pragma_update(None, "synchronous", "FULL")?;
    upgrade(&mut db, steps)?;
    Ok(db)
}

/// A second connection that can only read. The file must exist already.
pub fn open_to_read(file: &Path) -> Result<Connection> {
    let db = connect(file, false)?;
    db.busy_timeout(PATIENCE)?;
    db.pragma_update(None, "query_only", true)?;
    Ok(db)
}

fn connect(file: &Path, create: bool) -> Result<Connection> {
    // Finish creating and closing the file before another connection in this process opens it.
    static CREATING: Mutex<()> = Mutex::new(());
    let _creating = CREATING.lock().expect("database creation lock");
    if create {
        // SQLite copies these permissions to its extra files. Opening an existing
        // file here could drop POSIX locks held by another connection in this process.
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(file)
        {
            Ok(file) => drop(file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Error::Open(error)),
        }
    }
    let flags = OpenFlags::default() - OpenFlags::SQLITE_OPEN_CREATE;
    Ok(Connection::open_with_flags(file, flags)?)
}

fn version(db: &Connection) -> Result<usize> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    usize::try_from(version).map_err(|_| Error::Unreadable)
}

fn upgrade_possible(db: &Connection, steps: &[&str]) -> Result<()> {
    if version(db)? > steps.len() {
        return Err(Error::TooNew);
    }
    Ok(())
}

fn upgrade(db: &mut Connection, steps: &[&str]) -> Result<()> {
    for (number, step) in (1i64..).zip(steps).skip(version(db)?) {
        change(db, Safety::OnDisk, |change| {
            change.execute_batch(step)?;
            change.pragma_update(None, "user_version", number)?;
            Ok(())
        })?;
    }
    Ok(())
}

/// Runs one change. When it fails, everything is as it was before.
pub fn change<T>(
    db: &mut Connection,
    safety: Safety,
    work: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let word = match safety {
        Safety::OnDisk => "FULL",
        Safety::Soon => "NORMAL",
    };
    db.pragma_update(None, "synchronous", word)?;
    let change = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = work(&change)?;
    change.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "CREATE TABLE one (a TEXT) STRICT; INSERT INTO one VALUES ('kept');";

    #[test]
    fn a_second_writer_keeps_the_first_writers_lock() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("test.db");
        let _first = open(&file, &[FIRST]).unwrap();
        drop(open(&file, &[FIRST]).unwrap());

        let wal = folder.path().join("test.db-wal");
        assert!(wal.exists());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "file::tests::read_store_database", "--ignored"])
            .env("ESSORUN_TEST_STORE_DB", &file)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(wal.exists(), "the reader removed the WAL");
    }

    #[test]
    #[ignore = "runs in a second process"]
    fn read_store_database() {
        use nix::{
            fcntl::{FcntlArg, fcntl},
            libc,
        };

        let path = std::env::var_os("ESSORUN_TEST_STORE_DB").unwrap();
        let db = Connection::open(&path).unwrap();
        let value: String = db
            .query_row("SELECT a FROM one", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "kept");
        drop(db);

        // Check the database lock itself even when SQLite can fall back to SHM locks.
        let file = std::fs::File::open(path).unwrap();
        let mut lock = libc::flock {
            l_type: libc::F_WRLCK as _,
            l_whence: libc::SEEK_SET as _,
            l_start: 0,
            l_len: 0,
            l_pid: 0,
        };
        fcntl(&file, FcntlArg::F_GETLK(&mut lock)).unwrap();
        assert_eq!(
            i64::from(lock.l_type),
            i64::from(libc::F_RDLCK),
            "first writer lost its SQLite lock"
        );
    }

    #[test]
    fn an_older_database_gets_only_the_missing_steps() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("test.db");
        drop(open(&file, &[FIRST]).unwrap());
        let second = "ALTER TABLE one ADD COLUMN b TEXT;";
        for _ in 0..2 {
            let db = open(&file, &[FIRST, second]).unwrap();
            let read = |row: &rusqlite::Row<'_>| row.get::<_, String>(0);
            let kept = db.query_row("SELECT a FROM one WHERE b IS NULL", [], read);
            assert_eq!(kept.unwrap(), "kept");
        }
        assert!(matches!(open(&file, &[FIRST]), Err(Error::TooNew)));
    }

    #[test]
    fn a_step_that_fails_leaves_the_old_version() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("test.db");
        let broken = "CREATE TABLE two (a TEXT) STRICT; this is not SQL;";
        assert!(open(&file, &[FIRST, broken]).is_err());
        let db = open(&file, &[FIRST]).unwrap();
        assert_eq!(version(&db).unwrap(), 1);
        assert!(db.prepare("SELECT * FROM two").is_err());
    }
}
