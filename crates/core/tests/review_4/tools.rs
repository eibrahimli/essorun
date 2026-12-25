//! Sessions, and a machine that the phone puts in the place of another one.

use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Request},
    command::{Command, SeenInMemory},
    devices::{DeviceList, Edit, Kind as Who, Known},
    entry::{Context, Kind, SealedEntry},
    envelope::{KeyFor, Numbers, SessionEnvelope, SessionKeys},
    id::Id,
    keys::{DeviceKeys, SessionKey},
    members::ServerState,
};

use crate::{
    forge::{Forged, M},
    world::{Person, World, somebody},
};

pub const NOW: Moment = Moment(1_800_000_000_000);

/// A session as the server has it: everything that machines sent for it.
pub struct Session {
    pub id: Id,
    pub machine: Id,
    pub key: SessionKey,
    pub envelopes: Vec<SessionEnvelope>,
    pub entries: Vec<SealedEntry>,
}

pub fn lock(
    by: &Person,
    session: &Id,
    key: &SessionKey,
    kind: Kind,
    number: u64,
    text: &str,
) -> Result<SealedEntry, CannotLock> {
    let place = Context {
        session: session.clone(),
        number,
        kind,
    };
    SealedEntry::lock(&place, text.as_bytes(), key, &by.list, &by.keys.signing)
}

impl Session {
    pub fn new(by: &Person, texts: &[&str]) -> Self {
        let id = Id::random();
        let new = KeyFor::NewSession;
        let (list, signing) = (&by.list, &by.keys.signing);
        let (key, envelope) = SessionEnvelope::new_key(list, &id, by.id(), signing, new).unwrap();
        let mut session = Self {
            id,
            machine: by.id().clone(),
            key,
            envelopes: vec![envelope],
            entries: Vec::new(),
        };
        session.write(by, texts);
        session
    }

    pub fn write(&mut self, by: &Person, texts: &[&str]) {
        for text in texts {
            let number = self.entries.len() as u64;
            let entry = lock(by, &self.id, &self.key, Kind::Entry, number, text);
            self.entries.push(entry.unwrap());
        }
    }

    pub fn next(
        &self,
        by: &Person,
        last: &SessionEnvelope,
        entry: u64,
    ) -> Result<(SessionKey, SessionEnvelope), CannotLock> {
        let first = Numbers { entry, info: entry };
        let purpose = KeyFor::Continue { last, first };
        SessionEnvelope::new_key(&by.list, &self.id, &self.machine, &by.keys.signing, purpose)
    }

    /// Goes on after the newest envelope, with the next free number.
    pub fn go_on(&mut self, by: &Person) -> Result<(), CannotLock> {
        let last = self.envelopes.last().unwrap();
        let (key, envelope) = self.next(by, last, self.entries.len() as u64)?;
        self.key = key;
        self.envelopes.push(envelope);
        Ok(())
    }

    pub fn keys(&self, list: &DeviceList) -> Result<SessionKeys, Refused> {
        SessionKeys::new(list, &self.machine, &self.id, &self.envelopes)
    }

    /// Everything that somebody can read, or the first problem.
    pub fn read(&self, list: &DeviceList) -> Result<Vec<String>, Refused> {
        let keys = self.keys(list)?;
        let read = self.entries.iter().enumerate().map(|(number, entry)| {
            let text = keys.open_entry(entry, number as u64, &mut None)?;
            Ok(String::from_utf8(text).unwrap())
        });
        read.collect()
    }
}

/// The phone puts a machine of its own in the place of `old`, with the same id.
/// The server is honest, and takes it.
pub fn phone_puts_a_machine_there(w: &mut World, old: &Id) -> Person {
    let keys = DeviceKeys::random();
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    let new = M::new(old.as_str(), keys.id(), &w.phone.keys.signing);
    let id = old.as_str().as_bytes();
    forged.link.machines.retain(|m| m.id != id);
    forged.link.machines.push(new);
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    w.phone.follow(&w.server).unwrap();
    let known = Known {
        id: old.clone(),
        device: keys.id(),
        name: somebody("vps").1.name,
    };
    Person {
        keys,
        known,
        list: w.phone.list.clone(),
    }
}

/// The user sees what happened: the phone goes, and everybody that it added.
pub fn remove_the_phone(mac: &mut Person, server: &mut ServerState, phone: &Person) {
    mac.follow(server).unwrap();
    let theirs = mac.list.added_by(phone.signer()).into_iter();
    let theirs = theirs.map(|m| m.device.signer);
    let gone = theirs.chain([phone.signer()]).collect::<Vec<_>>();
    let (signers, words) = (&gone[..], None);
    mac.change(server, Edit::Remove { signers, words });
}

/// A machine with this id, and new keys.
pub fn pair_again(mac: &mut Person, server: &mut ServerState, id: &Id) -> Person {
    let (keys, mut known) = somebody("vps");
    known.id = id.clone();
    mac.pair_as(server, Who::Machine, (keys, known))
}

pub fn command(from: &Person, to: &Person, sent: Moment) -> Command {
    Command {
        id: Id::random(),
        from: from.signer(),
        to: to.id().clone(),
        sent,
        request: Request::Status,
    }
}

/// Does this machine do what this device says?
pub fn obeys(machine: &Person, device: &Person) -> Result<(), Refused> {
    let command = command(device, machine, NOW);
    let locked = command.lock(&device.keys.signing, &device.list).unwrap();
    let seen = &mut SeenInMemory::default();
    let run = locked.open(&machine.keys, machine.id(), &machine.list, NOW, seen);
    run.map(drop)
}
