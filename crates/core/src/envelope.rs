//! The keys of a session, on the server.
//!
//! A daemon makes a new key for a session when it writes to it for the first
//! time after a start, and when the main key changed. It saves the envelope and
//! the key before it sends anything. So the entries of a session have one key
//! after the other. Each envelope names the key before it, and the first entry
//! and the first state that it counts for.
//!
//! [`SessionEnvelope`]:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16 + 16 | session and machine |
//! | 24 + 24 | names of the main key and of this key, see [`KeyName`] |
//! | 8 + 8 | first entry and first state |
//! | 1 + 24 | 1 and the name of the key before, or zeros |
//! | 32 | the daemon that signed it |
//! | 64 | its signature |
//! | 253 | locked for the main key, see [`crate::lock`] |
//!
//! The place is everything from the session to the signer (153 bytes). Locked
//! are, after the label `essorun/envelope/1`, the place and the key (32). Signed
//! are, after the same label, the place and the locked part. The place is inside
//! too, so that no other machine can put the locked part into its own envelope.

use std::collections::HashMap;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::DeviceList,
    entry::{Kind, SealedEntry, Seen},
    id::Id,
    keys::{KeyName, SessionKey, Signer, SigningKey},
    members::{Member, read_signer},
    sign::{Label, Signature},
};

const ENVELOPE: Label = Label::new("essorun/envelope/1");
const PLACE: usize = 2 * ID + 3 * KeyName::LENGTH + 2 * 8 + 1 + 32;
/// Version, one-time key, tag, label, place and key.
const LOCKED: usize = 1 + 32 + 16 + 19 + PLACE + 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnvelope {
    pub session: Id,
    pub machine: Id,
    pub main: KeyName,
    pub key: KeyName,
    /// This key counts from here on, until the next one begins.
    pub first: Numbers,
    pub before: Option<KeyName>,
    signer: Signer,
    signature: Signature,
    locked: Vec<u8>,
}

/// A number for each [`Kind`] of content. They count alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Numbers {
    pub entry: u64,
    pub info: u64,
}

/// What a new key is for.
pub enum KeyFor<'a> {
    /// A session that has no key yet. A second first key closes the session.
    NewSession,
    /// `last` is the newest envelope of this session. After a start, ask the
    /// server for all of them, because the daemon may come from a backup. When
    /// the wrong one is named, two keys follow the same one, and nobody can
    /// tell which is right. `first` are the next numbers that are free.
    Continue {
        last: &'a SessionEnvelope,
        first: Numbers,
    },
}

impl SessionEnvelope {
    /// For the daemon of this machine, with its newest list.
    pub fn new_key(
        list: &DeviceList,
        session: &Id,
        machine: &Id,
        signing: &SigningKey,
        purpose: KeyFor<'_>,
    ) -> Result<(SessionKey, Self), CannotLock> {
        if list.present_signer(machine) != Some(signing.signer()) {
            return Err(CannotLock::NotInList);
        }
        let (first, before) = match purpose {
            KeyFor::NewSession => (Numbers::default(), None),
            KeyFor::Continue { last, first } => {
                let fits = last.session == *session
                    && last.machine == *machine
                    && first.entry >= last.first.entry
                    && first.info >= last.first.info
                    && last.check().is_ok();
                let mut history = list.history_of(machine).into_iter();
                if !fits || !history.any(|m| m.device.signer == last.signer) {
                    return Err(CannotLock::OtherKey);
                }
                (first, Some(last.key))
            }
        };
        let key = SessionKey::random(&list.main());
        let mut envelope = Self {
            session: session.clone(),
            machine: machine.clone(),
            main: list.main().name(),
            key: key.name(),
            first,
            before,
            signer: signing.signer(),
            signature: Signature::from_bytes([0; Signature::LENGTH]),
            locked: Vec::new(),
        };
        let inside = envelope
            .write_place(Writer::with_space(PLACE + 32))
            .add(key.secret())
            .finish();
        envelope.locked = list.main().receiver.lock(ENVELOPE, &inside)?;
        envelope.signature = signing.sign(ENVELOPE, &envelope.signed());
        Ok((key, envelope))
    }

    fn check(&self) -> Result<(), Refused> {
        self.signer.check(ENVELOPE, &self.signed(), &self.signature)
    }

    fn open(&self, list: &DeviceList) -> Result<SessionKey, Refused> {
        let main = list.main_for(self.main).ok_or(Refused::KeyMissing)?;
        let inside = main.lock().open(ENVELOPE, &self.locked)?;
        let mut reader = Reader::new(&inside);
        let place = self.write_place(Writer::with_space(PLACE)).finish_public();
        if reader.slice(PLACE)? != place {
            return Err(Refused::OtherPlace);
        }
        let key = SessionKey::new(&main.public(), reader.secret()?);
        reader.end()?;
        (key.name() == self.key)
            .then_some(key)
            .ok_or(Refused::OtherKey)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.write_place(Writer::with_space(1 + PLACE + 64 + LOCKED).add(&[VERSION]))
            .add(&self.signature.to_bytes())
            .add(&self.locked)
            .finish_public()
    }

    /// Everything else is checked in [`SessionKeys::new`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let envelope = Self {
            session: reader.id()?,
            machine: reader.id()?,
            main: KeyName::read(&mut reader)?,
            key: KeyName::read(&mut reader)?,
            first: Numbers {
                entry: u64::from_be_bytes(reader.array()?),
                info: u64::from_be_bytes(reader.array()?),
            },
            before: match reader.array()? {
                [0] if reader.array()? == [0; KeyName::LENGTH] => None,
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
        let before = self.before.map(|name| name.to_bytes());
        out.id(&self.session)
            .id(&self.machine)
            .add(&self.main.to_bytes())
            .add(&self.key.to_bytes())
            .add(&self.first.entry.to_be_bytes())
            .add(&self.first.info.to_be_bytes())
            .add(&[u8::from(before.is_some())])
            .add(&before.unwrap_or_default())
            .add(&self.signer.to_bytes())
    }

    fn signed(&self) -> Vec<u8> {
        self.write_place(Writer::with_space(PLACE + self.locked.len()))
            .add(&self.locked)
            .finish_public()
    }
}

/// All keys of one session, checked once. Make it again when there is a new
/// envelope or a new list. This is the only way to read a session.
///
/// Two things are checked for every entry: the key is the one that counts for
/// its number, and the daemon that made this key also signed the entry. Along
/// the keys of a session, a machine that was replaced never comes back.
#[derive(Debug)]
pub struct SessionKeys {
    session: Id,
    /// In their order.
    keys: Vec<Interval>,
    /// Nothing counts from here on, because two keys say that they do.
    closed: Option<(Numbers, Option<KeyName>)>,
    removed_machine: Option<Member>,
}

#[derive(Debug)]
struct Interval {
    first: Numbers,
    signer: Signer,
    /// The rest of the session opens, also when one key is missing.
    key: Result<SessionKey, Refused>,
}

impl SessionKeys {
    /// `envelopes` are all that the server has for this session, in any order.
    pub fn new(
        list: &DeviceList,
        machine: &Id,
        session: &Id,
        envelopes: &[SessionEnvelope],
    ) -> Result<Self, Refused> {
        let history = list.history_of(machine);
        let mut waiting: HashMap<_, Vec<(usize, &SessionEnvelope)>> = HashMap::new();
        for envelope in envelopes {
            if envelope.session != *session || envelope.machine != *machine {
                return Err(Refused::OtherPlace);
            }
            let mut machines = history.iter();
            let turn = machines.position(|m| m.device.signer == envelope.signer);
            let turn = turn.ok_or(Refused::UnknownDevice)?;
            let same = waiting.entry(envelope.before).or_default();
            if !same.contains(&(turn, envelope)) {
                envelope.check()?;
                same.push((turn, envelope));
            }
        }
        let mut read = Self {
            session: session.clone(),
            keys: Vec::new(),
            closed: None,
            removed_machine: None,
        };
        let (mut last, mut last_turn, mut begun) = (None, 0, Numbers::default());
        while let Some(mut next) = waiting.remove(&last) {
            next.retain(|(turn, _)| *turn >= last_turn);
            let [(turn, envelope)] = next[..] else {
                let numbers = next.iter().map(|(_, envelope)| envelope.first);
                let first = numbers.reduce(|one, other| Numbers {
                    entry: one.entry.min(other.entry),
                    info: one.info.min(other.info),
                });
                read.closed = first.map(|first| (first, last));
                break;
            };
            let first = envelope.first;
            // It takes away something that the key before counts for.
            if first.entry < begun.entry || first.info < begun.info {
                read.closed = Some((first, last));
                break;
            }
            read.keys.push(Interval {
                first,
                signer: envelope.signer,
                key: envelope.open(list),
            });
            let removed = list.present_signer(machine) != Some(envelope.signer);
            read.removed_machine = removed.then(|| history[turn].clone());
            (last, last_turn, begun) = (Some(envelope.key), turn, first);
        }
        // Some envelope in the middle is not there. Nobody knows where it began.
        let mut rest = waiting.values().flatten();
        let complete = !read.keys.is_empty() && rest.all(|(turn, _)| *turn < last_turn);
        (complete || read.closed.is_some())
            .then_some(read)
            .ok_or(Refused::KeyMissing)
    }

    /// The machine that made the newest key, when it was removed or replaced. Say
    /// so next to the session, and which device added this machine. Whoever has
    /// the keys of a former machine can still write such a session, together with
    /// the server, and nobody sees when it was written.
    pub fn removed_machine(&self) -> Option<&Member> {
        self.removed_machine.as_ref()
    }

    /// Opens entry `number`. `seen` is what this device saved about this entry,
    /// or `None` when it never saw it.
    pub fn open_entry(
        &self,
        entry: &SealedEntry,
        number: u64,
        seen: &mut Option<Seen>,
    ) -> Result<Vec<u8>, Refused> {
        if seen.is_some_and(|seen| seen.number != number) {
            return Err(Refused::OtherPlace);
        }
        self.open(entry, Kind::Entry, number, seen)
    }

    /// Opens the newest state. `seen` is what this device saved about the last
    /// one that it saw.
    pub fn open_info(
        &self,
        info: &SealedEntry,
        seen: &mut Option<Seen>,
    ) -> Result<Vec<u8>, Refused> {
        if seen.is_some_and(|seen| info.number < seen.number) {
            return Err(Refused::Older);
        }
        self.open(info, Kind::Info, info.number, seen)
    }

    fn open(
        &self,
        sealed: &SealedEntry,
        kind: Kind,
        number: u64,
        seen: &mut Option<Seen>,
    ) -> Result<Vec<u8>, Refused> {
        let begins = |first: &Numbers| match kind {
            Kind::Entry => first.entry <= number,
            Kind::Info => first.info <= number,
        };
        if let Some((first, before)) = &self.closed
            && begins(first)
        {
            return Err(Refused::TwoKeys(*before));
        }
        let mut keys = self.keys.iter().rev();
        let counts = keys.find(|key| begins(&key.first));
        let Interval { signer, key, .. } = counts.ok_or(Refused::KeyMissing)?;
        let key = key.as_ref().map_err(Clone::clone)?;
        let text = sealed.open(key, *signer, &self.session, kind, number)?;
        let new = Seen::new(number, &text);
        if seen.is_some_and(|seen| seen.number == number && seen != new) {
            return Err(Refused::Conflict(number));
        }
        *seen = Some(new);
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::{Edit, Kind as Who},
        testing::Mac,
    };

    struct Try {
        mac: Mac,
        daemon: SigningKey,
        machine: Id,
        session: Id,
    }

    impl Try {
        fn new() -> Self {
            let mut mac = Mac::new();
            let (daemon, vps) = mac.add(Who::Machine, "vps");
            Self {
                mac,
                daemon: daemon.signing,
                machine: vps.id,
                session: Id::random(),
            }
        }

        fn envelope(&self) -> (SessionKey, SessionEnvelope) {
            let (list, new) = (&self.mac.list, KeyFor::NewSession);
            SessionEnvelope::new_key(list, &self.session, &self.machine, &self.daemon, new).unwrap()
        }

        fn read(&self, envelope: &SessionEnvelope) -> Result<SessionKeys, Refused> {
            let envelopes = std::slice::from_ref(envelope);
            SessionKeys::new(&self.mac.list, &self.machine, &self.session, envelopes)
        }

        /// Changes something, and signs it again.
        fn forge(&self, change: impl FnOnce(&mut SessionEnvelope)) -> SessionEnvelope {
            let mut envelope = self.envelope().1;
            change(&mut envelope);
            envelope.signature = self.daemon.sign(ENVELOPE, &envelope.signed());
            envelope
        }
    }

    #[test]
    fn a_device_gets_the_session_key_back() {
        let t = Try::new();
        let (key, envelope) = t.envelope();
        let bytes = envelope.to_bytes();
        assert_eq!(bytes.len(), 471);
        let read = SessionEnvelope::from_bytes(&bytes).unwrap();
        assert_eq!(read, envelope);
        let keys = t.read(&read).unwrap();
        assert_eq!(keys.keys[0].key, Ok(key));
        assert_eq!(keys.removed_machine(), None);
    }

    #[test]
    fn a_session_that_the_server_made_up_is_refused() {
        let mut t = Try::new();
        let good = t.envelope().1;
        let (pi, _) = t.mac.add(Who::Machine, "pi");
        // Signed by a stranger, by a device, and by another machine.
        for by in [&SigningKey::random(), &t.mac.keys.signing, &pi.signing] {
            let mut made_up = good.clone();
            made_up.signer = by.signer();
            made_up.signature = by.sign(ENVELOPE, &made_up.signed());
            assert_eq!(t.read(&made_up).err(), Some(Refused::UnknownDevice));
            // It names the daemon.
            made_up.signer = t.daemon.signer();
            assert_eq!(t.read(&made_up).err(), Some(Refused::BadSignature));
        }
        let mut elsewhere = good.clone();
        elsewhere.session = Id::random();
        assert_eq!(t.read(&elsewhere).err(), Some(Refused::OtherPlace));
        let mut later = good;
        later.first.entry = 1;
        assert_eq!(t.read(&later).err(), Some(Refused::BadSignature));
    }

    /// The other machine signs an envelope of its own around the locked part.
    #[test]
    fn a_machine_cannot_take_over_the_session_of_another_one() {
        let mut t = Try::new();
        let good = t.envelope().1;
        let (pi, known) = t.mac.add(Who::Machine, "pi");
        let mut taken = good;
        (taken.machine, taken.signer) = (known.id.clone(), pi.id().signer);
        taken.signature = pi.signing.sign(ENVELOPE, &taken.signed());
        let keys = SessionKeys::new(&t.mac.list, &known.id, &t.session, &[taken]).unwrap();
        assert_eq!(keys.keys[0].key, Err(Refused::OtherPlace));
    }

    #[test]
    fn a_wrong_name_of_a_key_is_noticed() {
        let t = Try::new();
        let other = SessionKey::random(&t.mac.list.main());
        // The name is wrong only outside, and then inside too.
        let outside = t.forge(|envelope| envelope.key = other.name());
        let keys = t.read(&outside).unwrap();
        assert_eq!(keys.keys[0].key, Err(Refused::OtherPlace));
        let inside = t.forge(|envelope| {
            envelope.key = other.name();
            let out = Writer::with_space(PLACE + 32);
            let inside = envelope.write_place(out).add(&[7; 32]).finish();
            let main = t.mac.list.main().receiver;
            envelope.locked = main.lock(ENVELOPE, &inside).unwrap();
        });
        let keys = t.read(&inside).unwrap();
        assert_eq!(keys.keys[0].key, Err(Refused::OtherKey));
        let main = t.forge(|envelope| envelope.main = KeyName::new(1, [7; 16]));
        let keys = t.read(&main).unwrap();
        assert_eq!(keys.keys[0].key, Err(Refused::KeyMissing));
    }

    #[test]
    fn a_removed_device_cannot_open_new_envelopes() {
        let mut t = Try::new();
        let (phone, known) = t.mac.add(Who::Device, "phone");
        let view = t.mac.server.view(known.device.signer, 0);
        let head = t.mac.list.members().name();
        let lost = DeviceList::join_as(Who::Device, head, &phone, &view).unwrap();
        let old = t.envelope().1;
        t.mac.change(Edit::Remove {
            signers: &[known.device.signer],
            words: None,
        });
        assert!(old.open(&lost.list).is_ok());
        let new = t.envelope().1;
        assert_eq!(new.open(&lost.list), Err(Refused::KeyMissing));
        // Not with the wrong name of the main key either.
        let main = old.main;
        let named = t.forge(|envelope| envelope.main = main);
        assert_eq!(named.open(&lost.list), Err(Refused::CannotOpen));
        assert!(new.open(&t.mac.list).is_ok() && old.open(&t.mac.list).is_ok());
    }
}
