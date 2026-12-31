//! An upload has a reserved size and an offset in SQLite. Its bytes live beside
//! the workspaces. Only a complete upload can be assigned to a message, in the
//! same transaction that saves the message.

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use essorun_core::{
    api::{FileInfo, FileKind, Moment},
    attachments::{self, MESSAGE_BYTES, PIECE_BYTES},
    id::Id,
};
use nix::{
    libc::{O_NOFOLLOW, O_NONBLOCK},
    unistd::fsync,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{DaemonStore, Safety, from_json, from_number, to_id, to_json, to_number};
use crate::{Error, Result};

const UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
const UPLOAD_COUNT: u32 = 256;
const DAY: i64 = 86_400_000;
const IDLE: i64 = 10 * 60 * 1000;

pub struct Piece {
    pub id: Id,
    pub name: String,
    pub size: u64,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

pub struct Upload {
    received: u64,
    complete: bool,
}

pub struct WrittenPiece {
    end: u64,
    kind: Option<FileKind>,
}

pub struct Discarded {
    id: Id,
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Attached {
    pub id: Id,
    pub info: FileInfo,
}

impl Attached {
    pub fn path(&self, root: &Path) -> PathBuf {
        path(root, &self.id, &self.info.name)
    }

    /// The agent can open a regular file, of the size that was accepted.
    pub fn open(&self, root: &Path) -> io::Result<File> {
        let file = open(&self.path(root), false, false)?;
        let metadata = file.metadata()?;
        if metadata.len() != self.info.size || metadata.mode() & 0o222 != 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(file)
    }
}

fn path(root: &Path, id: &Id, name: &str) -> PathBuf {
    root.join(format!("{id}-{name}"))
}

fn open(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create(create)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)?;
    let data = file.metadata()?;
    if !data.is_file() || data.nlink() != 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(file)
}

fn refused(reason: impl ToString) -> Error {
    Error::Attachment(reason.to_string())
}

fn upload_io(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::StorageFull {
        Error::Full
    } else {
        refused("the attached file could not be saved or read")
    }
}

impl Piece {
    fn end(&self) -> Result<u64> {
        attachments::check_name(&self.name).map_err(refused)?;
        if self.size > MESSAGE_BYTES {
            return Err(refused("a message can have at most 20 MB of files"));
        }
        if self.bytes.len() > PIECE_BYTES {
            return Err(refused("a piece can have at most 1 MB"));
        }
        if self.bytes.is_empty() && self.size != 0 {
            return Err(refused("a piece of a nonempty file must contain bytes"));
        }
        self.offset
            .checked_add(self.bytes.len() as u64)
            .filter(|end| *end <= self.size)
            .ok_or_else(|| refused("the piece goes past the file size"))
    }

    /// The caller holds the lock for this id through the database update.
    pub fn write(&self, root: &Path, upload: Upload) -> Result<Option<WrittenPiece>> {
        let Upload { received, complete } = upload;
        let Self {
            id,
            name,
            size,
            offset,
            bytes,
        } = self;
        let (size, offset) = (*size, *offset);
        let end = offset + bytes.len() as u64;
        let path = path(root, id, name);
        if (complete || offset < received) && end <= received {
            let mut file = open(&path, false, false).map_err(upload_io)?;
            let mut old = vec![0; bytes.len()];
            file.seek(SeekFrom::Start(offset)).map_err(upload_io)?;
            file.read_exact(&mut old).map_err(upload_io)?;
            return if old == *bytes {
                Ok(None)
            } else {
                Err(refused("the piece does not match the bytes already saved"))
            };
        }
        if complete || offset != received {
            return Err(refused("the piece must start at the next offset"));
        }
        let mut file = match open(&path, true, offset == 0) {
            // The final bytes may have been saved before SQLite could mark the
            // upload complete. Only incomplete files can enter this branch.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let read = open(&path, false, false).map_err(upload_io)?;
                read.set_permissions(Permissions::from_mode(0o600))
                    .map_err(upload_io)?;
                open(&path, true, false).map_err(upload_io)?
            }
            result => result.map_err(upload_io)?,
        };
        if file.metadata().map_err(upload_io)?.len() < offset {
            return Err(refused("an earlier piece could not be read"));
        }
        // Discard any tail left by an interrupted write or a failed database update.
        file.set_len(offset).map_err(upload_io)?;
        file.seek(SeekFrom::Start(offset)).map_err(upload_io)?;
        file.write_all(bytes).map_err(upload_io)?;
        let kind = if end == size {
            file.rewind().map_err(upload_io)?;
            let kind = attachments::file_kind(&mut file, size).map_err(refused)?;
            file.set_permissions(Permissions::from_mode(0o400))
                .map_err(upload_io)?;
            file.sync_all().map_err(upload_io)?;
            sync_directory(root).map_err(upload_io)?;
            Some(kind)
        } else {
            // A start of the daemon removes what is not complete. So nobody needs
            // these bytes after a power cut.
            None
        };
        Ok(Some(WrittenPiece { end, kind }))
    }
}

impl DaemonStore {
    pub fn reserve_piece(
        &mut self,
        piece: &Piece,
        at: Moment,
        active: &HashSet<Id>,
    ) -> Result<Upload> {
        piece.end()?;
        let Piece {
            id,
            name,
            size,
            offset,
            ..
        } = piece;
        let sql = "SELECT name, size, received, kind IS NOT NULL, discarded
                   FROM attachments WHERE id = ?";
        let old = self
            .db
            .query_row(sql, [id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    to_number(row.get(1)?),
                    to_number(row.get(2)?),
                    row.get::<_, bool>(3)?,
                    row.get::<_, bool>(4)?,
                ))
            })
            .optional()?;
        if let Some((old_name, old_size, received, complete, discarded)) = old {
            if discarded {
                return Err(refused(
                    "the upload was removed. Upload it again from the beginning",
                ));
            }
            if old_name != *name || old_size != *size {
                return Err(refused(
                    "the name or size does not match the previous pieces",
                ));
            }
            return Ok(Upload { received, complete });
        }
        if *offset != 0 {
            return Err(refused("the first piece must have offset zero"));
        }
        self.change(Safety::OnDisk, |db| {
            make_room(db, *size, at, active)?;
            db.execute(
                "INSERT INTO attachments (id, name, size, created) VALUES (?, ?, ?, ?)",
                params![id.as_str(), name, from_number(*size), at.0],
            )?;
            Ok(Upload {
                received: 0,
                complete: false,
            })
        })
    }

    pub fn finish_piece(
        &mut self,
        id: &Id,
        written: Option<WrittenPiece>,
        at: Moment,
    ) -> Result<()> {
        // Only a complete upload can belong to a message, and all its bytes are on
        // the disk already. The others are discarded at startup.
        let safety = if written.as_ref().is_some_and(|piece| piece.kind.is_some()) {
            Safety::OnDisk
        } else {
            Safety::Soon
        };
        self.change(safety, |db| {
            if let Some(WrittenPiece { end, kind }) = written {
                let kind = kind.as_ref().map(to_json).transpose()?;
                db.execute(
                    "UPDATE attachments SET received = ?, kind = ?, touched = ? WHERE id = ?",
                    params![from_number(end), kind, at.0, id.as_str()],
                )?;
            } else {
                db.execute(
                    "UPDATE attachments SET touched = ? WHERE id = ? AND message IS NULL",
                    params![at.0, id.as_str()],
                )?;
            }
            Ok(())
        })
    }

    /// At startup discard all unclaimed uploads. During normal operation keep
    /// those that have received a piece in the last day.
    pub fn expire_uploads(&mut self, now: Option<Moment>, active: &HashSet<Id>) -> Result<()> {
        let before = now.map_or(i64::MAX, |now| now.0.saturating_sub(DAY));
        let sql = "SELECT id FROM attachments
                   WHERE message IS NULL AND NOT discarded AND coalesce(touched, created) <= ?";
        let mut query = self.db.prepare_cached(sql)?;
        let ids = query
            .query_map([before], |row| row.get::<_, String>(0))?
            .map(|id| to_id(id?))
            .collect::<Result<Vec<_>>>()?;
        drop(query);
        if ids.iter().all(|id| active.contains(id)) {
            return Ok(());
        }
        self.change(Safety::OnDisk, |db| {
            for id in ids.iter().filter(|id| !active.contains(*id)) {
                discard(db, id)?;
            }
            Ok(())
        })
    }

    pub fn discarded_uploads(&self) -> Result<Vec<Discarded>> {
        let mut query = self
            .db
            .prepare_cached("SELECT id, name FROM attachments WHERE discarded")?;
        query
            .query_map([], names)?
            .map(|row| {
                let (id, name) = row?;
                Ok(Discarded {
                    id: to_id(id)?,
                    name,
                })
            })
            .collect()
    }

    pub fn forget_uploads(&mut self, files: &[Discarded]) -> Result<()> {
        self.change(Safety::OnDisk, |db| {
            for file in files {
                db.execute(
                    "DELETE FROM attachments WHERE id = ? AND discarded",
                    [file.id.as_str()],
                )?;
            }
            Ok(())
        })?;
        self.text_left = true;
        Ok(())
    }

    /// The session is already marked for deletion. Leave the rows for another
    /// try if any unlink fails, and make the unlinks durable before forgetting it.
    pub fn remove_session_files(&self, root: &Path, session: &Id) -> Result<()> {
        let sql = "SELECT a.id, a.name FROM attachments a
            JOIN messages m ON m.id = a.message JOIN sessions s ON s.key = m.session
            WHERE s.id = ? AND s.deleting != 0";
        let mut query = self.db.prepare_cached(sql)?;
        let mut removed = false;
        for row in query.query_map([session.as_str()], names)? {
            let (id, name) = row?;
            remove(root, &to_id(id)?, &name)?;
            removed = true;
        }
        if removed {
            sync_removed(root)?;
        }
        Ok(())
    }
}

fn make_room(db: &Connection, size: u64, now: Moment, active: &HashSet<Id>) -> Result<()> {
    let sql = "SELECT COALESCE(sum(size), 0), count(*) FROM attachments
               WHERE message IS NULL AND NOT discarded";
    let (mut reserved, mut count): (u64, u32) =
        db.query_row(sql, [], |row| Ok((to_number(row.get(0)?), row.get(1)?)))?;
    if reserved + size <= UPLOAD_BYTES && count < UPLOAD_COUNT {
        return Ok(());
    }

    let sql = "SELECT id, size FROM attachments WHERE message IS NULL AND NOT discarded
               AND coalesce(touched, created) <= ? ORDER BY created, id";
    let mut query = db.prepare_cached(sql)?;
    let rows = query
        .query_map([now.0.saturating_sub(IDLE)], |row| {
            Ok((row.get::<_, String>(0)?, to_number(row.get(1)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut rows = rows.into_iter();
    while reserved + size > UPLOAD_BYTES || count >= UPLOAD_COUNT {
        let Some((id, old_size)) = rows.next() else {
            return Err(refused(if reserved + size > UPLOAD_BYTES {
                "unused uploads can have at most 100 MB together"
            } else {
                "there are too many unused uploads"
            }));
        };
        let id = to_id(id)?;
        if !active.contains(&id) {
            discard(db, &id)?;
            reserved -= old_size;
            count -= 1;
        }
    }
    Ok(())
}

fn discard(db: &Connection, id: &Id) -> Result<()> {
    // Pending removal is durable and cannot be claimed by a message.
    db.execute(
        "UPDATE attachments SET discarded = 1, kind = NULL WHERE id = ? AND message IS NULL",
        [id.as_str()],
    )?;
    Ok(())
}

/// Leaves only the files that can be forgotten, even when some unlinks fail.
pub fn unlink_uploads(root: &Path, files: &mut Vec<Discarded>) -> Result<()> {
    let mut result = Ok(());
    files.retain(|file| match remove(root, &file.id, &file.name) {
        Ok(()) => true,
        Err(error) => {
            result = Err(error);
            false
        }
    });
    if !files.is_empty()
        && let Err(error) = sync_removed(root)
    {
        files.clear();
        return Err(error);
    }
    result
}

fn names(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
    Ok((row.get(0)?, row.get(1)?))
}

fn remove(root: &Path, id: &Id, name: &str) -> Result<()> {
    match fs::remove_file(path(root, id, name)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(refused("an attached file could not be removed")),
    }
}

fn sync_removed(root: &Path) -> Result<()> {
    sync_directory(root)
        .map_err(|_| refused("the removal of the attached files could not be saved"))
}

fn sync_directory(root: &Path) -> io::Result<()> {
    fsync(File::open(root)?).map_err(io::Error::from)
}

pub(super) fn claim(db: &Connection, message: &Id, ids: &[Id]) -> Result<Vec<FileInfo>> {
    attachments::check_count(ids.len()).map_err(refused)?;
    if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(refused("a file can only appear once in a message"));
    }
    let sql = "SELECT a.name, a.size, a.kind,
                      a.message IS NULL OR (old.removed_files IS NOT NULL AND old.session = new.session)
               FROM attachments a
               LEFT JOIN messages old ON old.id = a.message
               JOIN messages new ON new.id = ?2
               WHERE a.id = ?1 AND NOT a.discarded";
    let mut find = db.prepare_cached(sql)?;
    let mut files = Vec::with_capacity(ids.len());
    for id in ids {
        let row = find
            .query_row(params![id.as_str(), message.as_str()], |row| {
                Ok((
                    row.get(0)?,
                    to_number(row.get(1)?),
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            })
            .optional()?;
        let Some((name, size, Some(kind), available)) = row else {
            return Err(refused("an attached file is missing or is not complete"));
        };
        if !available {
            return Err(refused("an attached file already belongs to a message"));
        }
        files.push(FileInfo {
            name,
            size,
            kind: from_json(&kind)?,
        });
    }
    attachments::check_message(&files).map_err(refused)?;
    for (position, id) in ids.iter().enumerate() {
        db.execute(
            "UPDATE attachments SET message = ?, position = ? WHERE id = ?",
            params![message.as_str(), position as i64, id.as_str()],
        )?;
    }
    Ok(files)
}

pub(super) fn for_message(db: &Connection, message: &Id) -> Result<Vec<Attached>> {
    let sql = "SELECT id, name, size, kind FROM attachments WHERE message = ? ORDER BY position";
    let mut query = db.prepare_cached(sql)?;
    let rows = query.query_map([message.as_str()], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            to_number(row.get(2)?),
            row.get::<_, String>(3)?,
        ))
    })?;
    rows.map(|row| {
        let (id, name, size, kind) = row?;
        Ok(Attached {
            id: to_id(id)?,
            info: FileInfo {
                name,
                size,
                kind: from_json(&kind)?,
            },
        })
    })
    .collect()
}
