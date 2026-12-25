//! Session keys and their signed order within a session.
//!
//! Make a new key after startup and after a main key change. Save its envelope
//! before sending entries. Pass the last envelope when continuing a session.
//!
//! | Envelope field | Bytes |
//! | --- | --- |
//! | Version | 1 |
//! | Session and machine | 16 + 16 |
//! | Main key name, session key name | 24 + 24 |
//! | First entry, parent mark, parent key name | 8 + 1 + 24 |
//! | Signer and signature | 32 + 64 |
//! | Sealed key | 246 |
//!
//! The signature covers the 145 bytes before it (after the version), and the
//! sealed key after it. The sealed key holds those 145 bytes and 32 key bytes.

use std::collections::HashMap;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::{DeviceList, Kind},
    entry::{SealedEntry, SeenInfo},
    id::Id,
    keys::{KeyName, MainKey, SessionKey, Signer, SigningKey},
    members::read_signer,
    sign::{Label, Signature},
};

const ENVELOPE: Label = Label::new("essorun/envelope/2");
const PLACE: usize = 2 * ID + 3 * KeyName::LENGTH + 9 + 32;
const LOCKED: usize = 1 + 32 + 16 + 19 + PLACE + 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnvelope {
    pub session: Id,
    pub machine: Id,
    pub main: KeyName,
    pub key: KeyName,
    pub first_entry: u64,
    pub before: Option<KeyName>,
    signer: Signer,
    locked: Vec<u8>,
    signature: Signature,
}

pub enum KeyFor<'a> {
    New,
    Continue { last: &'a SessionEnvelope, first_entry: u64 },
}

impl SessionEnvelope {
    pub fn new_key(list: &DeviceList, session: &Id, machine: &Id, signing: &SigningKey, purpose: KeyFor<'_>) -> Result<(SessionKey, Self), CannotLock> {
        if list.kind() != Kind::Machine || list.present_signer(machine) != Some(signing.signer()) {
            return Err(CannotLock::NotInList);
        }
        let (first, before) = match purpose {
            KeyFor::New => (0, None),
            KeyFor::Continue { last, first_entry } => {
                let signers = list.history_signers(machine);
                if last.machine != *machine || last.session != *session || first_entry < last.first_entry
                    || !signers.into_iter().any(|signer| signer == last.signer) || last.check().is_err() {
                    return Err(CannotLock::OtherKey);
                }
                (first_entry, Some(last.key))
            }
        };
        let key = SessionKey::random(&list.main());
        let envelope = Self::seal(&key, session, machine, signing, first, before)?;
        Ok((key, envelope))
    }

    pub(crate) fn seal(key: &SessionKey, session: &Id, machine: &Id, signing: &SigningKey, first_entry: u64, before: Option<KeyName>) -> Result<Self, CannotLock> {
        let mut envelope = Self {
            session: session.clone(), machine: machine.clone(), main: key.main().name(), key: key.name(),
            first_entry, before, signer: signing.signer(), locked: Vec::new(), signature: Signature::from_bytes([0; 64]),
        };
        let inside = envelope.write_place(Writer::with_space(PLACE + 32)).add(key.secret()).finish();
        envelope.locked = key.main().receiver.lock(ENVELOPE, &inside)?;
        envelope.signature = signing.sign(ENVELOPE, &envelope.signed());
        Ok(envelope)
    }

    fn check(&self) -> Result<(), Refused> {
        self.signer.check(ENVELOPE, &self.signed(), &self.signature)
    }

    fn unlock(&self, main: &MainKey) -> Result<SessionKey, Refused> {
        let inside = main.lock().open(ENVELOPE, &self.locked)?;
        let mut reader = Reader::new(&inside);
        if reader.slice(PLACE)? != self.write_place(Writer::with_space(PLACE)).finish_public() {
            return Err(Refused::CannotOpen);
        }
        let key = SessionKey::new(&main.public(), reader.secret()?);
        reader.end()?;
        (key.name() == self.key).then_some(key).ok_or(Refused::OtherKey)
    }

    #[cfg(test)]
    pub(crate) fn open(&self, main: &MainKey, machine: &Id, daemon: &Signer) -> Result<SessionKey, Refused> {
        if self.machine != *machine || self.signer != *daemon { return Err(Refused::OtherMachine); }
        self.check()?;
        if self.main != main.public().name() { return Err(Refused::OtherKey); }
        self.unlock(main)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.write_place(Writer::with_space(1 + PLACE + 64 + LOCKED).add(&[VERSION]))
            .add(&self.signature.to_bytes()).add(&self.locked).finish_public()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let envelope = Self {
            session: reader.id()?, machine: reader.id()?, main: KeyName::read(&mut reader)?,
            key: KeyName::read(&mut reader)?, first_entry: u64::from_be_bytes(reader.array()?),
            before: match reader.array()? {
                [0] if reader.array::<{ KeyName::LENGTH }>()? == [0; KeyName::LENGTH] => None,
                [1] => Some(KeyName::read(&mut reader)?),
                _ => return Err(Refused::NotReadable),
            },
            signer: read_signer(&mut reader)?,
            signature: Signature::from_bytes(reader.array()?),
            locked: reader.slice(LOCKED)?.to_vec(),
        };
        reader.end()?;
        Ok(envelope)
    }

    fn write_place(&self, out: Writer) -> Writer {
        let out = out.id(&self.session).id(&self.machine).add(&self.main.to_bytes())
            .add(&self.key.to_bytes()).add(&self.first_entry.to_be_bytes());
        let (mark, parent) = self.before.map_or((0, [0; KeyName::LENGTH]), |name| (1, name.to_bytes()));
        out.add(&[mark]).add(&parent).add(&self.signer.to_bytes())
    }

    fn signed(&self) -> Vec<u8> {
        self.write_place(Writer::with_space(PLACE + self.locked.len())).add(&self.locked).finish_public()
    }
}

/// Verified keys for one session. Build once from all available envelopes.
#[derive(Debug)]
pub struct SessionKeys {
    session: Id,
    intervals: Vec<Interval>,
    cutoff: Option<(u64, Refused)>,
    removed: bool,
}

#[derive(Debug)]
struct Interval {
    first: u64,
    signer: Signer,
    key: Result<SessionKey, Refused>,
}

impl SessionKeys {
    pub fn new(list: &DeviceList, machine: &Id, session: &Id, envelopes: &[SessionEnvelope]) -> Result<Self, Refused> {
        let signers: HashMap<_, _> = list.history_signers(machine).enumerate().map(|(i, s)| (s, i)).collect();
        let mut names = HashMap::new();
        let mut children: HashMap<_, Vec<_>> = HashMap::new();
        for envelope in envelopes {
            if envelope.session != *session || envelope.machine != *machine { return Err(Refused::OtherPlace); }
            if let Some(other) = names.insert(envelope.key, envelope) {
                if other == envelope { continue; }
                return Err(Refused::TwoKeys(envelope.before));
            }
            let rank = *signers.get(&envelope.signer).ok_or(Refused::BadSignature)?;
            envelope.check()?;
            children.entry(envelope.before).or_default().push((envelope, rank));
        }
        let mut keys = Self { session: session.clone(), intervals: Vec::new(), cutoff: None, removed: false };
        let mut parent = None;
        let mut previous = 0;
        let mut previous_rank = 0;
        while let Some(mut found) = children.remove(&parent) {
            let first = found.iter().map(|(e, _)| e.first_entry).min().expect("a parent has a child");
            if parent.is_none() && first != 0 || first < previous { return Err(Refused::OtherPlace); }
            found.retain(|(_, rank)| *rank >= previous_rank);
            if found.len() != 1 {
                let boundary = found.iter().map(|(e, _)| e.first_entry).min().unwrap_or(first);
                let why = if found.is_empty() { Refused::OldMachineSigner } else { Refused::TwoKeys(parent) };
                keys.cutoff = Some((boundary, why));
                return Ok(keys);
            }
            let (envelope, rank) = found[0];
            if parent.is_none() {
                keys.removed = list.present_signer(machine) != Some(envelope.signer);
            }
            let key = list.main_for(envelope.main).ok_or(Refused::KeyMissing).and_then(|main| envelope.unlock(main));
            keys.intervals.push(Interval { first: envelope.first_entry, signer: envelope.signer, key });
            parent = Some(envelope.key);
            previous = envelope.first_entry;
            previous_rank = rank;
        }
        if keys.intervals.is_empty() || !children.is_empty() { return Err(Refused::KeyMissing); }
        Ok(keys)
    }

    /// The first signer of this session has been removed or replaced. Old
    /// signed data can be read. Its date cannot be proved from a signature.
    pub fn from_removed_machine(&self) -> bool { self.removed }

    pub fn open_entry(&self, entry: &SealedEntry, number: u64, seen: &mut Option<[u8; 32]>) -> Result<Vec<u8>, Refused> {
        if let Some((first, error)) = &self.cutoff && number >= *first { return Err(error.clone()); }
        let end = self.intervals.partition_point(|part| part.first <= number);
        let part = end.checked_sub(1).and_then(|at| self.intervals.get(at)).ok_or(Refused::KeyMissing)?;
        let key = part.key.as_ref().map_err(Clone::clone)?;
        entry.open_seen(key, &part.signer, &self.session, number, seen)
    }

    /// The state has its own counter. Use the newest verified key for it.
    pub fn open_info(&self, entry: &SealedEntry, number: u64, seen: &mut Option<SeenInfo>) -> Result<Vec<u8>, Refused> {
        if let Some((_, error)) = &self.cutoff { return Err(error.clone()); }
        let part = self.intervals.last().ok_or(Refused::KeyMissing)?;
        let key = part.key.as_ref().map_err(Clone::clone)?;
        entry.open_seen_info(key, &part.signer, &self.session, number, seen)
    }
}
