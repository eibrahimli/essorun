use std::collections::BTreeMap;

use crate::{Error, Frame, Kind, limits};

/// The latest invalidation for each place. A later notice replaces an earlier
/// one. These messages tell the reader to fetch the current data.
#[derive(Default)]
pub struct News {
    members: Option<Frame>,
    machines: BTreeMap<[u8; 16], Frame>,
    copies: BTreeMap<[u8; 32], Frame>,
    pong: bool,
}

impl News {
    pub(crate) fn clear_machines(&mut self) {
        self.machines.clear();
    }

    /// Returns reliable messages to the caller for separate delivery.
    pub fn mark(&mut self, frame: Frame) -> Result<Option<Frame>, Error> {
        self.mark_with_limit(frame, limits::NEWS_MARKS)
    }

    pub fn mark_with_limit(&mut self, frame: Frame, limit: usize) -> Result<Option<Frame>, Error> {
        let full = self.machines.len() + self.copies.len() >= limit;
        match frame.kind {
            Kind::MembersChanged if frame.body.len() == 40 => self.members = Some(frame),
            Kind::MachineChanged if frame.body.len() == 17 => {
                let key = frame.body[..16].try_into().unwrap();
                if full && !self.machines.contains_key(&key) {
                    return Err(Error::NewsFull);
                }
                self.machines.insert(key, frame);
            }
            Kind::CopyChanged => {
                let key = frame
                    .body
                    .as_slice()
                    .try_into()
                    .map_err(|_| Error::Invalid)?;
                if full && !self.copies.contains_key(&key) {
                    return Err(Error::NewsFull);
                }
                self.copies.insert(key, frame);
            }
            Kind::Pong if frame.body.is_empty() => self.pong = true,
            Kind::MembersChanged | Kind::MachineChanged | Kind::Pong => return Err(Error::Invalid),
            _ => return Ok(Some(frame)),
        }
        Ok(None)
    }

    pub fn take(&mut self) -> Option<Frame> {
        if std::mem::take(&mut self.pong) {
            return Some(Frame::empty(Kind::Pong));
        }
        self.members
            .take()
            .or_else(|| self.machines.pop_first().map(|(_, frame)| frame))
            .or_else(|| self.copies.pop_first().map(|(_, frame)| frame))
    }
}
