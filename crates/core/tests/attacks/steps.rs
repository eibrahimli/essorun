//! Small steps that several tests need.

use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Request},
    command::{Command, LockedCommand, SeenCommands, SeenInMemory},
    devices::{DeviceList, Edit},
    entry::{Kind, SealedEntry},
    envelope::{SessionEnvelope, SessionKey, SessionKeys},
    id::Id,
    keys::{DeviceKeys, Signer},
    members::{Change, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Forged, M, MACHINE, link_of, name_of},
    world::{Person, World},
};

pub const NOW: Moment = Moment(1_800_000_000_000);
pub const MINUTE: i64 = 60 * 1000;

/// What the server has of one copy of a session.
#[derive(Clone)]
pub struct Copy {
    pub id: Id,
    pub machine: Id,
    pub envelopes: Vec<SessionEnvelope>,
    pub entries: Vec<SealedEntry>,
}

pub fn key(by: &Person, session: &Id) -> SessionKey {
    SessionKey::new(&by.list, session, &by.keys.signing).unwrap()
}

pub fn lock(
    by: &Person,
    key: &SessionKey,
    kind: Kind,
    number: u64,
    text: &str,
) -> Result<SealedEntry, CannotLock> {
    let (list, signing) = (&by.list, &by.keys.signing);
    SealedEntry::lock(key, kind, number, text.as_bytes(), list, signing)
}

impl Copy {
    pub fn new(by: &Person, texts: &[&str]) -> Self {
        Self::with_id(by, &Id::random(), texts)
    }

    pub fn with_id(by: &Person, id: &Id, texts: &[&str]) -> Self {
        let mut copy = Self {
            id: id.clone(),
            machine: by.id().clone(),
            envelopes: Vec::new(),
            entries: Vec::new(),
        };
        copy.write(by, texts);
        copy
    }

    /// Always with a new key.
    pub fn write(&mut self, by: &Person, texts: &[&str]) {
        let key = key(by, &self.id);
        self.envelopes.push(key.envelope().clone());
        for text in texts {
            let number = self.entries.len() as u64;
            let entry = lock(by, &key, Kind::Entry, number, text);
            self.entries.push(entry.unwrap());
        }
    }

    pub fn keys(&self, list: &DeviceList) -> Result<SessionKeys, Refused> {
        SessionKeys::new(list, &self.machine, &self.id, &self.envelopes)
    }

    pub fn read(&self, list: &DeviceList) -> Result<Vec<String>, Refused> {
        let keys = self.keys(list)?;
        let entries = self.entries.iter().enumerate();
        let read = entries.map(|(number, entry)| {
            let text = keys.open_entry(entry, number as u64, &mut None)?;
            Ok(String::from_utf8(text).unwrap())
        });
        read.collect()
    }
}

pub fn order(from: &Person, to: &Id, sent: Moment) -> LockedCommand {
    let command = Command {
        id: Id::random(),
        from: from.signer(),
        to: to.clone(),
        sent,
        lifetime_seconds: 600,
        request: Request::Status,
    };
    command.lock(&from.keys.signing, &from.list).unwrap()
}

pub fn run(
    on: &Person,
    order: &LockedCommand,
    now: Moment,
    seen: &mut impl SeenCommands,
) -> Result<(), Refused> {
    let run = order.open(&on.keys, on.id(), &on.list, now, seen);
    run.map(drop)
}

/// Somebody who can write any command, and knows everything that is public.
pub fn obeys(machine: &Person, by: &essorun_core::keys::SigningKey) -> Result<(), Refused> {
    let label = essorun_core::sign::Label::new("essorun/command/1");
    let receiver = machine.known.device.receiver;
    let id = machine.id().as_str().as_bytes();
    let content = [
        Id::random().as_str().as_bytes(),
        id,
        &NOW.0.to_be_bytes(),
        &600_u16.to_be_bytes(),
        &machine.list.members().name().to_bytes(),
        br#""status""#,
    ]
    .concat();
    let signed = [&receiver.to_bytes()[..], &content].concat();
    let signature = by.sign(label, &signed).to_bytes();
    let letter = [&by.signer().to_bytes()[..], &signature, &content].concat();
    let letter = receiver.lock(label, &letter).unwrap();
    let order = LockedCommand::from_bytes(&[&[1], id, &letter].concat()).unwrap();
    run(machine, &order, NOW, &mut SeenInMemory::default())
}

/// This one signs it with a changed program, and an honest server gets it.
pub fn signs(
    who: &mut Person,
    server: &mut ServerState,
    forged: &mut Forged,
) -> Result<(), Refused> {
    let change = forged.sign(&who.keys.signing, None);
    server.apply(&change)?;
    who.follow(server).unwrap();
    Ok(())
}

/// Links of the office computer, one after the other, in as many calls as it needs.
pub fn flood(w: &mut World, count: usize, mut each: impl FnMut(&mut Forged, usize)) {
    let mut forged = Forged::of(&w.office.make(Edit::Refresh));
    let mut links = Vec::new();
    for number in 0..count {
        each(&mut forged, number);
        let change = forged.sign(&w.office.keys.signing, None);
        let link = link_of(&change).to_vec();
        forged.link.before = name_of(&link);
        forged.link.number += 1;
        links.push(link);
        if number + 1 == count {
            links.pop();
            for some in links.chunks(100) {
                let some = some.iter().map(Vec::as_slice).collect::<Vec<_>>();
                w.server.catch_up(&some).unwrap();
            }
            w.server.apply(&change).unwrap();
        }
    }
    w.office.follow(&w.server).unwrap();
}

/// A new machine.
pub fn stranger(by: &Person) -> M {
    let device = DeviceKeys::random().id();
    M::new(MACHINE, Id::random().as_str(), device, &by.keys.signing)
}

pub fn remove_all(
    who: &mut Person,
    server: &mut ServerState,
    signers: &[Signer],
    words: Option<&RecoveryKey>,
) {
    who.follow(server).unwrap();
    who.change(server, Edit::Remove { signers, words });
}

/// Everything that this one has on its disk, read back.
pub fn restart(who: &mut Person) {
    let saved = who.list.to_secret_bytes();
    who.list = DeviceList::from_own_database(&saved).unwrap();
    let own = who.own.as_ref().map(Change::to_bytes);
    who.own = own.map(|own| Change::from_bytes(&own).unwrap());
}
