//! Limits shared by the daemon and the devices that send files.

use std::io::{self, Read};

use sha2::{Digest, Sha256};

use crate::{
    api::{FileInfo, FileKind},
    bytes::to_letters,
    id::Id,
};

const MB: u64 = 1024 * 1024;
pub const PIECE_BYTES: usize = 1024 * 1024;
pub const MESSAGE_BYTES: u64 = 20 * MB;
pub const MESSAGE_FILES: usize = 10;
const PICTURE_BYTES: u64 = 7 * MB / 2;
const PICTURES_BYTES: u64 = 14 * MB;
const PICTURE_SIDE: u32 = 2000;

/// Gives every position in a message a stable id for clients that repeat an
/// upload after losing the reply to their message.
pub fn file_id(message: &Id, position: usize) -> Id {
    let mut hash = Sha256::new();
    hash.update(b"essorun attachment id");
    hash.update(message.as_str());
    hash.update((position as u64).to_le_bytes());
    Id::try_from(to_letters(&hash.finalize()[..10]).to_string()).expect("80 bits make an id")
}

#[derive(Debug, thiserror::Error)]
pub enum InvalidFile {
    #[error("the file could not be read")]
    Read(#[from] io::Error),
    #[error("a picture can have at most 3.5 MB")]
    PictureBytes,
    #[error("the picture has an unreadable header")]
    Header,
    #[error("a picture can have at most 2000 pixels on its longer side")]
    Pixels,
}

pub fn check_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty()
        || name.len() > 180
        || matches!(name, "." | "..")
        || name
            .chars()
            .any(|letter| letter.is_control() || matches!(letter, '/' | '\\'))
    {
        return Err("use a file name of at most 180 bytes, without a path or control signs");
    }
    Ok(())
}

pub fn check_count(count: usize) -> Result<(), &'static str> {
    if count > MESSAGE_FILES {
        return Err("a message can have at most 10 files");
    }
    Ok(())
}

pub fn check_message<'a>(
    files: impl IntoIterator<Item = &'a FileInfo>,
) -> Result<(), &'static str> {
    let (mut all, mut pictures) = (0u64, 0u64);
    for file in files {
        all = all.saturating_add(file.size);
        if file.kind != FileKind::File {
            pictures = pictures.saturating_add(file.size);
        }
    }
    if all > MESSAGE_BYTES {
        return Err("a message can have at most 20 MB of files");
    }
    if pictures > PICTURES_BYTES {
        return Err("a message can have at most 14 MB of pictures");
    }
    Ok(())
}

/// Looks at the header only. JPEG can have comments and other metadata before
/// the frame header, so its header can reach up to the file size limit.
pub fn file_kind(mut file: impl Read, size: u64) -> Result<FileKind, InvalidFile> {
    let mut head = Vec::new();
    file.by_ref().take(30).read_to_end(&mut head)?;
    let kind = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        FileKind::Png
    } else if head.starts_with(b"\xff\xd8") {
        FileKind::Jpeg
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        FileKind::Gif
    } else if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        FileKind::Webp
    } else {
        return Ok(FileKind::File);
    };
    if size > PICTURE_BYTES {
        return Err(InvalidFile::PictureBytes);
    }
    let dimensions = match kind {
        FileKind::Png => png(&head),
        FileKind::Jpeg => {
            file.take(size.saturating_sub(head.len() as u64))
                .read_to_end(&mut head)?;
            jpeg(&head)
        }
        FileKind::Gif => gif(&head),
        FileKind::Webp => webp(&head),
        FileKind::File => unreachable!(),
    };
    let (width, height) = dimensions.ok_or(InvalidFile::Header)?;
    if width == 0 || height == 0 {
        return Err(InvalidFile::Header);
    }
    if width.max(height) > PICTURE_SIDE {
        return Err(InvalidFile::Pixels);
    }
    Ok(kind)
}

fn png(head: &[u8]) -> Option<(u32, u32)> {
    if head.get(8..16)? != b"\0\0\0\x0dIHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes(head.get(16..20)?.try_into().ok()?),
        u32::from_be_bytes(head.get(20..24)?.try_into().ok()?),
    ))
}

fn gif(head: &[u8]) -> Option<(u32, u32)> {
    Some((
        u16::from_le_bytes(head.get(6..8)?.try_into().ok()?).into(),
        u16::from_le_bytes(head.get(8..10)?.try_into().ok()?).into(),
    ))
}

fn jpeg(head: &[u8]) -> Option<(u32, u32)> {
    let mut left = head.get(2..)?;
    loop {
        left = left.strip_prefix(&[0xff])?;
        while let Some(rest) = left.strip_prefix(&[0xff]) {
            left = rest;
        }
        let (&mark, rest) = left.split_first()?;
        if matches!(mark, 0xda | 0xd9 | 0x00) {
            return None;
        }
        if matches!(mark, 0x01 | 0xd0..=0xd7) {
            left = rest;
            continue;
        }
        let length = usize::from(u16::from_be_bytes(rest.first_chunk::<2>().copied()?));
        let body = rest.get(2..length)?;
        if matches!(mark, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            let height = u16::from_be_bytes(body.get(1..3)?.try_into().ok()?);
            let width = u16::from_be_bytes(body.get(3..5)?.try_into().ok()?);
            return Some((width.into(), height.into()));
        }
        left = rest.get(length..)?;
    }
}

fn webp(head: &[u8]) -> Option<(u32, u32)> {
    match head.get(12..16)? {
        b"VP8X" => {
            let read = |start| {
                let [a, b, c] = head.get(start..start + 3)?.try_into().ok()?;
                Some(u32::from_le_bytes([a, b, c, 0]) + 1)
            };
            Some((read(24)?, read(27)?))
        }
        b"VP8L" if head.get(20) == Some(&0x2f) => {
            let bits = u32::from_le_bytes(head.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8 " if head.get(23..26) == Some(b"\x9d\x01\x2a") => {
            let width = u16::from_le_bytes(head.get(26..28)?.try_into().ok()?);
            let height = u16::from_le_bytes(head.get(28..30)?.try_into().ok()?);
            Some(((width & 0x3fff).into(), (height & 0x3fff).into()))
        }
        _ => None,
    }
}
