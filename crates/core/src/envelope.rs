//! The keys of a session, on the server.
//!
//! A daemon makes a new key for a session when it writes to it for the first
//! time, and when the main key changed. Each key has an envelope, which the
//! devices of the user open with their main key. Any number of keys can count at
//! the same time, and they have no order: each entry names its key.
//!
//! **A session belongs to one machine**, and only this machine signs its
//! envelopes and entries. The signer comes from the list of devices, where one id
//! has one signer for ever. An envelope or entry of anybody else is no part of
//! this session.
//!
//! **A machine that is paired again** is a new one, with a new id. It still has
//! its sessions on its own disk. So the daemon sends them again under its new id,
//! with new keys and the same session ids, from the first entry on. It sends the
//! state last. The copy of the former machine stays as it is.
//!
//! So several machines can have a session with the same id, and an app names each
//! by its machine and its id. It shows the copy of the machine that is there now,
//! as soon as this copy has a state. Otherwise it shows the older one. It always
//! says which machine it is, and lets the user look at the other copies: a
//! machine in the wrong hands can use any session id for its own text.
//!
//! [`SessionEnvelope`]:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16 + 16 | session and machine |
//! | 24 + 24 | names of the main key and of this key, see [`KeyName`] |
//! | 64 | signature of the daemon |
//! | 180 | locked for the main key, see [`crate::lock`] |
//!
//! The place is session, machine and both names (80 bytes). Locked are, after
//! the label `essorun/envelope/1`, the place and the key (32). Signed are, after
//! the same label, the place and the locked part. The place is inside too, so
//! that no other machine can put the locked part into its own envelope.
//!
//! The name of a key has 16 bytes that come from the key with HKDF-SHA256 and the
//! label `essorun/session-key-name/1`. A daemon saves a [`SessionKey`] as version
//! (1), key (32) and envelope (325).

use std::collections::HashMap;

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer, random},
    devices::DeviceList,
    entry::{Kind, SealedEntry, Seen},
    id::Id,
    keys::{KeyName, Signer, SigningKey, secret},
    lock::derive,
    members::Role,
    sign::{Label, Signature},
};

const ENVELOPE: Label = Label::new("essorun/envelope/1");
const NAME: Label = Label::new("essorun/session-key-name/1");
const PLACE: usize = 2 * ID + 2 * KeyName::LENGTH;
/// Version, one-time key, tag, label, place and key.
const LOCKED: usize = 1 + 32 + 16 + 19 + PLACE + 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnvelope {
    pub session: Id,
    pub machine: Id,
    pub main: KeyName,
    pub key: KeyName,
    signature: Signature,
    locked: Vec<u8>,
}

/// Locks the content of one session, as long as the user has one main key. It
/// belongs to one machine.
///
/// After a device was removed, every session that goes on needs a new session
/// key. The removed device still knows the old one, and would read on. So
/// [`SealedEntry::lock`] refuses the old one.
pub struct SessionKey {
    envelope: SessionEnvelope,
    secret: Zeroizing<[u8; 32]>,
}

secret!(SessionKey);

impl SessionKey {
    /// For the daemon, with its newest list. Save the key before you send its
    /// [`envelope`](Self::envelope), and send the envelope before the first entry.
    /// Send it again after each start, because the server may come from a backup.
    pub fn new(list: &DeviceList, session: &Id, signing: &SigningKey) -> Result<Self, CannotLock> {
        let Some(Role::Machine(machine)) = list.members().role(signing.signer()) else {
            return Err(CannotLock::NotInList);
        };
        let (main, secret) = (list.main(), random());
        let mut envelope = SessionEnvelope {
            session: session.clone(),
            machine: machine.clone(),
            main: main.name(),
            key: name(main.epoch, &secret),
            signature: Signature::from_bytes([0; Signature::LENGTH]),
            locked: Vec::new(),
        };
        let inside = envelope
            .write_place(Writer::with_space(PLACE + 32))
            .add(secret.as_slice())
            .finish();
        envelope.locked = main.receiver.lock(ENVELOPE, &inside)?;
        envelope.signature = signing.sign(ENVELOPE, &envelope.signed());
        Ok(Self { envelope, secret })
    }

    pub fn envelope(&self) -> &SessionEnvelope {
        &self.envelope
    }

    /// Can this daemon still lock something with it? When not, it makes a new
    /// one. That is so after every new main key, and after a new pairing.
    pub fn counts(&self, list: &DeviceList, daemon: Signer) -> bool {
        self.envelope.main == list.main().name()
            && list.present_signer(&self.envelope.machine) == Some(daemon)
    }

    pub(crate) fn secret(&self) -> &[u8; 32] {
        &self.secret
    }

    /// To save it where only this program can read it.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        Writer::with_space(33 + 1 + PLACE + Signature::LENGTH + LOCKED)
            .add(&[VERSION])
            .add(self.secret.as_slice())
            .add(&self.envelope.to_bytes())
            .finish()
    }

    /// Only for what this daemon saved itself.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let secret = reader.secret()?;
        SessionEnvelope::from_bytes(reader.rest())?.with(secret)
    }
}

fn name(epoch: u64, secret: &[u8; 32]) -> KeyName {
    KeyName::new(epoch, *derive(secret, NAME))
}

impl SessionEnvelope {
    fn with(self, secret: Zeroizing<[u8; 32]>) -> Result<SessionKey, Refused> {
        (name(self.main.epoch(), &secret) == self.key)
            .then_some(SessionKey {
                envelope: self,
                secret,
            })
            .ok_or(Refused::OtherKey)
    }

    /// Checks the signature without opening the envelope.
    pub fn is_from(&self, daemon: Signer) -> bool {
        let checked = daemon.check(ENVELOPE, &self.signed(), &self.signature);
        checked.is_ok()
    }

    fn open(&self, list: &DeviceList) -> Result<SessionKey, Refused> {
        let main = list.main_for(self.main).ok_or(Refused::KeyMissing)?;
        let inside = main.lock().open(ENVELOPE, &self.locked)?;
        let mut reader = Reader::new(&inside);
        let place = self.write_place(Writer::with_space(PLACE)).finish_public();
        if reader.slice(PLACE)? != place {
            return Err(Refused::OtherPlace);
        }
        let secret = reader.secret()?;
        reader.end()?;
        self.clone().with(secret)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let space = 1 + PLACE + Signature::LENGTH + LOCKED;
        self.write_place(Writer::with_space(space).add(&[VERSION]))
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
            signature: Signature::from_bytes(reader.array()?),
            locked: reader.slice(LOCKED)?.to_vec(),
        };
        reader.end()?;
        Ok(envelope)
    }

    fn write_place(&self, out: Writer) -> Writer {
        out.id(&self.session)
            .id(&self.machine)
            .add(&self.main.to_bytes())
            .add(&self.key.to_bytes())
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
/// Say next to the session when its machine is not there any more:
/// [`DeviceList::removed_machine`].
#[derive(Debug)]
pub struct SessionKeys {
    session: Id,
    daemon: Signer,
    /// The rest of the session opens, also when one key does not.
    keys: HashMap<KeyName, Result<SessionKey, Refused>>,
}

impl SessionKeys {
    /// `envelopes` are all that the server has for this session, in any order.
    /// One that is not from this machine is left out, whatever it says.
    pub fn new(
        list: &DeviceList,
        machine: &Id,
        session: &Id,
        envelopes: &[SessionEnvelope],
    ) -> Result<Self, Refused> {
        let daemon = list.signer_of(machine).ok_or(Refused::UnknownDevice)?;
        let own = envelopes.iter().filter(|envelope| {
            let is_here = envelope.session == *session && envelope.machine == *machine;
            is_here && envelope.is_from(daemon)
        });
        Ok(Self {
            session: session.clone(),
            daemon,
            keys: own.map(|own| (own.key, own.open(list))).collect(),
        })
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
        sealed.check(self.daemon, &self.session, kind)?;
        if sealed.number != number {
            return Err(Refused::OtherPlace);
        }
        let key = self.keys.get(&sealed.key).ok_or(Refused::KeyMissing)?;
        let text = sealed.open(key.as_ref().map_err(Clone::clone)?)?;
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
    use crate::{devices::Kind as Who, testing::Mac};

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

        fn key(&self) -> SessionKey {
            SessionKey::new(&self.mac.list, &self.session, &self.daemon).unwrap()
        }

        /// The only key that is there after reading this envelope.
        fn read(&self, envelope: &SessionEnvelope) -> Option<Result<SessionKey, Refused>> {
            let envelopes = std::slice::from_ref(envelope);
            let keys = SessionKeys::new(&self.mac.list, &self.machine, &self.session, envelopes);
            keys.unwrap().keys.into_values().next()
        }

        /// Changes something, and signs it again.
        fn forge(&self, change: impl FnOnce(&mut SessionEnvelope)) -> SessionEnvelope {
            let mut envelope = self.key().envelope;
            change(&mut envelope);
            envelope.signature = self.daemon.sign(ENVELOPE, &envelope.signed());
            envelope
        }
    }

    #[test]
    fn a_device_gets_the_session_key_back() {
        let t = Try::new();
        let key = t.key();
        let bytes = key.envelope().to_bytes();
        assert_eq!(bytes.len(), 325);
        let read = SessionEnvelope::from_bytes(&bytes).unwrap();
        assert_eq!(&read, key.envelope());
        assert_eq!((&read.session, &read.machine), (&t.session, &t.machine));
        assert_eq!(t.read(&read), Some(Ok(key)));
        assert_ne!(t.key().envelope().key, t.key().envelope().key);
    }

    #[test]
    fn a_saved_key_is_read_strictly() {
        let t = Try::new();
        let key = t.key();
        let saved = key.to_secret_bytes();
        assert_eq!(saved.len(), 358);
        assert_eq!(SessionKey::from_secret_bytes(&saved), Ok(key));
        let mut other = saved.to_vec();
        other[1] ^= 1;
        let read = SessionKey::from_secret_bytes(&other);
        assert_eq!(read, Err(Refused::OtherKey));
        // The name comes from the secret, but does not show any part of it.
        let name = t.read(t.key().envelope()).unwrap().unwrap().envelope.key;
        assert!(
            !saved[1..33]
                .windows(4)
                .any(|part| part == &name.to_bytes()[8..12])
        );
    }

    #[test]
    fn an_envelope_that_is_not_from_this_machine_is_left_out() {
        let mut t = Try::new();
        let good = t.key().envelope;
        let (pi, _) = t.mac.add(Who::Machine, "pi");
        // Signed by a stranger, by a device, and by another machine.
        for by in [&SigningKey::random(), &t.mac.keys.signing, &pi.signing] {
            let mut made_up = good.clone();
            made_up.signature = by.sign(ENVELOPE, &made_up.signed());
            assert_eq!(t.read(&made_up), None);
        }
        let elsewhere = t.forge(|envelope| envelope.session = Id::random());
        assert_eq!(t.read(&elsewhere), None);
        let elsewhere = t.forge(|envelope| envelope.machine = Id::random());
        assert_eq!(t.read(&elsewhere), None);
        let mut changed = good.clone();
        changed.key = t.key().envelope.key;
        assert_eq!(t.read(&changed), None);
        assert!(matches!(t.read(&good), Some(Ok(_))));
    }

    /// Another machine signs an envelope of its own around the locked part.
    #[test]
    fn a_locked_part_belongs_to_one_place() {
        let t = Try::new();
        let locked = t.key().envelope.locked;
        let other = t.forge(|envelope| envelope.locked = locked);
        assert_eq!(t.read(&other), Some(Err(Refused::OtherPlace)));
    }

    #[test]
    fn a_wrong_name_of_a_key_is_noticed() {
        let t = Try::new();
        let other = t.key().envelope.key;
        let inside = t.forge(|envelope| {
            envelope.key = other;
            let out = Writer::with_space(PLACE + 32);
            let inside = envelope.write_place(out).add(&[7; 32]).finish();
            let main = t.mac.list.main().receiver;
            envelope.locked = main.lock(ENVELOPE, &inside).unwrap();
        });
        assert_eq!(t.read(&inside), Some(Err(Refused::OtherKey)));
        let main = t.forge(|envelope| envelope.main = KeyName::new(1, [7; 16]));
        assert_eq!(t.read(&main), Some(Err(Refused::KeyMissing)));
    }
}
