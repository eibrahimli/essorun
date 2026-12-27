use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    time::Duration,
};

use essorun_connection::{
    Client, Error as WireError, Fields, Frame, Kind, Page, Problem, limits, put_part,
};
use essorun_core::{
    Refused,
    api::{Entry, Item, SessionInfo},
    devices::DeviceList,
    entry::{Kind as Content, SealedEntry},
    envelope::SessionKey,
    id::Id,
    keys::{KeyName, SigningKey},
};
use essorun_store::daemon::{CopyHead, Pairing};
use tokio::time::Instant;

use super::{
    COPY_INTERVAL,
    wire::{Error, ask},
};
use crate::daemon::Daemon;

const PAUSE: Duration = Duration::from_secs(5);
const SEALED_BYTES: usize = 155;
const SHORTENED: &str = "This was shortened for the server copy. The full text is on the machine.";

pub(super) struct Copies {
    server: BTreeMap<Id, CopyHead>,
    todo: VecDeque<Id>,
    deletions: BTreeSet<Id>,
    envelopes: HashSet<KeyName>,
    tried_gap: HashSet<Id>,
    blocked: BTreeSet<Id>,
    refresh: Instant,
    pause: Instant,
    delete_retry: Instant,
    outstanding: u64,
    problem: Option<String>,
    stuck: Option<String>,
}

impl Copies {
    pub async fn new(daemon: &Daemon, client: &mut Client, machine: &Id) -> Result<Self, Error> {
        let server = inventory(client).await?;
        let ids = server.keys().cloned().collect::<Vec<_>>();
        let mut deletions = daemon
            .hub
            .database
            .read(move |store| {
                let mut ids_to_delete = BTreeSet::new();
                for id in ids {
                    if store.was_deleted(&id)? {
                        ids_to_delete.insert(id);
                    }
                }
                Ok(ids_to_delete)
            })
            .await?;
        let machine = machine.clone();
        deletions.extend(
            daemon
                .hub
                .database
                .read(move |store| store.copy_deletions(&machine))
                .await?,
        );
        Ok(Self {
            server,
            deletions,
            todo: VecDeque::new(),
            envelopes: HashSet::new(),
            tried_gap: HashSet::new(),
            blocked: BTreeSet::new(),
            refresh: Instant::now(),
            pause: Instant::now(),
            delete_retry: Instant::now(),
            outstanding: 0,
            problem: None,
            stuck: None,
        })
    }

    pub fn warning(&self) -> Option<String> {
        self.problem.clone().or_else(|| self.stuck.clone())
    }

    pub fn pending(&self) -> u64 {
        self.outstanding.saturating_add(self.deletions.len() as u64)
    }

    pub async fn step(
        &mut self,
        daemon: &Daemon,
        client: &mut Client,
        pairing: &Pairing,
    ) -> Result<bool, Error> {
        // Deletions can still work when the server is short of space.
        if self.refresh <= Instant::now() {
            self.scan(daemon, &pairing.machine).await?;
        }
        let result = if let Some(id) = self.deletions.first().cloned()
            && self.delete_retry <= Instant::now()
        {
            let result = self.delete(daemon, client, &pairing.machine, id).await;
            if result.is_err() {
                self.delete_retry = Instant::now() + PAUSE;
            }
            result
        } else if self.pause > Instant::now() {
            return Ok(false);
        } else if let Some(id) = self.todo.pop_front() {
            match self.copy(daemon, client, pairing, &id).await {
                Ok(more) => {
                    if more {
                        self.todo.push_back(id);
                    }
                    Ok(())
                }
                Err(Error::Server(Problem::Gap | Problem::Missing))
                    if self.tried_gap.insert(id.clone()) =>
                {
                    self.server = inventory(client).await?;
                    self.envelopes.clear();
                    self.todo.push_front(id);
                    Ok(())
                }
                Err(
                    error @ (Error::Server(
                        Problem::Deleted | Problem::OlderState | Problem::Gap | Problem::Missing,
                    )
                    | Error::Refused(Refused::Older)),
                ) => {
                    self.stuck = Some(format!("The copy of session {id} is paused. {error}"));
                    self.blocked.insert(id);
                    Ok(())
                }
                Err(error) => {
                    self.todo.push_front(id);
                    Err(error)
                }
            }
        } else {
            return Ok(false);
        };
        match result {
            Ok(()) => {
                if self.pause <= Instant::now() {
                    self.problem = None;
                }
                Ok(!self.todo.is_empty() || !self.deletions.is_empty())
            }
            Err(
                error @ (Error::Server(Problem::DiskFull | Problem::Busy | Problem::Storage)
                | Error::Store(_)),
            ) => {
                self.problem = Some(format!("The copy is behind. {error}"));
                self.pause = Instant::now() + PAUSE;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    async fn scan(&mut self, daemon: &Daemon, machine: &Id) -> Result<(), Error> {
        self.refresh = Instant::now() + COPY_INTERVAL;
        let machine = machine.clone();
        let (heads, deletions) = daemon
            .hub
            .database
            .read(move |store| Ok((store.copy_heads()?, store.copy_deletions(&machine)?)))
            .await?;
        self.deletions.extend(deletions);
        self.outstanding = 0;
        let mut dirty = BTreeSet::new();
        for (id, local) in heads {
            let remote = self.server.get(&id).copied().unwrap_or_default();
            if remote.entry > local.entry || remote.state > local.state {
                self.stuck = Some(format!(
                    "The copy of session {id} is ahead of this machine. {}",
                    Refused::Older
                ));
                self.blocked.insert(id);
                continue;
            }
            let missing = local.entry - remote.entry + u64::from(local.state > remote.state);
            if missing != 0 && !self.blocked.contains(&id) {
                dirty.insert(id);
            }
            self.outstanding = self.outstanding.saturating_add(missing);
        }
        self.todo.retain(|id| dirty.remove(id));
        self.todo.extend(dirty);
        Ok(())
    }

    async fn delete(
        &mut self,
        daemon: &Daemon,
        client: &mut Client,
        machine: &Id,
        id: Id,
    ) -> Result<(), Error> {
        let body = id.as_str().as_bytes().to_vec();
        match ask(client, Frame::new(Kind::Delete, body), Kind::Ok).await {
            Ok(_) | Err(Error::Server(Problem::Deleted)) => {}
            Err(error) => return Err(error),
        }
        let (machine, deleted) = (machine.clone(), id.clone());
        daemon
            .hub
            .database
            .change(move |store| store.copy_deleted(&machine, &deleted))
            .await?;
        self.deletions.remove(&id);
        self.server.remove(&id);
        self.blocked.remove(&id);
        if self.blocked.is_empty() {
            self.stuck = None;
        }
        Ok(())
    }

    async fn copy(
        &mut self,
        daemon: &Daemon,
        client: &mut Client,
        pairing: &Pairing,
        id: &Id,
    ) -> Result<bool, Error> {
        let before = self.server.get(id).copied().unwrap_or_default();
        let db = &daemon.hub.database;
        let copy = id.clone();
        let Some((info, number)) = db.change(move |store| store.copy_state(&copy)).await? else {
            return Ok(false);
        };
        if before.entry > info.newest || before.state > number {
            return Err(Refused::Older.into());
        }
        if before.entry == info.newest && before.state == number {
            return Ok(false);
        }
        let key = session_key(daemon, pairing, id).await?;
        if !self.envelopes.contains(&key.envelope().key) {
            ask(
                client,
                Frame::new(Kind::Envelope, key.envelope().to_bytes()),
                Kind::Ok,
            )
            .await?;
            self.envelopes.insert(key.envelope().key);
        }
        let list = pairing.list.clone();
        let signing = SigningKey::from_secret_bytes(&pairing.keys.signing.to_secret_bytes());
        if before.entry < info.newest {
            let copy = id.clone();
            let Some((_, mut entries)) = db
                .read(move |store| store.read(&copy, before.entry, limits::PAGE_ROWS as u32))
                .await?
            else {
                return Ok(false);
            };
            entries.retain(|entry| entry.number <= info.newest);
            let (newest, frame) =
                tokio::task::spawn_blocking(move || pack_entries(&key, &list, &signing, entries))
                    .await
                    .map_err(|_| Error::Text("The daemon could not prepare a session copy."))??;
            ask(client, frame, Kind::Ok).await?;
            self.server.entry(id.clone()).or_default().entry = newest;
            self.outstanding = self.outstanding.saturating_sub(newest - before.entry);
            return Ok(newest < info.newest || before.state < number);
        }
        let bytes = tokio::task::spawn_blocking(move || {
            let plain = state_bytes(info)?;
            seal(&key, &list, &signing, Content::Info, number, &plain)
        })
        .await
        .map_err(|_| Error::Text("The daemon could not prepare a session copy."))??;
        ask(client, Frame::new(Kind::Entry, bytes), Kind::Ok).await?;
        self.server.entry(id.clone()).or_default().state = number;
        self.outstanding = self.outstanding.saturating_sub(1);
        Ok(false)
    }
}

fn pack_entries(
    key: &SessionKey,
    list: &DeviceList,
    signing: &SigningKey,
    entries: Vec<Entry>,
) -> Result<(u64, Frame), Error> {
    let mut batch = Vec::new();
    let mut newest = None;
    for entry in entries {
        let plain = entry_bytes(&entry)?;
        let bytes = seal(key, list, signing, Content::Entry, entry.number, &plain)?;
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

fn seal(
    key: &SessionKey,
    list: &DeviceList,
    signing: &SigningKey,
    kind: Content,
    number: u64,
    plain: &[u8],
) -> Result<Vec<u8>, Error> {
    Ok(SealedEntry::lock(key, kind, number, plain, list, signing)?.to_bytes())
}

async fn inventory(client: &mut Client) -> Result<BTreeMap<Id, CopyHead>, Error> {
    let mut cursor = Vec::new();
    let mut all = BTreeMap::new();
    loop {
        let data = ask(
            client,
            Frame::new(Kind::Inventory, cursor.clone()),
            Kind::Data,
        )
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
            all.insert(id, CopyHead { entry, state });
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
