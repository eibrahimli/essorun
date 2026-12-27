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
    api::{FileInfo, Moment},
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

pub struct Piece<'a> {
    pub id: &'a Id,
    pub name: &'a str,
    pub size: u64,
    pub offset: u64,
    pub bytes: &'a [u8],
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

impl DaemonStore {
    pub fn add_file(&mut self, root: &Path, piece: Piece<'_>, at: Moment) -> Result<()> {
        let Piece {
            id,
            name,
            size,
            offset,
            bytes,
        } = piece;
        attachments::check_name(name).map_err(refused)?;
        if size > MESSAGE_BYTES {
            return Err(refused("a message can have at most 20 MB of files"));
        }
        if bytes.len() > PIECE_BYTES {
            return Err(refused("a piece can have at most 1 MB"));
        }
        let length = bytes.len() as u64;
        let end = offset
            .checked_add(length)
            .filter(|end| *end <= size)
            .ok_or_else(|| refused("the piece goes past the file size"))?;
        if length == 0 && size != 0 {
            return Err(refused("a piece of a nonempty file must contain bytes"));
        }

        let sql = "SELECT name, size, received, kind IS NOT NULL FROM attachments WHERE id = ?";
        let old = self
            .db
            .query_row(sql, [id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    to_number(row.get(1)?),
                    to_number(row.get(2)?),
                    row.get::<_, bool>(3)?,
                ))
            })
            .optional()?;
        let (received, complete) = match old {
            Some((old_name, old_size, received, complete)) => {
                if old_name != name || old_size != size {
                    return Err(refused(
                        "the name or size does not match the previous pieces",
                    ));
                }
                (received, complete)
            }
            None if offset != 0 => return Err(refused("the first piece must have offset zero")),
            None => {
                self.change(Safety::OnDisk, |db| {
                    let sql = "SELECT COALESCE(sum(size), 0), count(*) FROM attachments WHERE message IS NULL";
                    let (reserved, count): (u64, u32) = db.query_row(sql, [], |row| Ok((to_number(row.get(0)?), row.get(1)?)))?;
                    if reserved + size > UPLOAD_BYTES {
                        return Err(refused("unused uploads can have at most 100 MB together"));
                    }
                    if count >= UPLOAD_COUNT {
                        return Err(refused("there are too many unused uploads"));
                    }
                    db.execute(
                        "INSERT INTO attachments (id, name, size, created) VALUES (?, ?, ?, ?)",
                        params![id.as_str(), name, from_number(size), at.0],
                    )?;
                    Ok(())
                })?;
                (0, false)
            }
        };
        let path = path(root, id, name);
        if (complete || offset < received) && end <= received {
            let mut file = open(&path, false, false).map_err(upload_io)?;
            let mut old = vec![0; bytes.len()];
            file.seek(SeekFrom::Start(offset)).map_err(upload_io)?;
            file.read_exact(&mut old).map_err(upload_io)?;
            return if old == bytes {
                Ok(())
            } else {
                Err(refused("the piece does not match the bytes already saved"))
            };
        }
        if offset != received {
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
            Some(to_json(&kind)?)
        } else {
            None
        };
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "UPDATE attachments SET received = ?, kind = ? WHERE id = ?",
                params![from_number(end), kind, id.as_str()],
            )?;
            Ok(())
        })
    }

    /// At startup discard all unclaimed uploads. During normal operation keep
    /// only those that were started in the last day.
    pub fn clear_uploads(&mut self, root: &Path, now: Option<Moment>) -> Result<()> {
        let before = now.map_or(i64::MAX, |now| now.0.saturating_sub(DAY));
        let sql = "SELECT id, name FROM attachments WHERE message IS NULL AND created <= ?";
        let mut query = self.db.prepare_cached(sql)?;
        let names = query
            .query_map([before], names)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(query);
        if names.is_empty() {
            return Ok(());
        }
        for (id, name) in names {
            remove(root, &to_id(id)?, &name)?;
        }
        sync_removed(root)?;
        self.change(Safety::OnDisk, |db| {
            db.execute(
                "DELETE FROM attachments WHERE message IS NULL AND created <= ?",
                [before],
            )?;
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
    let sql = "SELECT name, size, kind, message IS NOT NULL FROM attachments WHERE id = ?";
    let mut find = db.prepare_cached(sql)?;
    let mut files = Vec::with_capacity(ids.len());
    for id in ids {
        let row = find
            .query_row([id.as_str()], |row| {
                Ok((
                    row.get(0)?,
                    to_number(row.get(1)?),
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            })
            .optional()?;
        let Some((name, size, Some(kind), used)) = row else {
            return Err(refused("an attached file is missing or is not complete"));
        };
        if used {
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
