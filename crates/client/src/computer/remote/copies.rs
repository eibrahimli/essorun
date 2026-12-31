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
use crate::{
    Error, Failure, History,
    computer::{SeenItem, SeenSession},
};

const SESSION_COPY: &str = "session copy";

/// A verified server copy and the server's presence report at the time of
/// the read. The state carries the machine's last change time.
#[derive(Debug)]
pub struct SessionCopy {
    pub history: History,
    pub online: bool,
    pub gaps: Vec<HistoryGap>,
    /// Resume cursor after this batch, including positions in reported gaps.
    pub through: u64,
}

/// The result of listing copies. Individual failures come with their session IDs.
#[derive(Debug)]
pub struct SessionListing {
    pub sessions: Vec<SessionCopy>,
    pub problems: Vec<CopyProblem>,
    pub online: bool,
}

#[derive(Debug)]
pub struct CopyProblem {
    pub session: Id,
    pub reason: Error,
}

/// A snapshot of the exact copies offered for deletion.
pub struct ForgetCopies {
    machine: Id,
    pairing: Id,
    sessions: Vec<Id>,
}

impl ForgetCopies {
    pub fn count(&self) -> usize {
        self.sessions.len()
    }
}

pub struct ForgottenCopies {
    pub confirmed: usize,
    pub not_attempted: usize,
    pub problem: Option<CopyProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryGap {
    pub first: u64,
    pub last: u64,
}

impl std::fmt::Display for HistoryGap {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.first == self.last {
            write!(out, "History has a gap at entry {}", self.first)
        } else {
            write!(
                out,
                "History has a gap from entry {} through {}",
                self.first, self.last
            )
        }
    }
}

struct Inventory {
    cursor: Option<Id>,
    with_state: bool,
    scanned: usize,
    more: bool,
}

impl Inventory {
    fn new(with_state: bool) -> Self {
        Self {
            cursor: None,
            with_state,
            scanned: 0,
            more: true,
        }
    }
}

struct InventoryRow {
    session: Id,
    tip: u64,
    number: u64,
    key: [u8; 24],
    bundled: Option<(Vec<u8>, Vec<u8>)>,
}

impl RemoteMachine {
    pub async fn review_forgetting(&self) -> Result<ForgetCopies, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        let sessions = self.former_inventory(&mut current).await?;
        Ok(ForgetCopies {
            machine: self.machine.clone(),
            pairing: self.pairing.clone(),
            sessions,
        })
    }

    async fn former_inventory(&self, current: &mut Current) -> Result<Vec<Id>, Error> {
        if current.list.removed_machine(&self.machine).is_none() {
            return Err(invalid(
                "only copies of a former machine can be forgotten here",
            ));
        }
        let mut inventory = Inventory::new(false);
        let mut sessions = Vec::new();
        while inventory.more {
            sessions.extend(
                self.inventory_page(current, &mut inventory)
                    .await?
                    .into_iter()
                    .map(|row| row.session),
            );
        }
        Ok(sessions)
    }

    pub async fn forget_copies(&self, review: ForgetCopies) -> Result<ForgottenCopies, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        if review.machine != self.machine
            || review.pairing != self.pairing
            || self.former_inventory(&mut current).await? != review.sessions
        {
            return Err(invalid("the copies changed. Review them again"));
        }
        let mut outcome = ForgottenCopies {
            confirmed: 0,
            not_attempted: review.sessions.len(),
            problem: None,
        };
        for session in review.sessions {
            outcome.not_attempted -= 1;
            let frame = self.session_frame(Kind::Forget, &session, &[]);
            if let Err(error) = wire::write(&mut current.peer, frame).await {
                let reason = match error {
                    ComputerError::Server(problem) if problem != Problem::Storage => {
                        super::server_refusal(problem)
                    }
                    error => super::no_answer(error),
                };
                outcome.problem = Some(CopyProblem { session, reason });
                break;
            }
            outcome.confirmed += 1;
        }
        Ok(outcome)
    }

    pub async fn sessions(&self, archived: bool) -> Result<SessionListing, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        let online = self.presence(&mut current).await?;
        let mut inventory = Inventory::new(true);
        let mut listing = SessionListing {
            sessions: Vec::new(),
            problems: Vec::new(),
            online,
        };
        while inventory.more {
            for row in self.inventory_page(&mut current, &mut inventory).await? {
                let result = if let Some((state, envelope)) = &row.bundled {
                    self.read_bundled(&mut computer, &mut current, &row, state, envelope, online)
                        .await
                } else {
                    self.read_copy(
                        &mut computer,
                        &mut current,
                        &row.session,
                        u64::MAX,
                        0,
                        online,
                    )
                    .await
                };
                match result {
                    Ok(Some(copy)) if copy.history.session.archived == archived => {
                        listing.sessions.push(copy)
                    }
                    Ok(_) => {}
                    Err(reason) => listing.problems.push(CopyProblem {
                        session: row.session,
                        reason,
                    }),
                }
            }
        }
        listing.sessions.sort_by(|a, b| {
            b.history
                .session
                .changed
                .cmp(&a.history.session.changed)
                .then_with(|| a.history.session.id.cmp(&b.history.session.id))
        });
        Ok(listing)
    }

    /// Use the inventory to resolve a prefix, then verify only the matching copies.
    pub async fn sessions_beginning_with(&self, prefix: &str) -> Result<Vec<SessionInfo>, Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        let mut inventory = Inventory::new(false);
        let mut found = Vec::new();
        while inventory.more {
            for row in self.inventory_page(&mut current, &mut inventory).await? {
                if row.session.as_str().starts_with(prefix) {
                    if let Some(copy) = self
                        .read_copy(
                            &mut computer,
                            &mut current,
                            &row.session,
                            u64::MAX,
                            0,
                            false,
                        )
                        .await?
                    {
                        found.push(copy.history.session);
                    }
                } else if row.session.as_str() > prefix {
                    return Ok(found);
                }
            }
        }
        Ok(found)
    }

    async fn inventory_page(
        &self,
        current: &mut Current,
        inventory: &mut Inventory,
    ) -> Result<Vec<InventoryRow>, Error> {
        let mut suffix = inventory
            .cursor
            .as_ref()
            .map(id_bytes)
            .unwrap_or_default()
            .to_vec();
        let body = if inventory.with_state {
            suffix.push(1);
            let frame = machine_frame(Kind::Inventory, &self.machine, &suffix);
            match wire::ask(&mut current.peer, frame, Kind::Data).await {
                Err(ComputerError::Server(Problem::Invalid)) if inventory.cursor.is_none() => {
                    inventory.with_state = false;
                    suffix.pop();
                    let frame = machine_frame(Kind::Inventory, &self.machine, &suffix);
                    wire::ask(&mut current.peer, frame, Kind::Data)
                        .await
                        .map_err(before)?
                }
                result => result.map_err(before)?,
            }
        } else {
            let frame = machine_frame(Kind::Inventory, &self.machine, &suffix);
            wire::ask(&mut current.peer, frame, Kind::Data)
                .await
                .map_err(before)?
        };
        let mut page = Page::read(&body).map_err(before)?;
        let mut rows = Vec::new();
        while let Some(bytes) = page.next_row().map_err(before)? {
            let mut fields = Fields::new(bytes);
            let session = fields.id().map_err(before)?;
            if inventory.cursor.as_ref().is_some_and(|id| *id >= session) {
                return Err(before(ComputerError::Protocol));
            }
            let tip = fields.number().map_err(before)?;
            fields.take(24).map_err(before)?;
            let number = fields.number().map_err(before)?;
            let key = fields.array().map_err(before)?;
            let bundled = if inventory.with_state {
                Some((
                    fields.part().map_err(before)?.to_vec(),
                    fields.part().map_err(before)?.to_vec(),
                ))
            } else {
                None
            };
            fields.end().map_err(before)?;
            inventory.cursor = Some(session.clone());
            rows.push(InventoryRow {
                session,
                tip,
                number,
                key,
                bundled,
            });
        }
        inventory.scanned += rows.len();
        inventory.more = page.more;
        if inventory.scanned > 100_000 || page.more && rows.is_empty() {
            return Err(before(ComputerError::Protocol));
        }
        Ok(rows)
    }

    async fn read_bundled(
        &self,
        computer: &mut Computer,
        current: &mut Current,
        row: &InventoryRow,
        state: &[u8],
        envelope: &[u8],
        online: bool,
    ) -> Result<Option<SessionCopy>, Error> {
        if state.is_empty() {
            return Err(missing_copy(&row.session));
        }
        let sealed = SealedEntry::from_bytes(state).map_err(before)?;
        if sealed.number != row.number || sealed.key.to_bytes() != row.key {
            return Err(before(ComputerError::Protocol));
        }
        let envelope = SessionEnvelope::from_bytes(envelope).map_err(before)?;
        let key = SessionKeys::new(&current.list, &self.machine, &row.session, &[envelope])
            .map_err(before)?;
        let (old, newest) = computer
            .recall(&self.machine, &row.session, no_entries())
            .map_err(before)?;
        let (info, state) = match open_state(&row.session, &sealed, &key, old.state, newest) {
            Err(ComputerError::Refused(Refused::Older)) => {
                return self
                    .read_copy(computer, current, &row.session, u64::MAX, 0, online)
                    .await;
            }
            result => result.map_err(before)?,
        };
        if row.tip < info.newest {
            return Err(invalid(HistoryGap {
                first: row.tip + 1,
                last: info.newest,
            }));
        }
        match computer.remember(
            &self.machine,
            &row.session,
            SeenSession {
                entries: Default::default(),
                state,
            },
        ) {
            Err(ComputerError::Refused(Refused::Older)) => {
                return self
                    .read_copy(computer, current, &row.session, u64::MAX, 0, online)
                    .await;
            }
            result => result.map_err(before)?,
        }
        Ok(Some(SessionCopy {
            history: History {
                session: info,
                entries: Vec::new(),
            },
            online,
            gaps: Vec::new(),
            through: 0,
        }))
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
        self.read_copy(computer, &mut current, session, after, most, online)
            .await?
            .ok_or_else(deleted_copy)
    }

    /// Wait for the first locked state after the machine confirms a new session.
    pub async fn wait_for_copy(&self, session: &Id) -> Result<(), Error> {
        let mut computer = self.computer()?;
        let mut current = self.connect(&mut computer).await?;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                match self
                    .read_copy(&mut computer, &mut current, session, u64::MAX, 0, false)
                    .await
                {
                    Ok(Some(_)) => return Ok(()),
                    Ok(None) => return Err(deleted_copy()),
                    Err(Error::NotSent(Failure::Refused(
                        essorun_core::api::Problem::NotFound { what, .. },
                    ))) if what == SESSION_COPY => {}
                    Err(error) => return Err(error),
                }
                loop {
                    let frame = current.peer.receive().await.map_err(before)?;
                    if frame.kind == Kind::DoorKey {
                        computer
                            .save_door(&current.id, current.address_generation, &current.peer)
                            .map_err(before)?;
                    }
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
        online: bool,
    ) -> Result<Option<SessionCopy>, Error> {
        for _ in 0..3 {
            let (last, known_entry) = computer
                .recall(&self.machine, session, no_entries())
                .map_err(before)?;
            let Some(sealed) = self.sealed_state(current, session).await? else {
                return Ok(None);
            };
            let key = self.session_keys(current, session).await?;
            let (info, state) =
                open_state(session, &sealed, &key, last.state, known_entry).map_err(before)?;
            let mut checked = SeenSession {
                entries: Default::default(),
                state,
            };
            let last = info
                .newest
                .min(after.saturating_add(u64::from(most).min(1000)));
            let mut entries = Vec::new();
            let mut gaps = Vec::new();
            let mut through = after;
            if through < last {
                let (old, _) = computer
                    .recall(&self.machine, session, (through + 1)..=last)
                    .map_err(before)?;
                while through < last {
                    let frame = self.session_frame(Kind::Entries, session, &through.to_be_bytes());
                    let bytes = wire::ask(&mut current.peer, frame, Kind::Data)
                        .await
                        .map_err(before)?;
                    let mut page = Page::read(&bytes).map_err(before)?;
                    let began = through;
                    while through < last {
                        let Some(row) = page.next_row().map_err(before)? else {
                            break;
                        };
                        let sealed = SealedEntry::from_bytes(row).map_err(before)?;
                        let number = sealed.number;
                        if number <= through {
                            return Err(before(ComputerError::Protocol));
                        }
                        if number > last {
                            break;
                        }
                        let mut seen = old.entries.get(&number).map(|&text| Seen { number, text });
                        let plain = key.open_entry(&sealed, number, &mut seen).map_err(before)?;
                        let entry: Entry = serde_json::from_slice(&plain)
                            .map_err(|_| before(ComputerError::Protocol))?;
                        if entry.number != number {
                            return Err(before(Refused::OtherPlace));
                        }
                        if number > through + 1 {
                            gaps.push(HistoryGap {
                                first: through + 1,
                                last: number - 1,
                            });
                        }
                        through = number;
                        entries.push(entry);
                        checked
                            .entries
                            .insert(number, seen.expect("verified entry").text);
                    }
                    if through < last && (!page.more || through == began) {
                        gaps.push(HistoryGap {
                            first: through + 1,
                            last,
                        });
                        through = last;
                    }
                }
            }
            match computer.remember(&self.machine, session, checked) {
                Ok(()) => {
                    return Ok(Some(SessionCopy {
                        history: History {
                            session: info,
                            entries,
                        },
                        online,
                        gaps,
                        through,
                    }));
                }
                // A concurrent reader may have verified a newer state during this read.
                Err(ComputerError::Refused(Refused::Older)) => {}
                Err(error) => return Err(before(error)),
            }
        }
        Err(invalid(
            "the session changed while it was being read. Try again",
        ))
    }

    async fn sealed_state(
        &self,
        current: &mut Current,
        session: &Id,
    ) -> Result<Option<SealedEntry>, Error> {
        let frame = self.session_frame(Kind::SessionState, session, &[]);
        match wire::ask(&mut current.peer, frame, Kind::Data).await {
            Ok(bytes) => Ok(Some(SealedEntry::from_bytes(&bytes).map_err(before)?)),
            Err(ComputerError::Server(Problem::Deleted)) => Ok(None),
            Err(ComputerError::Server(Problem::Missing)) => Err(missing_copy(session)),
            Err(error) => Err(before(error)),
        }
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

    /// A history stream. A broken connection restarts only the reads.
    pub async fn follow(&self, session: &Id, after: u64) -> Result<RemoteFollow, Error> {
        let computer = self.computer()?;
        let reader = Following {
            machine: self.clone(),
            session: session.clone(),
            after,
            computer,
        };
        let (send, receive) = mpsc::channel(2);
        let task = tokio::spawn(reader.run(send));
        Ok(RemoteFollow { receive, task })
    }
}

/// One copy or a change in the connection to the server.
#[derive(Debug)]
pub enum RemoteEvent {
    Copy(Box<SessionCopy>),
    Reconnecting(Option<String>),
    Reconnected,
}

struct Following {
    machine: RemoteMachine,
    session: Id,
    after: u64,
    computer: Computer,
}

type Feed = mpsc::Sender<Result<RemoteEvent, Error>>;

impl Following {
    async fn run(mut self, send: Feed) {
        let mut retry = essorun_connection::Backoff::default();
        let mut reconnecting = false;
        let mut explained_refusal = false;
        loop {
            match self.connected(&send, &mut retry, &mut reconnecting).await {
                Ok(()) => return,
                Err(Error::NotSent(
                    failure @ (Failure::Offline(_) | Failure::NoAnswer(_) | Failure::Lookup(_)),
                )) => {
                    let reason = match &failure {
                        Failure::Offline(cause)
                            if !explained_refusal
                                && matches!(
                                    cause.get_ref().and_then(|error| error.downcast_ref()),
                                    Some(essorun_connection::Error::LoginRefused)
                                ) =>
                        {
                            Some(cause.to_string())
                        }
                        _ => None,
                    };
                    explained_refusal |= reason.is_some();
                    if (!reconnecting || reason.is_some())
                        && send
                            .send(Ok(RemoteEvent::Reconnecting(reason)))
                            .await
                            .is_err()
                    {
                        return;
                    }
                    reconnecting = true;
                    tokio::time::sleep(retry.next_delay()).await;
                }
                Err(error) => {
                    let _ = send.send(Err(error)).await;
                    return;
                }
            }
        }
    }

    async fn connected(
        &mut self,
        send: &Feed,
        retry: &mut essorun_connection::Backoff,
        reconnecting: &mut bool,
    ) -> Result<(), Error> {
        let news = self.machine.connect(&mut self.computer).await?;
        let news_generation = news.address_generation;
        let mut news = news.peer;
        let mut read = self.machine.connect(&mut self.computer).await?;
        let mut online = self.machine.presence(&mut read).await?;
        loop {
            let copy = self
                .machine
                .read_copy(
                    &mut self.computer,
                    &mut read,
                    &self.session,
                    self.after,
                    limits::PAGE_ROWS as u32,
                    online,
                )
                .await?
                .ok_or_else(deleted_copy)?;
            if *reconnecting {
                if send.send(Ok(RemoteEvent::Reconnected)).await.is_err() {
                    return Ok(());
                }
                *reconnecting = false;
                *retry = essorun_connection::Backoff::default();
            }
            let through = copy.through;
            let more = through < copy.history.session.newest;
            if send
                .send(Ok(RemoteEvent::Copy(Box::new(copy))))
                .await
                .is_err()
            {
                return Ok(());
            }
            self.after = through;
            let mut change = Changes::default();
            if !more {
                while !change.ready() {
                    tokio::select! {
                        frame = news.receive() => {
                            let frame = frame.map_err(before)?;
                            if frame.kind == Kind::DoorKey {
                                self.computer.save_door(&read.id, news_generation, &news).map_err(before)?;
                            }
                            self.news(&frame, &mut change)?;
                        }
                        // Keep the idle read connection answering heartbeats too.
                        frame = read.peer.receive() => {
                            if frame.map_err(before)?.kind == Kind::DoorKey {
                                self.computer.save_door(&read.id, read.address_generation, &read.peer).map_err(before)?;
                            }
                        }
                    }
                }
            }
            for _ in 0..limits::CLIENT_NEWS {
                match tokio::time::timeout(std::time::Duration::ZERO, news.receive()).await {
                    Ok(frame) => {
                        let frame = frame.map_err(before)?;
                        if frame.kind == Kind::DoorKey {
                            self.computer
                                .save_door(&read.id, news_generation, &news)
                                .map_err(before)?;
                        }
                        self.news(&frame, &mut change)?;
                    }
                    Err(_) => break,
                }
            }
            if change.members {
                read = self.computer.refresh_current(read).await.map_err(before)?;
                if read.list.present_signer(&self.machine.machine).is_none()
                    && read.list.removed_machine(&self.machine.machine).is_none()
                {
                    return Err(invalid("the machine was removed from the signed list"));
                }
                online = self.machine.presence(&mut read).await?;
            } else if let Some(present) = change.online {
                online = present;
            }
        }
    }

    fn news(&self, frame: &Frame, change: &mut Changes) -> Result<(), Error> {
        match frame.kind {
            Kind::CopyChanged => change.copy |= self.machine.copy_changed(frame, &self.session)?,
            Kind::MembersChanged => change.members = true,
            Kind::MachineChanged => {
                let mut fields = Fields::new(&frame.body);
                let owner = fields.id().map_err(before)?;
                let present = fields.array::<1>().map_err(before)?;
                fields.end().map_err(before)?;
                if !matches!(present, [0] | [1]) {
                    return Err(before(ComputerError::Protocol));
                }
                if owner == self.machine.machine {
                    change.online = Some(present == [1]);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
struct Changes {
    copy: bool,
    members: bool,
    online: Option<bool>,
}

impl Changes {
    fn ready(&self) -> bool {
        self.copy || self.members || self.online.is_some()
    }
}

/// A history feed that holds no vault lock while it waits for news.
pub struct RemoteFollow {
    receive: mpsc::Receiver<Result<RemoteEvent, Error>>,
    task: JoinHandle<()>,
}

impl RemoteFollow {
    pub async fn next_event(&mut self) -> Option<Result<RemoteEvent, Error>> {
        self.receive.recv().await
    }

    pub async fn next(&mut self) -> Option<Result<SessionCopy, Error>> {
        loop {
            match self.next_event().await? {
                Ok(RemoteEvent::Copy(copy)) => return Some(Ok(*copy)),
                Ok(RemoteEvent::Reconnecting(_) | RemoteEvent::Reconnected) => {}
                Err(error) => return Some(Err(error)),
            }
        }
    }
}

impl Drop for RemoteFollow {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn no_entries() -> RangeInclusive<u64> {
    RangeInclusive::new(1, 0)
}

fn missing_copy(session: &Id) -> Error {
    Error::NotSent(Failure::Refused(essorun_core::api::Problem::NotFound {
        what: SESSION_COPY.into(),
        name: session.to_string(),
    }))
}

fn deleted_copy() -> Error {
    before(ComputerError::Server(Problem::Deleted))
}

fn open_state(
    session: &Id,
    sealed: &SealedEntry,
    keys: &SessionKeys,
    last: Option<SeenItem>,
    newest: u64,
) -> Result<(SessionInfo, Option<SeenItem>), ComputerError> {
    let mut state = last.map(|item| Seen {
        number: item.number,
        text: item.text,
    });
    let plain = keys.open_info(sealed, &mut state)?;
    let info: SessionInfo = serde_json::from_slice(&plain).map_err(|_| ComputerError::Protocol)?;
    if info.id != *session {
        return Err(Refused::OtherPlace.into());
    }
    if info.newest < newest {
        return Err(Refused::Older.into());
    }
    Ok((info, state.map(Into::into)))
}

fn id_bytes(id: &Id) -> &[u8] {
    id.as_str().as_bytes()
}

fn machine_frame(kind: Kind, machine: &Id, body: &[u8]) -> Frame {
    Frame::new(kind, [id_bytes(machine), body].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_deletion_after_inventory_is_distinct_from_a_missing_copy() {
        use crate::computer::remote::tests::Fixture;
        let mut fixture = Fixture::start().await;
        let gone = fixture.session("Removed copy", 0).await;
        let kept = fixture.session("Current copy", 0).await;
        let machine = &fixture.remote;
        let mut computer = machine.computer().unwrap();
        let mut current = machine.connect(&mut computer).await.unwrap();
        let page = machine
            .inventory_page(&mut current, &mut Inventory::new(false))
            .await
            .unwrap();
        assert!(page.iter().any(|row| row.session == gone));
        wire::write(
            &mut fixture.writer,
            Frame::new(Kind::Delete, id_bytes(&gone).to_vec()),
        )
        .await
        .unwrap();
        assert!(
            machine
                .read_copy(&mut computer, &mut current, &gone, u64::MAX, 0, true)
                .await
                .unwrap()
                .is_none()
        );
        let listing = machine.sessions(false).await.unwrap();
        assert!(listing.problems.is_empty());
        assert_eq!(listing.sessions[0].history.session.id, kept);
        assert!(machine.read(&Id::random(), 0, 0).await.is_err());
    }
}
