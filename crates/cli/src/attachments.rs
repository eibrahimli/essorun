//! Check the whole message before sending its first piece.

use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use essorun_core::{
    api::{FileInfo, Reply, Request},
    attachments::{self, MESSAGE_BYTES, PIECE_BYTES},
    id::Id,
};
use nix::libc::O_NONBLOCK;

use crate::line::{Line, Result, Trouble};

pub async fn upload(line: &Line, message: &Id, paths: Vec<PathBuf>) -> Result<Vec<Id>> {
    attachments::check_count(paths.len()).map_err(Trouble::text)?;
    let mut files = Vec::with_capacity(paths.len());
    let mut left = MESSAGE_BYTES;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Trouble::text("an attachment must have a file name in UTF-8"))?;
        attachments::check_name(name).map_err(Trouble::text)?;
        let unreadable =
            |error| Trouble::text(format!("the attachment could not be read: {error}"));
        // It may be a link, because the user named it. A pipe must not hang here.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(&path)
            .map_err(unreadable)?;
        let metadata = file.metadata().map_err(unreadable)?;
        if !metadata.is_file() {
            return Err(Trouble::text("an attachment must be a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(left + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        let size = bytes.len() as u64;
        left = left
            .checked_sub(size)
            .ok_or_else(|| Trouble::text("a message can have at most 20 MB of files"))?;
        let kind = attachments::file_kind(bytes.as_slice(), size).map_err(Trouble::text)?;
        files.push((
            FileInfo {
                name: name.into(),
                size,
                kind,
            },
            bytes,
        ));
    }
    attachments::check_message(files.iter().map(|(info, _)| info)).map_err(Trouble::text)?;

    let mut ids = Vec::with_capacity(files.len());
    for (position, (info, bytes)) in files.into_iter().enumerate() {
        let id = attachments::file_id(message, position);
        let empty = bytes.is_empty().then_some(&[][..]);
        for (number, piece) in bytes.chunks(PIECE_BYTES).chain(empty).enumerate() {
            let request = Request::AddFile {
                id: id.clone(),
                name: info.name.clone(),
                size: info.size,
                offset: (number * PIECE_BYTES) as u64,
                bytes: STANDARD.encode(piece),
            };
            if line.ask(&request).await? != Reply::Done {
                return Err(Trouble::text("Essorun did not confirm the attached file"));
            }
        }
        ids.push(id);
    }
    Ok(ids)
}
