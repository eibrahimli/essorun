use std::ops::RangeInclusive;

use essorun_connection::{Fields, Frame, Kind, Page, Problem, limits};
use essorun_core::{
    Refused,
    api::{Entry, SessionInfo},
    entry::{SealedEntry, Seen},
    envelope::{SessionEnvelope, SessionKeys},
    id::Id,
};
use tokio::{sync::mpsc, task::JoinHandle};

use super::{Computer, ComputerError, Current, RemoteMachine, before, invalid, wire};
use crate::{Error, Failure, History, computer::SeenSession};

const SESSION_COPY: &str = "session copy";

/// A verified server copy and the server's presence report at the time of
/// the read. The state carries the machine's last change time.
#[derive(Debug)]
pub struct SessionCopy {
    pub history: History,
    pub online: bool,
}

impl RemoteMachine {
    pub async fn sessions(&self, archived: bool) -> Result<Vec<SessionCopy>, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        let online = self.presence(&mut current).await?;
        let mut cursor = None::<Id>;
        let mut all = Vec::new();
        loop {
            let frame = machine_frame(
                Kind::Inventory,
                &self.machine,
                cursor.as_ref().map(id_bytes).unwrap_or_default(),
            );
            let bytes = wire::ask(&mut current.peer, frame, Kind::Data)
                .await
                .map_err(before)?;
            let mut page = Page::read(&bytes).map_err(before)?;
            let mut rows = 0;
            while let Some(row) = page.next_row().map_err(before)? {
                let mut fields = Fields::new(row);
                let session = fields.id().map_err(before)?;
                if cursor.as_ref().is_some_and(|id| *id >= session) {
                    return Err(before(ComputerError::Protocol));
                }
                fields.take(8 + 24).map_err(before)?;
                let state = fields.number().map_err(before)?;
                fields.take(24).map_err(before)?;
                fields.end().map_err(before)?;
                rows += 1;
                cursor = Some(session.clone());
                if state == 0 {
                    continue;
                }
                let history = self
                    .read_copy(&mut computer, &mut current, &session, u64::MAX, 0)
                    .await?;
                if history.session.archived == archived {
                    all.push(SessionCopy { history, online });
                }
            }
            if !page.more {
                all.sort_by(|a, b| {
                    b.history
                        .session
                        .changed
                        .cmp(&a.history.session.changed)
                        .then_with(|| a.history.session.id.cmp(&b.history.session.id))
                });
                return Ok(all);
            }
            if rows == 0 || all.len() > 100_000 {
                return Err(before(ComputerError::Protocol));
            }
        }
    }

    pub async fn read(&self, session: &Id, after: u64, most: u32) -> Result<SessionCopy, Error> {
        let mut computer = self.computer()?;
        self.read_with(&mut computer, session, after, most).await
    }

    async fn read_with(
        &self,
        computer: &mut Computer,
        session: &Id,
        after: u64,
        most: u32,
    ) -> Result<SessionCopy, Error> {
        let mut current = self.connect(computer).await?;
        let online = self.presence(&mut current).await?;
        let history = self
            .read_copy(computer, &mut current, session, after, most)
            .await?;
        Ok(SessionCopy { history, online })
    }

    /// Wait for the first locked state after the machine confirms a new session.
    pub async fn wait_for_copy(&self, session: &Id) -> Result<(), Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                match self
                    .read_copy(&mut computer, &mut current, session, u64::MAX, 0)
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(Error::NotSent(Failure::Refused(
                        essorun_core::api::Problem::NotFound { what, .. },
                    ))) if what == SESSION_COPY => {}
                    Err(error) => return Err(error),
                }
                loop {
                    let frame = current.peer.receive().await.map_err(before)?;
                    if self.copy_changed(&frame, session)? {
                        break;
                    }
                }
            }
        })
        .await
        .map_err(|_| invalid("the first session state has not arrived"))?
    }

    async fn read_copy(
        &self,
        computer: &mut Computer,
        current: &mut Current,
        session: &Id,
        after: u64,
        most: u32,
    ) -> Result<History, Error> {
        for _ in 0..3 {
            let (history, seen) = self
                .verify_copy(computer, current, session, after, most)
                .await?;
            match computer.remember(&self.machine, session, seen) {
                Ok(()) => return Ok(history),
                // Another reader just recorded a newer state. Compare a fresh
                // server reply with that checkpoint before reporting a rollback.
                Err(ComputerError::Refused(Refused::Older)) => {}
                Err(error) => return Err(before(error)),
            }
        }
        Err(invalid(
            "the session changed while it was being read. Try again",
        ))
    }

    async fn verify_copy(
        &self,
        computer: &Computer,
        current: &mut Current,
        session: &Id,
        after: u64,
        most: u32,
    ) -> Result<(History, SeenSession), Error> {
        let (last, known_entry) = computer
            .recall(&self.machine, session, RangeInclusive::new(1, 0))
            .map_err(before)?;
        let frame = self.session_frame(Kind::SessionState, session, &[]);
        let bytes = wire::ask(&mut current.peer, frame, Kind::Data)
            .await
            .map_err(|error| match error {
                ComputerError::Server(Problem::Missing) => {
                    Error::NotSent(Failure::Refused(essorun_core::api::Problem::NotFound {
                        what: SESSION_COPY.into(),
                        name: session.to_string(),
                    }))
                }
                error => before(error),
            })?;
        let key = self.session_keys(current, session).await?;
        let sealed = SealedEntry::from_bytes(&bytes).map_err(before)?;
        let mut state = last.state.map(|item| Seen {
            number: item.number,
            text: item.text,
        });
        let plain = key.open_info(&sealed, &mut state).map_err(before)?;
        let info: SessionInfo =
            serde_json::from_slice(&plain).map_err(|_| before(ComputerError::Protocol))?;
        if info.id != *session {
            return Err(before(Refused::OtherPlace));
        }
        if info.newest < known_entry {
            return Err(before(Refused::Older));
        }
        let mut checked = SeenSession {
            entries: Default::default(),
            state: state.map(Into::into),
        };
        let mut entries = Vec::new();
        let wanted = u64::from(most).min(1000);
        let last = info.newest.min(after.saturating_add(wanted));
        let mut number = after.saturating_add(1);
        let (old, _) = computer
            .recall(&self.machine, session, number..=last)
            .map_err(before)?;
        while number <= last && most != 0 && after != u64::MAX {
            let frame = self.session_frame(Kind::Entries, session, &(number - 1).to_be_bytes());
            let bytes = wire::ask(&mut current.peer, frame, Kind::Data)
                .await
                .map_err(before)?;
            let mut page = Page::read(&bytes).map_err(before)?;
            let mut rows = 0;
            while number <= last {
                let Some(row) = page.next_row().map_err(before)? else {
                    break;
                };
                let sealed = SealedEntry::from_bytes(row).map_err(before)?;
                if sealed.number != number {
                    return Err(invalid(format!("history has a gap at entry {number}")));
                }
                let mut seen = old.entries.get(&number).map(|&text| Seen { number, text });
                let plain = key.open_entry(&sealed, number, &mut seen).map_err(before)?;
                let entry: Entry =
                    serde_json::from_slice(&plain).map_err(|_| before(ComputerError::Protocol))?;
                if entry.number != number {
                    return Err(before(Refused::OtherPlace));
                }
                entries.push(entry);
                checked
                    .entries
                    .insert(number, seen.expect("verified entry").text);
                rows += 1;
                let Some(next) = number.checked_add(1) else {
                    break;
                };
                number = next;
            }
            if entries.last().is_some_and(|entry| entry.number == last) {
                break;
            }
            if number <= last && (rows == 0 || !page.more) {
                return Err(invalid(format!("history has a gap at entry {number}")));
            }
        }
        Ok((
            History {
                session: info,
                entries,
            },
            checked,
        ))
    }

    async fn session_keys(
        &self,
        current: &mut Current,
        session: &Id,
    ) -> Result<SessionKeys, Error> {
        let mut cursor: Option<[u8; 24]> = None;
        let mut keys = Vec::new();
        loop {
            let frame = self.session_frame(
                Kind::Envelopes,
                session,
                cursor.as_ref().map(<[_; 24]>::as_slice).unwrap_or_default(),
            );
            let bytes = wire::ask(&mut current.peer, frame, Kind::Data)
                .await
                .map_err(before)?;
            let mut page = Page::read(&bytes).map_err(before)?;
            let mut rows = 0;
            while let Some(row) = page.next_row().map_err(before)? {
                let envelope = SessionEnvelope::from_bytes(row).map_err(before)?;
                let next = envelope.key.to_bytes();
                if cursor.is_some_and(|before| before >= next) {
                    return Err(before(ComputerError::Protocol));
                }
                cursor = Some(next);
                keys.push(envelope);
                rows += 1;
            }
            if !page.more {
                return SessionKeys::new(&current.list, &self.machine, session, &keys)
                    .map_err(before);
            }
            if rows == 0 || keys.len() > 100_000 {
                return Err(before(ComputerError::Protocol));
            }
        }
    }

    fn session_frame(&self, kind: Kind, session: &Id, extra: &[u8]) -> Frame {
        machine_frame(kind, &self.machine, &[id_bytes(session), extra].concat())
    }

    fn copy_changed(&self, frame: &Frame, session: &Id) -> Result<bool, Error> {
        if frame.kind != Kind::CopyChanged {
            return Ok(false);
        }
        let mut fields = Fields::new(&frame.body);
        let machine = fields.id().map_err(before)?;
        let changed = fields.id().map_err(before)?;
        fields.end().map_err(before)?;
        Ok(machine == self.machine && changed == *session)
    }

    /// The latest state and history, then changes as the server announces
    /// them. Cancelling a wait preserves the reader. Dropping closes it.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<RemoteFollow, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        let machine = self.clone();
        let session = session.clone();
        let (send, receive) = mpsc::channel(2);
        let task = tokio::spawn(async move {
            let result = async {
                let mut after = after;
                loop {
                    let copy = machine
                        .read_with(&mut computer, &session, after, limits::PAGE_ROWS as u32)
                        .await?;
                    let more = copy
                        .history
                        .entries
                        .last()
                        .is_some_and(|entry| entry.number < copy.history.session.newest);
                    if let Some(entry) = copy.history.entries.last() {
                        after = entry.number;
                    }
                    if send.send(Ok(copy)).await.is_err() {
                        return Ok(());
                    }
                    if more {
                        continue;
                    }
                    loop {
                        let frame = current.peer.receive().await.map_err(before)?;
                        let mut fields = Fields::new(&frame.body);
                        let changed = match frame.kind {
                            Kind::CopyChanged => machine.copy_changed(&frame, &session)?,
                            Kind::MachineChanged => {
                                let owner = fields.id().map_err(before)?;
                                owner == machine.machine
                            }
                            Kind::MembersChanged => true,
                            _ => false,
                        };
                        if changed {
                            break;
                        }
                    }
                }
            }
            .await;
            if let Err(error) = result {
                let _ = send.send(Err(error)).await;
            }
        });
        Ok(RemoteFollow { receive, task })
    }
}

/// A history feed that holds no vault lock while it waits for news.
pub struct RemoteFollow {
    receive: mpsc::Receiver<Result<SessionCopy, Error>>,
    task: JoinHandle<()>,
}

impl RemoteFollow {
    pub async fn next(&mut self) -> Option<Result<SessionCopy, Error>> {
        self.receive.recv().await
    }
}

impl Drop for RemoteFollow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn id_bytes(id: &Id) -> &[u8] {
    id.as_str().as_bytes()
}

fn machine_frame(kind: Kind, machine: &Id, body: &[u8]) -> Frame {
    Frame::new(kind, [id_bytes(machine), body].concat())
}
