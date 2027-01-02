//! All SQLite access. Each write finishes before the server replies.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

use essorun_connection::{Problem, door::DoorUpdate, limits as wire, put_part, tls};
use essorun_core::{
    address::DoorKey,
    api::Moment,
    entry::{Kind, SealedEntry},
    envelope::SessionEnvelope,
    id::Id,
    members::ServerState,
};
use rusqlite::{Connection, Error, ErrorCode, OptionalExtension, Transaction, params};
use zeroize::Zeroizing;

use crate::{limits, locked::Identity};

const STEPS: &[&str] = &[
    "
    CREATE TABLE members (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        bytes BLOB NOT NULL
    ) STRICT;
    CREATE TABLE settings (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        restoring INTEGER NOT NULL
    ) STRICT;
    INSERT INTO settings VALUES (1, 0);
    CREATE TABLE machine_owners (
        machine TEXT NOT NULL UNIQUE, signer BLOB NOT NULL UNIQUE,
        PRIMARY KEY (machine, signer)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE confirmations (
        member TEXT PRIMARY KEY, bytes BLOB NOT NULL
    ) STRICT, WITHOUT ROWID;
    ",
    "
    CREATE TABLE sessions (
        machine TEXT, session TEXT,
        tip BLOB, tip_key BLOB, state_number BLOB, state_key BLOB,
        PRIMARY KEY (machine, session)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE envelopes (
        machine TEXT, session TEXT, key BLOB, bytes BLOB NOT NULL,
        PRIMARY KEY (machine, session, key),
        FOREIGN KEY (machine, session) REFERENCES sessions ON DELETE CASCADE
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE entries (
        machine TEXT, session TEXT, number BLOB, bytes BLOB NOT NULL,
        PRIMARY KEY (machine, session, number),
        FOREIGN KEY (machine, session) REFERENCES sessions ON DELETE CASCADE
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE states (
        machine TEXT, session TEXT, bytes BLOB NOT NULL,
        PRIMARY KEY (machine, session),
        FOREIGN KEY (machine, session) REFERENCES sessions ON DELETE CASCADE
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE deleted (
        machine TEXT, session TEXT, PRIMARY KEY (machine, session)
    ) STRICT, WITHOUT ROWID;
    ",
    "
    CREATE TABLE phone_refreshes (signer BLOB NOT NULL, used_at INTEGER NOT NULL) STRICT;
    CREATE INDEX phone_refreshes_by_time ON phone_refreshes(used_at);
    ",
    "
    CREATE TABLE locked_connection (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        private_key BLOB NOT NULL,
        door_key BLOB NOT NULL CHECK (length(door_key) = 16),
        revision INTEGER NOT NULL CHECK (revision > 0)
    ) STRICT;
    ",
    // Older notes cannot say whether the server once had a copy. Keep them.
    "
    ALTER TABLE deleted ADD COLUMN unseen INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX deleted_unseen ON deleted(machine) WHERE unseen = 1;
    ",
];

pub(crate) struct Db {
    db: Connection,
    folder: PathBuf,
    cleanup_pending: bool,
}

fn io_error(error: Error) -> io::Error {
    io::Error::other(match error.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => "The server disk is full.",
        _ => "The server could not open or upgrade its database.",
    })
}

const KEY_CHANGE_BUSY: &str =
    "Close sqlite3 or any other program using server.db or server-key.db, then try again.";

fn key_change_error(error: Error) -> io::Error {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            io::Error::other(KEY_CHANGE_BUSY)
        }
        _ => io_error(error),
    }
}

fn marker_error(error: Error) -> io::Error {
    io::Error::other(match error.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => "The server disk is full. Could not write server-key.db.",
        _ => "Could not read server-key.db, the server key marker.",
    })
}

fn problem(error: Error) -> Problem {
    match error.sqlite_error_code() {
        Some(ErrorCode::DiskFull) => Problem::DiskFull,
        Some(ErrorCode::ConstraintViolation) => Problem::Invalid,
        _ => Problem::Storage,
    }
}

/// Gives a piece of the reserve back to the disk. `false` when nothing is left.
fn shorten(reserve: &Path) -> bool {
    let Ok(left) = fs::metadata(reserve).map(|file| file.len()) else {
        return false;
    };
    left > 0
        && OpenOptions::new()
            .write(true)
            .open(reserve)
            .and_then(|file| file.set_len(left.saturating_sub(limits::RESERVE_PIECE)))
            .is_ok()
}

impl Db {
    pub fn open(folder: &Path) -> io::Result<Self> {
        let path = folder.join("server.db");
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other(
                "The server database must be a regular file.",
            ));
        }
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        // Closing this file after SQLite opens it would drop SQLite's POSIX locks.
        drop(file);
        Self::connect(folder)
    }

    // Test fixtures can connect to an already open database without a raw file handle.
    pub(super) fn connect(folder: &Path) -> io::Result<Self> {
        let mut db = Connection::open(folder.join("server.db")).map_err(io_error)?;
        db.busy_timeout(limits::DB_WAIT).map_err(io_error)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(io_error)?;
        let version = usize::try_from(version).unwrap_or(usize::MAX);
        if version > STEPS.len() {
            return Err(io::Error::other(
                "This database needs a newer server program.",
            ));
        }
        db.pragma_update(None, "journal_mode", "WAL")
            .map_err(io_error)?;
        db.pragma_update(None, "journal_size_limit", limits::WAL_BYTES)
            .map_err(io_error)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(io_error)?;
        db.pragma_update(None, "fullfsync", true)
            .map_err(io_error)?;
        db.pragma_update(None, "checkpoint_fullfsync", true)
            .map_err(io_error)?;
        db.pragma_update(None, "foreign_keys", true)
            .map_err(io_error)?;
        db.pragma_update(None, "secure_delete", false)
            .map_err(io_error)?;
        for (index, step) in STEPS.iter().enumerate().skip(version) {
            let tx = db.transaction().map_err(io_error)?;
            tx.execute_batch(step).map_err(io_error)?;
            tx.pragma_update(None, "user_version", (index + 1) as i64)
                .map_err(io_error)?;
            tx.commit().map_err(io_error)?;
        }
        let this = Self {
            db,
            folder: folder.into(),
            cleanup_pending: true,
        };
        this.prepare_reserve();
        this.private_key()?;
        Ok(this)
    }

    pub fn load(&self) -> io::Result<(Option<ServerState>, bool)> {
        let bytes: Option<Vec<u8>> = self
            .db
            .query_row("SELECT bytes FROM members", [], |row| row.get(0))
            .optional()
            .map_err(io_error)?;
        let state = bytes
            .as_deref()
            .map(ServerState::from_bytes)
            .transpose()
            .map_err(|_| io::Error::other("The saved list of devices cannot be read."))?;
        let restoring = self
            .db
            .query_row("SELECT restoring FROM settings", [], |row| row.get(0))
            .map_err(io_error)?;
        Ok((state, restoring))
    }

    pub fn private_key(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        let saved = self
            .db
            .query_row(
                "SELECT private_key FROM locked_connection WHERE singleton = 1",
                [],
                |row| row.get::<_, Vec<u8>>(0).map(Zeroizing::new),
            )
            .optional()
            .map_err(io_error)?;
        if let Some(key) = saved {
            return Ok(key);
        }
        // Both keys become usable only after one SQLite commit. The server
        // holds the folder lock for this entire initialization.
        let key = tls::generate_private_key()?;
        let door = DoorKey::random().to_secret_bytes();
        self.db
            .execute(
                "INSERT INTO locked_connection VALUES (1, ?1, ?2, 1)",
                params![key.as_slice(), door.as_slice()],
            )
            .map_err(io_error)?;
        Ok(key)
    }

    pub fn door(&self) -> io::Result<DoorUpdate> {
        self.db
            .query_row(
                "SELECT revision, door_key FROM locked_connection WHERE singleton = 1",
                [],
                |row| {
                    let revision: i64 = row.get(0)?;
                    let key: [u8; 16] = row.get(1)?;
                    Ok(DoorUpdate {
                        revision: revision as u64,
                        key: DoorKey::from_bytes(key),
                    })
                },
            )
            .map_err(io_error)
    }

    pub fn load_identity(&mut self) -> io::Result<Option<Identity>> {
        let path = self.folder.join("server-key.db");
        let unreadable = |error: io::Error| {
            io::Error::new(
                error.kind(),
                format!("Could not read server-key.db. {error}"),
            )
        };
        let marker = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&path)
            .map_err(unreadable)?;
        if !marker.metadata().map_err(unreadable)?.is_file() {
            return Err(io::Error::other(
                "The server key marker server-key.db must be a regular file.",
            ));
        }
        // Closing another descriptor after SQLite opens the file would release
        // SQLite's process-wide locks on the marker as well.
        drop(marker);
        let path = path.canonicalize().map_err(unreadable)?;
        self.db
            .execute(
                "ATTACH DATABASE CAST(?1 AS TEXT) AS server_key",
                [path.as_os_str().as_bytes()],
            )
            .map_err(marker_error)?;
        self.db
            .execute_batch(
                "PRAGMA server_key.journal_mode = DELETE;
                 PRAGMA server_key.synchronous = EXTRA;
                 CREATE TABLE IF NOT EXISTS server_key.marker (
                     singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                     pin BLOB NOT NULL CHECK (length(pin) = 16)
                 ) STRICT;",
            )
            .map_err(marker_error)?;
        let pin: Option<[u8; 16]> = self
            .db
            .query_row("SELECT pin FROM server_key.marker", [], |row| row.get(0))
            .optional()
            .map_err(marker_error)?;
        let Some(pin) = pin else {
            // A database alone could be a backup of an already retired key.
            let has_devices: bool = self
                .db
                .query_row("SELECT EXISTS (SELECT 1 FROM members)", [], |row| {
                    row.get(0)
                })
                .map_err(io_error)?;
            let (identity, _) = self.replace_identity()?;
            if has_devices {
                crate::log(format_args!(
                    "The server made new keys because server-key.db had no saved key. All devices need the new server line from essorun-server address."
                ));
            }
            return Ok(Some(identity));
        };
        let identity = Identity::from_private_key(&self.private_key()?)?;
        Ok((identity.pin.to_bytes() == pin).then_some(identity))
    }

    pub fn replace_identity(&mut self) -> io::Result<(Identity, DoorUpdate)> {
        let private = tls::generate_private_key()?;
        let identity = Identity::from_private_key(&private)?;
        let door = DoorUpdate {
            revision: 1,
            key: DoorKey::random(),
        };
        let bytes = door.key.to_secret_bytes();
        // SQLite uses one commit for attached files in rollback journal mode.
        // WAL would commit the marker and the keys independently after a crash.
        let saved = (|| {
            for statement in [
                "PRAGMA main.journal_mode = DELETE",
                "PRAGMA server_key.journal_mode = DELETE",
            ] {
                let mode: String = self
                    .db
                    .query_row(statement, [], |row| row.get(0))
                    .map_err(key_change_error)?;
                if mode != "delete" {
                    return Err(io::Error::other(KEY_CHANGE_BUSY));
                }
            }
            self.db
                .pragma_update(None, "synchronous", "EXTRA")
                .map_err(key_change_error)?;
            let tx = self.db.transaction().map_err(key_change_error)?;
            tx.execute(
                "UPDATE main.locked_connection SET private_key = ?1, door_key = ?2, revision = 1
                 WHERE singleton = 1",
                params![private.as_slice(), bytes.as_slice()],
            )
            .map_err(key_change_error)?;
            tx.execute(
                "INSERT OR REPLACE INTO server_key.marker VALUES (1, ?1)",
                [identity.pin.to_bytes().as_slice()],
            )
            .map_err(key_change_error)?;
            #[cfg(test)]
            test_cut("server-key/before-commit");
            tx.commit().map_err(|error| {
                // Removing the shared journal commits both files. A later
                // directory sync can still fail. Stop the workers and let
                // SQLite recover before serving any identity again.
                assert!(
                    error.sqlite_error_code() != Some(ErrorCode::SystemIoFailure),
                    "Server key commit encountered an I/O error. Restart to recover the database."
                );
                key_change_error(error)
            })?;
            #[cfg(test)]
            test_cut("server-key/after-commit");
            Ok::<(), io::Error>(())
        })();
        // Failure to switch journal modes after a commit cannot undo the keys.
        if self
            .db
            .execute_batch("PRAGMA main.journal_mode = WAL; PRAGMA main.synchronous = FULL;")
            .is_err()
        {
            crate::log(format_args!(
                "Could not switch the server database back to WAL mode."
            ));
        }
        saved?;
        Ok((identity, door))
    }

    pub fn rotate_door(&self) -> io::Result<DoorUpdate> {
        let key = DoorKey::random();
        let bytes = key.to_secret_bytes();
        let transaction = self.db.unchecked_transaction().map_err(io_error)?;
        let revision: i64 = transaction
            .query_row(
                "UPDATE locked_connection SET door_key = ?1, revision = revision + 1
             WHERE singleton = 1 RETURNING revision",
                [bytes.as_slice()],
                |row| row.get(0),
            )
            .map_err(io_error)?;
        transaction.commit().map_err(io_error)?;
        Ok(DoorUpdate {
            revision: revision as u64,
            key,
        })
    }

    fn free(&self) -> Option<u64> {
        self.disk_space().map(|(free, _)| free)
    }

    #[allow(clippy::useless_conversion)]
    fn disk_space(&self) -> Option<(u64, u64)> {
        let disk = nix::sys::statvfs::statvfs(&self.folder).ok()?;
        let block = u64::from(disk.fragment_size());
        Some((
            block.saturating_mul(u64::from(disk.blocks_available())),
            block.saturating_mul(u64::from(disk.blocks())),
        ))
    }

    fn reserve_path(&self) -> PathBuf {
        self.folder.join("reserve")
    }

    fn prepare_reserve(&self) {
        let path = self.reserve_path();
        let left = fs::metadata(&path).map_or(0, |file| file.len());
        if left == limits::DISK_RESERVE {
            return;
        }
        let (free, total) = self.disk_space().unwrap_or_default();
        if free < limits::disk_floor(total) + limits::DISK_RESERVE {
            return;
        }
        let result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)?;
            let zeros = [0; limits::RESERVE_CHUNK];
            for _ in 0..limits::DISK_RESERVE / zeros.len() as u64 {
                file.write_all(&zeros)?;
            }
            file.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
    }

    fn wal_bytes(&self) -> Result<u64, Problem> {
        match fs::metadata(self.folder.join("server.db-wal")) {
            Ok(file) => Ok(file.len()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(_) => Err(Problem::Storage),
        }
    }

    fn trim_wal(&self) -> Result<u64, Problem> {
        let wal = self.wal_bytes()?;
        let limit = limits::WAL_BYTES as u64;
        if wal >= limit || (wal > 0 && self.free().unwrap_or(0) < limit) {
            // A backup may hold a read transaction. Never wait for it with
            // the service lock held.
            self.db
                .busy_timeout(std::time::Duration::ZERO)
                .map_err(problem)?;
            let result = self
                .db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            self.db.busy_timeout(limits::DB_WAIT).map_err(problem)?;
            // A full disk can prevent writing the checkpoint back to the
            // database. Check the actual WAL size below and let a critical
            // change use the reserve if the WAL still has room.
            if let Err(error) = result
                && error.sqlite_error_code() != Some(ErrorCode::DiskFull)
            {
                return Err(problem(error));
            }
        }
        self.wal_bytes()
    }

    fn room_in_wal(&self, bytes: usize, ceiling: u64) -> Result<u64, Problem> {
        let wal = self.trim_wal()?;
        if wal.saturating_add(bytes as u64) >= ceiling {
            return Err(Problem::DiskFull);
        }
        Ok(wal)
    }

    fn room_for_copy(&self, bytes: usize) -> Result<(), Problem> {
        let wal = self.room_in_wal(bytes, limits::COPY_WAL_LIMIT)?;
        // Until a checkpoint succeeds these bytes can occupy both files.
        let (free, total) = self.disk_space().unwrap_or_default();
        let disk = free.saturating_sub(wal);
        let pragma = |name| {
            self.db
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                .map_err(problem)
                .and_then(|value| u64::try_from(value).map_err(|_| Problem::Storage))
        };
        let reusable = pragma("freelist_count")?.saturating_mul(pragma("page_size")?);
        let bytes = bytes as u64;
        if disk
            .saturating_sub(limits::disk_floor(total))
            .saturating_add(reusable)
            < bytes
            || disk < bytes.saturating_add(limits::WAL_ROOM)
        {
            return Err(Problem::DiskFull);
        }
        self.prepare_reserve();
        Ok(())
    }

    fn change<T>(
        &mut self,
        critical: bool,
        operation: impl Fn(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, Problem> {
        let reserve = self.reserve_path();
        let mut apply = || -> rusqlite::Result<T> {
            let tx = self.db.transaction()?;
            let result = operation(&tx)?;
            tx.commit()?;
            Ok(result)
        };
        let mut result = apply();
        while critical
            && result
                .as_ref()
                .is_err_and(|error| error.sqlite_error_code() == Some(ErrorCode::DiskFull))
            && shorten(&reserve)
        {
            result = apply();
        }
        result.map_err(problem)
    }

    pub fn close_for_restore(&mut self) -> Result<(), Problem> {
        self.change(true, |tx| {
            tx.execute("UPDATE settings SET restoring = 1", [])?;
            Ok(())
        })
    }

    pub fn save_members(
        &mut self,
        state: &ServerState,
        open: bool,
        reset: bool,
    ) -> Result<(), Problem> {
        self.write_members(state, open, reset, false)
    }

    pub fn save_link(
        &mut self,
        state: &ServerState,
        open: bool,
        reset: bool,
    ) -> Result<(), Problem> {
        self.write_members(state, open, reset, true)
    }

    fn write_members(
        &mut self,
        state: &ServerState,
        open: bool,
        reset: bool,
        new_link: bool,
    ) -> Result<(), Problem> {
        if new_link {
            check_history_size(state)?;
        }
        let refresh = new_link
            .then(|| state.phone_refresh_signer())
            .flatten()
            .map(|signer| signer.to_bytes());
        let now = Moment::now().0;
        let day_ago = now.saturating_sub(24 * 60 * 60 * 1000);
        // The service holds its mutex through this check and the write.
        if let Some(signer) = refresh {
            let count: i64 = self
                .db
                .query_row(
                    "SELECT count(*) FROM phone_refreshes WHERE signer = ?1 AND used_at > ?2",
                    params![signer, day_ago],
                    |row| row.get(0),
                )
                .map_err(problem)?;
            if count >= 3 {
                return Err(Problem::PhoneRefreshLimit);
            }
        }
        let bytes = state.to_bytes();
        #[cfg(test)]
        test_cut("members/before-write");
        self.change(true, |tx| {
            tx.execute("DELETE FROM phone_refreshes WHERE used_at <= ?1", [day_ago])?;
            if let Some(signer) = refresh {
                tx.execute("INSERT INTO phone_refreshes VALUES (?1, ?2)", params![signer, now])?;
            }
            for machine in state.head().machines() {
                tx.execute(
                    "INSERT INTO machine_owners VALUES (?1, ?2) ON CONFLICT(machine, signer) DO NOTHING",
                    params![machine.id.as_str(), machine.device.signer.to_bytes()],
                )?;
            }
            tx.execute("INSERT OR REPLACE INTO members VALUES (1, ?1)", [&bytes])?;
            if reset {
                tx.execute("DELETE FROM confirmations", [])?;
            } else {
                let mut query = tx.prepare_cached("SELECT member FROM confirmations")?;
                let rows = query.query_map([], |row| row.get::<_, String>(0))?;
                let roster = state.head();
                let mut stale = Vec::new();
                for row in rows {
                    let member = row?;
                    if !roster
                        .devices()
                        .iter()
                        .chain(roster.machines())
                        .any(|m| m.id.as_str() == member)
                    {
                        stale.push(member);
                    }
                }
                for member in stale {
                    tx.execute("DELETE FROM confirmations WHERE member = ?1", [member])?;
                }
            }
            if open {
                tx.execute("UPDATE settings SET restoring = 0", [])?;
            }
            #[cfg(test)]
            test_cut("members/before-commit");
            Ok(())
        })?;
        #[cfg(test)]
        test_cut("members/after-commit");
        Ok(())
    }

    pub fn words_page(&self, offset: u64) -> Result<Vec<u8>, Problem> {
        let start = i64::try_from(offset)
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(Problem::Invalid)?;
        let bytes: Vec<u8> = self
            .db
            .query_row(
                "SELECT substr(bytes, ?1, ?2) FROM members",
                params![start, wire::PAGE as i64],
                |row| row.get(0),
            )
            .map_err(problem)?;
        let mut page = Vec::with_capacity(bytes.len() + 1);
        let more = bytes.len() == wire::PAGE;
        page.push(u8::from(more));
        page.extend_from_slice(&bytes[..bytes.len() - usize::from(more)]);
        Ok(page)
    }

    /// A machine confirms after every connect, and takes no command before that.
    /// So this also works on a full disk, but only once for each list. Otherwise
    /// one member could use up the reserve.
    pub fn confirm(&mut self, member: &Id, bytes: &[u8]) -> Result<(), Problem> {
        let saved: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT bytes FROM confirmations WHERE member = ?1",
                [member.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(problem)?;
        // The service verified the version and signature before calling this.
        // An identical statement needs no write, regardless of its signature.
        if saved
            .as_deref()
            .is_some_and(|saved| saved.get(65..) == bytes.get(65..))
        {
            return Ok(());
        }
        self.room_in_wal(bytes.len(), limits::COPY_WAL_LIMIT + limits::WAL_ROOM)?;
        self.change(true, |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO confirmations VALUES (?1, ?2)",
                params![member.as_str(), bytes],
            )?;
            Ok(())
        })
    }

    pub fn confirmations(&self) -> Result<Vec<u8>, Problem> {
        self.page("SELECT bytes FROM confirmations ORDER BY member", [])
    }

    fn deleted(&self, machine: &Id, session: &Id) -> Result<bool, Problem> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM deleted WHERE machine = ?1 AND session = ?2)",
                params![machine.as_str(), session.as_str()],
                |row| row.get(0),
            )
            .map_err(problem)
    }

    pub fn envelope(&mut self, envelope: &SessionEnvelope, bytes: &[u8]) -> Result<bool, Problem> {
        let (machine, session) = (&envelope.machine, &envelope.session);
        if self.deleted(machine, session)? {
            return Err(Problem::Deleted);
        }
        let key = envelope.key.to_bytes();
        let args = params![machine.as_str(), session.as_str(), key];
        let saved: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT bytes FROM envelopes WHERE machine = ?1 AND session = ?2 AND key = ?3",
                args,
                |row| row.get(0),
            )
            .optional()
            .map_err(problem)?;
        if let Some(saved) = saved {
            return if saved == bytes {
                Ok(false)
            } else {
                Err(Problem::Invalid)
            };
        }
        self.room_for_copy(bytes.len())?;
        self.change(false, |tx| {
            tx.execute(
                "INSERT OR IGNORE INTO sessions(machine, session) VALUES (?1, ?2)",
                params![machine.as_str(), session.as_str()],
            )?;
            tx.execute(
                "INSERT INTO envelopes VALUES (?1, ?2, ?3, ?4)",
                params![machine.as_str(), session.as_str(), key, bytes],
            )?;
            Ok(true)
        })
    }

    pub fn entry(
        &mut self,
        machine: &Id,
        entry: &SealedEntry,
        bytes: &[u8],
    ) -> Result<bool, Problem> {
        let session = &entry.session;
        if self.deleted(machine, session)? {
            return Err(Problem::Deleted);
        }
        if entry.number == 0 {
            return Err(Problem::Invalid);
        }
        let number = entry.number.to_be_bytes();
        let key = entry.key.to_bytes();
        let state = entry.kind == Kind::Info;
        let cursor = if state { "state_number" } else { "tip" };
        let latest: Option<[u8; 8]> = self
            .db
            .query_row(
                &format!("SELECT {cursor} FROM sessions WHERE machine = ?1 AND session = ?2"),
                params![machine.as_str(), session.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(problem)?
            .flatten();
        let latest = latest.map_or(0, u64::from_be_bytes);
        if state && entry.number < latest {
            return Err(Problem::OlderState);
        }
        let has_key: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM envelopes WHERE machine = ?1 AND session = ?2 AND key = ?3)",
            params![machine.as_str(), session.as_str(), key], |row| row.get(0),
        ).map_err(problem)?;
        if !has_key {
            return Err(Problem::Missing);
        }
        if !state && entry.number > latest.saturating_add(1) {
            return Err(Problem::Gap);
        }

        if entry.number <= latest {
            let unchanged = if state {
                self.db.query_row(
                    "SELECT bytes = ?3 FROM states WHERE machine = ?1 AND session = ?2",
                    params![machine.as_str(), session.as_str(), bytes], |row| row.get(0),
                )
            } else {
                self.db.query_row(
                    "SELECT bytes = ?4 FROM entries WHERE machine = ?1 AND session = ?2 AND number = ?3",
                    params![machine.as_str(), session.as_str(), number, bytes], |row| row.get(0),
                )
            }.map_err(problem)?;
            if unchanged {
                return Ok(false);
            }
        }

        self.room_for_copy(bytes.len())?;
        #[cfg(test)]
        test_cut("entry/before-write");
        self.change(false, |tx| {
            if state {
                tx.execute("INSERT OR REPLACE INTO states VALUES (?1, ?2, ?3)",
                    params![machine.as_str(), session.as_str(), bytes])?;
                tx.execute("UPDATE sessions SET state_number = ?3, state_key = ?4 WHERE machine = ?1 AND session = ?2",
                    params![machine.as_str(), session.as_str(), number, key])?;
            } else {
                tx.execute("INSERT OR REPLACE INTO entries VALUES (?1, ?2, ?3, ?4)",
                    params![machine.as_str(), session.as_str(), number, bytes])?;
                if entry.number >= latest {
                    tx.execute("UPDATE sessions SET tip = ?3, tip_key = ?4 WHERE machine = ?1 AND session = ?2",
                        params![machine.as_str(), session.as_str(), number, key])?;
                }
            }
            #[cfg(test)]
            test_cut("entry/before-commit");
            Ok(())
        })?;
        #[cfg(test)]
        test_cut("entry/after-commit");
        Ok(true)
    }

    /// Appends a bounded page in one transaction. Reconnect and read inventory
    /// before trying again when the client cannot tell whether it was saved.
    pub fn append_entries(
        &mut self,
        machine: &Id,
        entries: &[(SealedEntry, &[u8])],
        bytes: usize,
    ) -> Result<(), Problem> {
        let (first, _) = entries.first().ok_or(Problem::Invalid)?;
        let (session, key) = (&first.session, first.key.to_bytes());
        for (offset, (entry, _)) in entries.iter().enumerate() {
            if entry.session != *session
                || entry.key != first.key
                || entry.kind != Kind::Entry
                || Some(entry.number) != first.number.checked_add(offset as u64)
            {
                return Err(Problem::Invalid);
            }
        }
        if self.deleted(machine, session)? {
            return Err(Problem::Deleted);
        }
        let latest: Option<Option<[u8; 8]>> = self
            .db
            .query_row(
                "SELECT tip FROM sessions WHERE machine = ?1 AND session = ?2 AND EXISTS (
                SELECT 1 FROM envelopes WHERE machine = ?1 AND session = ?2 AND key = ?3)",
                params![machine.as_str(), session.as_str(), key],
                |row| row.get(0),
            )
            .optional()
            .map_err(problem)?;
        let latest = latest
            .ok_or(Problem::Missing)?
            .map_or(0, u64::from_be_bytes);
        if Some(first.number) != latest.checked_add(1) {
            return Err(Problem::Gap);
        }
        let (last, _) = entries.last().expect("there is a first entry");
        self.room_for_copy(bytes)?;
        self.change(false, |tx| {
            let mut insert = tx.prepare_cached("INSERT INTO entries VALUES (?1, ?2, ?3, ?4)")?;
            for (entry, bytes) in entries {
                insert.execute(params![
                    machine.as_str(),
                    session.as_str(),
                    entry.number.to_be_bytes(),
                    bytes
                ])?;
            }
            tx.execute(
                "UPDATE sessions SET tip = ?3, tip_key = ?4 WHERE machine = ?1 AND session = ?2",
                params![
                    machine.as_str(),
                    session.as_str(),
                    last.number.to_be_bytes(),
                    key
                ],
            )?;
            Ok(())
        })
    }

    #[cfg(test)]
    pub(crate) fn page_fixture(
        &mut self,
        machine: &Id,
        session: &Id,
        key: essorun_core::keys::KeyName,
        numbers: std::ops::RangeInclusive<u64>,
        seal: impl Fn(u64) -> Vec<u8>,
    ) -> Result<(), Problem> {
        self.change(false, |tx| {
            let mut insert = tx.prepare_cached("INSERT INTO entries VALUES (?1, ?2, ?3, ?4)")?;
            for number in numbers.clone() {
                insert.execute(params![
                    machine.as_str(),
                    session.as_str(),
                    number.to_be_bytes(),
                    seal(number)
                ])?;
            }
            tx.execute(
                "UPDATE sessions SET tip = ?3, tip_key = ?4 WHERE machine = ?1 AND session = ?2",
                params![
                    machine.as_str(),
                    session.as_str(),
                    numbers.end().to_be_bytes(),
                    key.to_bytes()
                ],
            )?;
            Ok(())
        })
    }

    pub fn knows_session(&self, machine: &Id, session: &Id) -> Result<bool, Problem> {
        self.db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE machine = ?1 AND session = ?2
              UNION ALL SELECT 1 FROM deleted WHERE machine = ?1 AND session = ?2)",
                params![machine.as_str(), session.as_str()],
                |row| row.get(0),
            )
            .map_err(problem)
    }

    pub fn delete(&mut self, machine: &Id, session: &Id) -> Result<bool, Problem> {
        if self.deleted(machine, session)? {
            return Ok(false);
        }
        self.room_in_wal(0, limits::COPY_WAL_LIMIT + limits::WAL_ROOM)?;
        let saved = self.change(false, |tx| {
            let copied: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE machine = ?1 AND session = ?2)",
                params![machine.as_str(), session.as_str()],
                |row| row.get(0),
            )?;
            if !copied
                && tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM deleted WHERE machine = ?1 AND unseen = 1
                     LIMIT 1 OFFSET ?2)",
                    params![machine.as_str(), limits::UNSEEN_DELETIONS_PER_MACHINE - 1],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(None);
            }
            tx.execute(
                "INSERT INTO deleted (machine, session, unseen) VALUES (?1, ?2, ?3)",
                params![machine.as_str(), session.as_str(), !copied],
            )?;
            Ok(Some(copied))
        })?;
        let copied = saved.ok_or(Problem::Busy)?;
        self.cleanup_pending |= copied;
        Ok(copied)
    }

    pub fn clean_up(&mut self) -> Result<bool, Problem> {
        if !self.cleanup_pending {
            return Ok(false);
        }
        let place: Option<(String, String)> = self.db.query_row(
            "SELECT machine, session FROM sessions JOIN deleted USING (machine, session) LIMIT 1",
            [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().map_err(problem)?;
        let Some((machine, session)) = place else {
            self.cleanup_pending = false;
            return Ok(false);
        };
        self.room_in_wal(0, limits::COPY_WAL_LIMIT)?;
        self.change(false, |tx| {
            let mut entries = 0;
            let mut bytes = 0;
            let mut last: Option<[u8; 8]> = None;
            {
                let mut query = tx.prepare_cached(
                    "SELECT number, length(bytes) FROM entries
                     WHERE machine = ?1 AND session = ?2 ORDER BY number LIMIT ?3",
                )?;
                let mut rows = query.query(params![machine, session, limits::DELETE_BATCH as i64])?;
                while bytes < limits::DELETE_BYTES
                    && let Some(row) = rows.next()?
                {
                    last = Some(row.get(0)?);
                    bytes += row.get::<_, i64>(1)?.unsigned_abs();
                    entries += 1;
                }
            }
            if let Some(last) = last {
                tx.execute(
                    "DELETE FROM entries WHERE machine = ?1 AND session = ?2 AND number <= ?3",
                    params![machine, session, last],
                )?;
            }
            let left = limits::DELETE_BATCH - entries;
            if left > 0 && bytes < limits::DELETE_BYTES {
                let envelopes = tx.execute(
                    "DELETE FROM envelopes WHERE machine = ?1 AND session = ?2 AND key IN
                        (SELECT key FROM envelopes WHERE machine = ?1 AND session = ?2 ORDER BY key LIMIT ?3)",
                    params![machine, session, left as i64],
                )?;
                if envelopes < left {
                    // With the history and envelopes gone, only the saved state can cascade.
                    tx.execute("DELETE FROM sessions WHERE machine = ?1 AND session = ?2", params![machine, session])?;
                }
            }
            Ok(true)
        })
    }

    pub fn entries(&self, machine: &Id, session: &Id, after: u64) -> Result<Vec<u8>, Problem> {
        if self.deleted(machine, session)? {
            return Ok(vec![0]);
        }
        self.page("SELECT bytes FROM entries WHERE machine = ?1 AND session = ?2 AND number > ?3 ORDER BY number",
            params![machine.as_str(), session.as_str(), after.to_be_bytes()])
    }

    pub fn envelopes(&self, machine: &Id, session: &Id, after: &[u8]) -> Result<Vec<u8>, Problem> {
        if self.deleted(machine, session)? {
            return Ok(vec![0]);
        }
        self.page("SELECT bytes FROM envelopes WHERE machine = ?1 AND session = ?2 AND key > ?3 ORDER BY key",
            params![machine.as_str(), session.as_str(), after])
    }

    pub fn state(&self, machine: &Id, session: &Id) -> Result<Vec<u8>, Problem> {
        if self.deleted(machine, session)? {
            return Err(Problem::Deleted);
        }
        self.db
            .query_row(
                "SELECT bytes FROM states WHERE machine = ?1 AND session = ?2",
                params![machine.as_str(), session.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(problem)?
            .ok_or(Problem::Missing)
    }

    pub fn inventory(
        &self,
        machine: &Id,
        after: &str,
        with_state: bool,
    ) -> Result<Vec<u8>, Problem> {
        let mut query = self
            .db
            .prepare_cached(
                "SELECT s.session, s.tip, s.tip_key, s.state_number, s.state_key, st.bytes, e.bytes
                 FROM sessions s
                 LEFT JOIN states st ON ?3 AND st.machine = s.machine AND st.session = s.session
                 LEFT JOIN envelopes e ON ?3 AND e.machine = s.machine AND e.session = s.session AND e.key = s.state_key
                 WHERE s.machine = ?1 AND s.session > ?2 AND NOT EXISTS
                   (SELECT 1 FROM deleted d WHERE d.machine = s.machine AND d.session = s.session)
                 ORDER BY s.session",
            )
            .map_err(problem)?;
        let mut rows = query
            .query(params![machine.as_str(), after, with_state])
            .map_err(problem)?;
        let mut out = vec![0];
        let mut count = 0;
        while let Some(row) = rows.next().map_err(problem)? {
            if count == wire::PAGE_ROWS {
                out[0] = 1;
                break;
            }
            let mut item = row
                .get_ref(0)
                .map_err(problem)?
                .as_str()
                .map_err(|_| Problem::Storage)?
                .as_bytes()
                .to_vec();
            for column in [1, 3] {
                let number: Option<[u8; 8]> = row.get(column).map_err(problem)?;
                let key: Option<[u8; 24]> = row.get(column + 1).map_err(problem)?;
                item.extend_from_slice(&number.unwrap_or_default());
                item.extend_from_slice(&key.unwrap_or_default());
            }
            if with_state {
                for (column, limit) in [(5, wire::ENTRY), (6, wire::SMALL)] {
                    let part = row
                        .get_ref(column)
                        .map_err(problem)?
                        .as_blob()
                        .unwrap_or_default();
                    put_part(&mut item, if part.len() <= limit { part } else { &[] });
                }
                if count > 0 && out.len() + 4 + item.len() > wire::PAGE {
                    out[0] = 1;
                    break;
                }
            }
            put_part(&mut out, &item);
            count += 1;
        }
        Ok(out)
    }

    fn page(&self, sql: &str, args: impl rusqlite::Params) -> Result<Vec<u8>, Problem> {
        let mut query = self.db.prepare_cached(sql).map_err(problem)?;
        let mut rows = query.query(args).map_err(problem)?;
        let mut out = vec![0];
        for count in 0..=wire::PAGE_ROWS {
            let Some(row) = rows.next().map_err(problem)? else {
                break;
            };
            let bytes = row
                .get_ref(0)
                .map_err(problem)?
                .as_blob()
                .map_err(|_| Problem::Storage)?;
            if bytes.len() > wire::ENTRY {
                return Err(Problem::Storage);
            }
            if count > 0 && (count == wire::PAGE_ROWS || out.len() + 4 + bytes.len() > wire::PAGE) {
                out[0] = 1;
                break;
            }
            put_part(&mut out, bytes);
        }
        Ok(out)
    }
}

pub(crate) fn check_history_size(state: &ServerState) -> Result<(), Problem> {
    // Charge a page header and a part length to each link. Leave room for
    // the final page's private data, including recovery-use records.
    check_history_budget(state.link_bytes(17 + 4), state.head().number())
}

fn check_history_budget(bytes: usize, links: u64) -> Result<(), Problem> {
    if bytes.saturating_add(wire::DATA) > wire::MEMBERSHIP_READ_BYTES
        || links > wire::MEMBERSHIP_READ_LINKS as u64
    {
        return Err(Problem::MembershipFull);
    }
    Ok(())
}

#[test]
fn history_budget_reserves_the_final_page_and_the_reader_link_count() {
    let bytes = wire::MEMBERSHIP_READ_BYTES - wire::DATA;
    let links = wire::MEMBERSHIP_READ_LINKS as u64;
    assert_eq!(check_history_budget(bytes, links), Ok(()));
    assert_eq!(
        check_history_budget(bytes + 1, links),
        Err(Problem::MembershipFull)
    );
    assert_eq!(
        check_history_budget(bytes, links + 1),
        Err(Problem::MembershipFull)
    );
}

#[test]
fn idle_cleanup_does_not_query_the_database_again() {
    let folder = tempfile::tempdir().unwrap();
    let mut db = Db::open(folder.path()).unwrap();
    assert_eq!(db.clean_up(), Ok(false));
    db.db.execute("DROP TABLE deleted", []).unwrap();
    assert_eq!(db.clean_up(), Ok(false));
}

#[test]
fn copy_disk_floor_scales_with_the_filesystem() {
    const MIB: u64 = 1024 * 1024;
    assert_eq!(limits::disk_floor(40 * 1024 * MIB), 1024 * MIB);
    assert_eq!(limits::disk_floor(128 * MIB), 128 * MIB / 20);
}

#[test]
fn unrecorded_deletions_have_a_limit_but_saved_copies_can_still_be_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let mut db = Db::open(folder.path()).unwrap();
    let machine = Id::random();
    let saved = Id::random();
    let new = Id::random();
    let first = Id::random();
    let tx = db.db.transaction().unwrap();
    {
        let mut insert = tx
            .prepare("INSERT INTO deleted (machine, session, unseen) VALUES (?1, ?2, 1)")
            .unwrap();
        insert
            .execute(params![machine.as_str(), first.as_str()])
            .unwrap();
        for _ in 1..limits::UNSEEN_DELETIONS_PER_MACHINE {
            insert
                .execute(params![machine.as_str(), Id::random().as_str()])
                .unwrap();
        }
    }
    tx.commit().unwrap();
    assert_eq!(db.clean_up(), Ok(false));
    assert_eq!(db.delete(&machine, &first), Ok(false));
    assert_eq!(db.delete(&machine, &new), Err(Problem::Busy));
    assert!(!db.deleted(&machine, &new).unwrap());
    db.db
        .execute(
            "INSERT INTO sessions(machine, session) VALUES (?1, ?2)",
            params![machine.as_str(), saved.as_str()],
        )
        .unwrap();
    assert_eq!(db.delete(&machine, &saved), Ok(true));
    assert_eq!(db.clean_up(), Ok(true));
    assert_eq!(db.clean_up(), Ok(false));
    assert!(db.deleted(&machine, &saved).unwrap());
    assert_eq!(db.delete(&Id::random(), &new), Ok(false));
}

#[cfg(test)]
fn test_cut(step: &str) {
    if std::env::var("ESSORUN_FIXTURE_CUT").as_deref() != Ok(step) {
        return;
    }
    let folder = PathBuf::from(std::env::var_os("ESSORUN_FIXTURE_FOLDER").unwrap());
    fs::write(folder.join("cut"), step).unwrap();
    // The test process is the only one stopped here. Its parent kills it.
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
impl Db {
    pub(crate) fn synchronous_for_test(&self) -> i64 {
        self.db
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap()
    }
}
