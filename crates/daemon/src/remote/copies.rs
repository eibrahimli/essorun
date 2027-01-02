//! Copies the sessions to the server.
//!
//! An idle daemon reads nothing here. It wakes up when a session tells its news,
//! and looks at all sessions only after a connect and rarely after that.
//!
//! What stops one session never stops the others, see [`Copies::stopped`].

use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    time::Duration,
};

use essorun_connection::{
    Error as WireError, Fields, Frame, Kind, Page, Problem, limits, put_part,
};
use essorun_core::{
    api::{Entry, Item, SessionInfo},
    devices::DeviceList,
    entry::{Kind as Content, SealedEntry},
    envelope::SessionKey,
    id::Id,
    keys::{KeyName, SigningKey},
};
use essorun_store::daemon::{CopyHead, Pairing};
use tokio::time::{Instant, sleep_until};

use super::wire::{Error, Peer};
use crate::{daemon::Daemon, news::News, point};

/// Many small changes go together.
const TOGETHER: Duration = Duration::from_millis(300);
/// The news say what changed. This finds what they should have said and did not.
const FULL_LOOK: Duration = Duration::from_secs(10 * 60);
const PAUSE: Duration = Duration::from_secs(5);
const SEALED_BYTES: usize = 155;
const MOST_SESSIONS: usize = 100_000;
const SPLIT: &str = "The server has more of it than this machine recorded sending. This can happen \
    after restoring a backup. Pair this machine again to copy all of it.";
const SHORTENED: &str = "This was shortened for the server copy. The full text is on the machine.";

/// A deletion that the server refused.
struct Retry {
    at: Instant,
    /// It doubles each time, so that many of them do not keep the server busy.
    pause: Duration,
    warning: String,
}

pub(super) struct Copies {
    /// What the server has.
    server: BTreeMap<Id, CopyHead>,
    /// How many entries and states of a session are not on the server yet.
    missing: BTreeMap<Id, u64>,
    /// What just changed is in front, and what is only behind is at the end. They
    /// take turns, so that neither waits for the other.
    todo: VecDeque<Id>,
    from_the_front: bool,
    deletions: BTreeSet<Id>,
    envelopes: HashSet<KeyName>,
    tried_gap: HashSet<Id>,
    /// These cannot be copied now, and why.
    stopped: BTreeMap<Id, String>,
    /// Nothing is done before this moment.
    rest: Instant,
    full_look: Instant,
    /// Why nothing can be copied now, and when it is tried again. A deletion that
    /// does not work has its own, so that neither stops the other.
    pause: Instant,
    problem: Option<String>,
    delete_retries: BTreeMap<Id, Retry>,
    /// Alternate when both queues have work that is due.
    last_was_deletion: bool,
}

impl Copies {
    pub async fn new(daemon: &Daemon, peer: &mut Peer<'_>, machine: &Id) -> Result<Self, Error> {
        let server = inventory(peer).await?;
        let ids = server.keys().cloned().collect::<Vec<_>>();
        let machine = machine.clone();
        // An older backup of the server can bring a deleted session back.
        let deletions = daemon
            .hub
            .database
            .read(move |store| {
                let mut deletions = store.copy_deletions(&machine)?;
                for id in ids {
                    if store.was_deleted(&id)? {
                        deletions.insert(id);
                    }
                }
                Ok(deletions)
            })
            .await?;
        let now = Instant::now();
        Ok(Self {
            server,
            deletions,
            missing: BTreeMap::new(),
            todo: VecDeque::new(),
            from_the_front: false,
            envelopes: HashSet::new(),
            tried_gap: HashSet::new(),
            stopped: BTreeMap::new(),
            rest: now,
            full_look: now,
            pause: now,
            problem: None,
            delete_retries: BTreeMap::new(),
            last_was_deletion: false,
        })
    }

    pub fn warning(&self) -> Option<String> {
        self.problem
            .as_ref()
            .or_else(|| {
                self.delete_retries
                    .values()
                    .next()
                    .map(|retry| &retry.warning)
            })
            .or(self.stopped.values().next())
            .cloned()
    }

    pub fn pending(&self) -> u64 {
        let missing = self.missing.values().sum::<u64>();
        missing.saturating_add(self.deletions.len() as u64)
    }

    /// Waits until there is something to do. It can be dropped at any time.
    pub async fn due(&self, news: &News) {
        let copy = (!self.todo.is_empty()).then_some(self.pause);
        let delete = self.next_deletion(Instant::now()).map(|(_, at)| at);
        let work = copy.into_iter().chain(delete).min();
        tokio::select! {
            () = sleep_until(work.unwrap_or(self.full_look).max(self.rest)) => {}
            () = async {
                news.something_changed().await;
                sleep_until(self.pause.max(self.rest)).await;
            } => {}
        }
    }

    /// Reports progress or a healthy idle check. An error ends the connection.
    pub async fn step(
        &mut self,
        daemon: &Daemon,
        peer: &mut Peer<'_>,
        pairing: &Pairing,
    ) -> Result<bool, Error> {
        let began = Instant::now();
        self.look(daemon, &pairing.machine).await?;
        let copying = self.pause <= began && !self.todo.is_empty();
        // Deletions can still work when the server is short of space.
        let worked = if let Some((id, due)) = self.next_deletion(began)
            && due <= began
            && (!copying || !self.last_was_deletion)
        {
            let id = id.clone();
            self.last_was_deletion = true;
            match self.delete(daemon, peer, &pairing.machine, &id).await {
                Ok(()) => true,
                Err(error) if error.ends_connection() => return Err(error),
                Err(error) => {
                    let before = self.delete_retries.get(&id);
                    let pause = before.map_or(PAUSE, |retry| (retry.pause * 2).min(FULL_LOOK));
                    let retry = Retry {
                        at: Instant::now() + pause,
                        pause,
                        warning: behind(&error),
                    };
                    self.delete_retries.insert(id, retry);
                    false
                }
            }
        } else if self.pause <= began
            && let Some(id) = self.take()
        {
            self.last_was_deletion = false;
            self.copy_or_stop(daemon, peer, pairing, id).await?
        } else {
            self.todo.is_empty() && self.deletions.is_empty() && self.warning().is_none()
        };
        let now = Instant::now();
        let deletes = self.next_deletion(now).is_some_and(|(_, due)| due <= now);
        self.rest = if self.todo.is_empty() && !deletes {
            now + TOGETHER
        } else if daemon.hub.places.count().0 != 0 {
            // An agent that works needs the disk and the processor more.
            now + (now - began) * 2
        } else {
            now
        };
        Ok(worked)
    }

    fn next_deletion(&self, now: Instant) -> Option<(&Id, Instant)> {
        self.deletions
            .iter()
            .find(|id| !self.delete_retries.contains_key(*id))
            .map(|id| (id, now))
            .or_else(|| {
                self.delete_retries
                    .iter()
                    .map(|(id, retry)| (id, retry.at))
                    .min_by_key(|(_, at)| *at)
            })
    }

    fn take(&mut self) -> Option<Id> {
        self.from_the_front = !self.from_the_front;
        if self.from_the_front {
            self.todo.pop_front()
        } else {
            self.todo.pop_back()
        }
    }

    async fn copy_or_stop(
        &mut self,
        daemon: &Daemon,
        peer: &mut Peer<'_>,
        pairing: &Pairing,
        id: Id,
    ) -> Result<bool, Error> {
        match self.copy(daemon, peer, pairing, &id).await {
            Ok(0) => {
                self.missing.remove(&id);
                self.problem = None;
                return Ok(true);
            }
            Ok(left) => {
                self.missing.insert(id.clone(), left);
                self.todo.push_back(id);
                self.problem = None;
                return Ok(true);
            }
            // Look once more at what the server really has, and compare again.
            Err(Error::Server(Problem::Gap | Problem::Missing))
                if self.tried_gap.insert(id.clone()) =>
            {
                self.server = inventory(peer).await?;
                self.envelopes.clear();
                self.full_look = Instant::now();
            }
            Err(error) if error.ends_connection() => return Err(error),
            Err(error) if error.is_temporary() => {
                self.todo.push_back(id);
                self.problem = Some(behind(&error));
                self.pause = Instant::now() + PAUSE;
            }
            Err(error) => self.stop(id, error),
        }
        Ok(false)
    }

    /// Goes on with the others. The next full look tries it again.
    fn stop(&mut self, id: Id, error: impl std::fmt::Display) {
        self.todo.retain(|one| *one != id);
        let why = format!("The copy of session {id} is paused. {error}");
        self.stopped.insert(id, why);
    }

    /// Finds out what is missing on the server.
    async fn look(&mut self, daemon: &Daemon, machine: &Id) -> Result<(), Error> {
        let all = self.full_look <= Instant::now();
        if all {
            point("remote/full-look");
        }
        // First the news: what comes while we read is seen the next time.
        let changed = daemon.hub.news.take_changed();
        if !all && changed.is_empty() {
            return Ok(());
        }
        let own = machine.clone();
        let ids = changed.clone();
        let (heads, deletions) = daemon
            .hub
            .database
            .read(move |store| {
                let heads = if all {
                    store.copy_heads()?
                } else {
                    let mut heads = Vec::new();
                    for id in ids {
                        heads.extend(store.copy_head(&id)?.map(|head| (id, head)));
                    }
                    heads
                };
                Ok((heads, store.copy_deletions(&own)?))
            })
            .await?;
        self.deletions.extend(deletions);
        if all {
            self.full_look = Instant::now() + FULL_LOOK;
            self.missing.clear();
            self.stopped.clear();
        } else {
            self.missing.retain(|id, _| !changed.contains(id));
        }
        for (id, local) in heads {
            let there = self.server.get(&id).copied().unwrap_or_default();
            let ahead = there.entry > local.sent_entry || there.state > local.sent_state;
            if ahead && !local.split {
                let machine = machine.clone();
                let id = id.clone();
                let saved = daemon
                    .hub
                    .database
                    .change(move |store| store.split_copy(&machine, &id));
                saved.await?;
            }
            if ahead || local.split {
                self.stop(id, SPLIT);
                continue;
            }
            let missing = local.entry - there.entry + u64::from(local.state > there.state);
            if missing == 0 {
                continue;
            }
            self.missing.insert(id.clone(), missing);
            if self.stopped.contains_key(&id) || self.todo.contains(&id) {
                continue;
            }
            if all {
                self.todo.push_back(id);
            } else {
                self.todo.push_front(id);
            }
        }
        Ok(())
    }

    /// The deletion stays noted until the server says that it is done.
    async fn delete(
        &mut self,
        daemon: &Daemon,
        peer: &mut Peer<'_>,
        machine: &Id,
        id: &Id,
    ) -> Result<(), Error> {
        let body = id.as_str().as_bytes().to_vec();
        peer.ask(Frame::new(Kind::Delete, body), Kind::Ok).await?;
        let (machine, deleted) = (machine.clone(), id.clone());
        daemon
            .hub
            .database
            .change(move |store| store.copy_deleted(&machine, &deleted))
            .await?;
        self.deletions.remove(id);
        self.delete_retries.remove(id);
        self.server.remove(id);
        self.stopped.remove(id);
        Ok(())
    }

    /// Sends the next part of a session, and says how much is still missing.
    async fn copy(
        &mut self,
        daemon: &Daemon,
        peer: &mut Peer<'_>,
        pairing: &Pairing,
        id: &Id,
    ) -> Result<u64, Error> {
        let before = self.server.get(id).copied().unwrap_or_default();
        let db = &daemon.hub.database;
        let copy = id.clone();
        let Some((info, number)) = db.change(move |store| store.copy_state(&copy)).await? else {
            return Ok(0);
        };
        // The server is not ahead: `look` found that out, and here nothing goes back.
        if before.entry >= info.newest && before.state >= number {
            return Ok(0);
        }
        let key = session_key(daemon, pairing, id).await?;
        if !self.envelopes.contains(&key.envelope().key) {
            peer.ask(
                Frame::new(Kind::Envelope, key.envelope().to_bytes()),
                Kind::Ok,
            )
            .await?;
            self.envelopes.insert(key.envelope().key);
        }
        let lock = Lock {
            key,
            list: pairing.list.clone(),
            signing: SigningKey::from_secret_bytes(&pairing.keys.signing.to_secret_bytes()),
        };
        let mut entries = Vec::new();
        if before.entry < info.newest {
            let copy = id.clone();
            let read =
                db.read(move |store| store.read(&copy, before.entry, limits::PAGE_ROWS as u32));
            let Some((_, more)) = read.await? else {
                return Ok(0);
            };
            entries = more;
            entries.retain(|entry| entry.number <= info.newest);
        }
        let newest = info.newest;
        let (sent, batch, state) = tokio::task::spawn_blocking(move || {
            let (sent, batch) = if before.entry < newest {
                let (sent, batch) = lock.entries(entries)?;
                (sent, Some(batch))
            } else {
                (newest, None)
            };
            // The state comes last, so it never names an entry that is not there.
            let state = (sent == newest)
                .then(|| lock.state(info, number))
                .transpose()?;
            Ok::<_, Error>((sent, batch, state))
        })
        .await
        .map_err(|_| Error::Text("The daemon could not prepare a session copy."))??;
        if let Some(batch) = batch {
            note(daemon, pairing, id, sent, 0).await?;
            peer.ask(batch, Kind::Ok).await?;
            self.server.entry(id.clone()).or_default().entry = sent;
        }
        let Some(state) = state else {
            return Ok(newest - sent + 1);
        };
        if before.state < number {
            note(daemon, pairing, id, 0, number).await?;
            peer.ask(state, Kind::Ok).await?;
            self.server.entry(id.clone()).or_default().state = number;
        }
        Ok(0)
    }
}

async fn note(
    daemon: &Daemon,
    pairing: &Pairing,
    session: &Id,
    entry: u64,
    state: u64,
) -> Result<(), Error> {
    let machine = pairing.machine.clone();
    let session = session.clone();
    daemon
        .hub
        .database
        .change(move |store| store.note_copy(&machine, &session, entry, state))
        .await?;
    Ok(())
}

fn behind(error: &Error) -> String {
    format!("The copy is behind. {error}")
}

/// What is needed to lock parts of one session.
struct Lock {
    key: SessionKey,
    list: DeviceList,
    signing: SigningKey,
}

impl Lock {
    /// As many as fit into one frame, and the number of the last one.
    fn entries(&self, entries: Vec<Entry>) -> Result<(u64, Frame), Error> {
        let mut batch = Vec::new();
        let mut newest = None;
        for entry in entries {
            let plain = entry_bytes(&entry)?;
            let bytes = self.seal(Content::Entry, entry.number, &plain)?;
            if bytes.len() + 4 > limits::PAGE && batch.is_empty() {
                return Ok((entry.number, Frame::new(Kind::Entry, bytes)));
            }
            if batch.len() + bytes.len() + 4 > limits::PAGE {
                break;
            }
            put_part(&mut batch, &bytes);
            newest = Some(entry.number);
        }
        let newest = newest.ok_or(Error::Text(
            "An entry is missing from the machine’s history.",
        ))?;
        Ok((newest, Frame::new(Kind::EntryBatch, batch)))
    }

    fn state(&self, info: SessionInfo, number: u64) -> Result<Frame, Error> {
        let bytes = self.seal(Content::Info, number, &state_bytes(info)?)?;
        Ok(Frame::new(Kind::Entry, bytes))
    }

    fn seal(&self, kind: Content, number: u64, plain: &[u8]) -> Result<Vec<u8>, Error> {
        let sealed = SealedEntry::lock(&self.key, kind, number, plain, &self.list, &self.signing)?;
        Ok(sealed.to_bytes())
    }
}

async fn session_key(daemon: &Daemon, pairing: &Pairing, id: &Id) -> Result<SessionKey, Error> {
    let copy = id.clone();
    let main = pairing.list.main().name();
    let db = &daemon.hub.database;
    if let Some(key) = db.read(move |store| store.session_key(&copy, main)).await? {
        return Ok(key);
    }
    let key = SessionKey::new(&pairing.list, id, &pairing.keys.signing)?;
    let own = pairing.machine.clone();
    Ok(db
        .change(move |store| {
            if !store.pairing_current(&own)? {
                return Err(essorun_store::Error::WrongStep);
            }
            store.save_session_key(&key)?;
            Ok(key)
        })
        .await?)
}

fn json(value: &impl serde::Serialize) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(value).map_err(|_| Error::Text("A session copy could not be written."))
}

fn entry_bytes(entry: &Entry) -> Result<Vec<u8>, Error> {
    let mut plain = json(entry)?;
    if plain.len() > limits::ENTRY - SEALED_BYTES {
        let short = Entry {
            item: Item::Notice {
                text: SHORTENED.into(),
            },
            ..entry.clone()
        };
        plain = json(&short)?;
    }
    Ok(plain)
}

fn state_bytes(mut info: SessionInfo) -> Result<Vec<u8>, Error> {
    let mut plain = json(&info)?;
    if plain.len() > limits::ENTRY - SEALED_BYTES {
        info.title = SHORTENED.into();
        info.settings.clear();
        info.branch.clear();
        info.workspace.clear();
        plain = json(&info)?;
    }
    Ok(plain)
}

async fn inventory(peer: &mut Peer<'_>) -> Result<BTreeMap<Id, CopyHead>, Error> {
    let mut cursor = Vec::new();
    let mut all = BTreeMap::new();
    loop {
        let data = peer
            .ask(Frame::new(Kind::Inventory, cursor.clone()), Kind::Data)
            .await?;
        let mut page = Page::read(&data)?;
        let mut count = 0;
        while let Some(row) = page.next_row()? {
            let mut fields = Fields::new(row);
            let id = fields.id()?;
            if id.as_str().as_bytes() <= cursor.as_slice() {
                return Err(WireError::Invalid.into());
            }
            cursor = id.as_str().as_bytes().into();
            let entry = fields.number()?;
            fields.take(KeyName::LENGTH)?;
            let state = fields.number()?;
            fields.take(KeyName::LENGTH)?;
            fields.end()?;
            if all.len() == MOST_SESSIONS {
                return Err(Error::Text(
                    "The server sent too many sessions. The connection was closed.",
                ));
            }
            all.insert(
                id,
                CopyHead {
                    entry,
                    state,
                    ..CopyHead::default()
                },
            );
            count += 1;
        }
        if !page.more {
            return Ok(all);
        }
        if count == 0 {
            return Err(WireError::Invalid.into());
        }
    }
}
