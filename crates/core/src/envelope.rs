//! Session keys and their signed order within a session.
//!
//! A daemon creates a new key before the first write to an existing session
//! after startup, and again after a main key change. Save the envelope before
//! sending entries for its key. Keep all envelopes, including after a fork.

use std::collections::HashMap;

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::DeviceList,
    id::Id,
    keys::{KeyName, MainKey, SessionKey, Signer, SigningKey},
    members::Role,
    sign::{Label, Signature},
};

const ENVELOPE: Label = Label::new("essorun/envelope/1");
/// Session, machine, three key names, entry number and parent mark.
const PLACE: usize = 2 * ID + 3 * KeyName::LENGTH + 9;
/// Version, one-time key, tag, label with its length, place and session key.
const LOCKED: usize = 1 + 32 + 16 + 19 + PLACE + 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnvelope {
    pub session: Id,
    pub machine: Id,
    /// The main key that opens it.
    pub main: KeyName,
    /// The session key inside.
    pub key: KeyName,
    pub first_entry: u64,
    pub before: Option<KeyName>,
    locked: Vec<u8>,
    signature: Signature,
}

impl SessionEnvelope {
    /// Locks the key for the main key that it was made for, never for another.
    /// `signing` is the key of the daemon on `machine`.
    pub fn lock(
        key: &SessionKey,
        session: &Id,
        machine: &Id,
        signing: &SigningKey,
    ) -> Result<Self, CannotLock> {
        Self::lock_after(key, session, machine, signing, 0, None)
    }

    pub fn lock_after(
        key: &SessionKey,
        session: &Id,
        machine: &Id,
        signing: &SigningKey,
        first_entry: u64,
        before: Option<KeyName>,
    ) -> Result<Self, CannotLock> {
        if before == Some(key.name()) || (before.is_none() && first_entry != 0) {
            return Err(CannotLock::OtherKey);
        }
        let mut envelope = Self {
            session: session.clone(),
            machine: machine.clone(),
            main: key.main().name(),
            key: key.name(),
            first_entry,
            before,
            locked: Vec::new(),
            signature: Signature::from_bytes([0; Signature::LENGTH]),
        };
        let inside = Writer::with_space(PLACE + 32)
            .add(&envelope.place())
            .add(key.secret())
            .finish();
        envelope.locked = key.main().receiver.lock(ENVELOPE, &inside)?;
        envelope.signature = signing.sign(ENVELOPE, &envelope.signed());
        Ok(envelope)
    }

    /// Create a fresh key for the first write after startup or a main key change.
    /// If this session already exists, pass the name of its last envelope's key.
    pub fn new_key(
        list: &DeviceList,
        session: &Id,
        machine: &Id,
        signing: &SigningKey,
        first_entry: u64,
        before: Option<KeyName>,
    ) -> Result<(SessionKey, Self), CannotLock> {
        if !list.machine_ready()
            || list.members()?.role(&signing.signer()) != Some(Role::Machine(machine))
        {
            return Err(CannotLock::NotInList);
        }
        let key = SessionKey::random(&list.main());
        let envelope = Self::lock_after(&key, session, machine, signing, first_entry, before)?;
        Ok((key, envelope))
    }

    /// Check a new session against the currently registered machine.
    pub fn open_new(
        &self,
        list: &DeviceList,
        machine: &Id,
        session: &Id,
    ) -> Result<SessionKey, Refused> {
        list.members().map_err(|_| Refused::OtherMembers)?;
        let signer = list.present_signer(machine).ok_or(Refused::UnknownDevice)?;
        if self.session != *session || self.before.is_some() {
            return Err(Refused::OtherPlace);
        }
        list.main_key().map_err(|_| Refused::OtherKind)?;
        let main = list.main_for(self.main).ok_or(Refused::OtherKey)?;
        self.open(main, machine, &signer)
    }

    pub(crate) fn history_key(
        &self,
        list: &DeviceList,
        machine: &Id,
    ) -> Result<(SessionKey, Signer), Refused> {
        let signer = list
            .history_signers(machine)
            .find(|signer| self.check(signer).is_ok())
            .ok_or(Refused::BadSignature)?;
        let main = list.main_for(self.main).ok_or(Refused::KeyMissing)?;
        self.open(main, machine, &signer).map(|key| (key, signer))
    }

    /// Open with an authenticated signer of this machine.
    pub fn open(
        &self,
        main: &MainKey,
        machine: &Id,
        daemon: &Signer,
    ) -> Result<SessionKey, Refused> {
        if self.machine != *machine {
            return Err(Refused::OtherMachine);
        }
        self.check(daemon)?;
        let main_public = main.public();
        if self.main != main_public.name() {
            return Err(Refused::OtherKey);
        }
        let inside = main.lock().open(ENVELOPE, &self.locked)?;
        let mut reader = Reader::new(&inside);
        if *reader.slice(PLACE)? != *self.place() {
            return Err(Refused::CannotOpen);
        }
        let key = SessionKey::new(&main_public, reader.secret()?);
        reader.end()?;
        (key.name() == self.key)
            .then_some(key)
            .ok_or(Refused::OtherKey)
    }

    /// Select a key from the signed envelopes, with `signers` oldest first.
    /// A fork affects entries from the first disputed entry onward.
    pub fn key_at<'a>(
        envelopes: &'a [Self],
        session: &Id,
        machine: &Id,
        signers: &[Signer],
        number: u64,
    ) -> Result<&'a Self, Refused> {
        let mut next: HashMap<_, (u64, Option<_>)> = HashMap::new();
        let mut names = HashMap::new();
        for envelope in envelopes {
            if envelope.session != *session || envelope.machine != *machine {
                return Err(Refused::OtherPlace);
            }
            if let Some(other) = names.insert(envelope.key, envelope) {
                if other == envelope {
                    continue;
                }
                return Err(Refused::TwoKeys(envelope.before));
            }
            let signer = signers
                .iter()
                .rposition(|signer| envelope.check(signer).is_ok())
                .ok_or(Refused::BadSignature)?;
            next.entry(envelope.before)
                .and_modify(|(first, one)| {
                    *first = (*first).min(envelope.first_entry);
                    *one = None;
                })
                .or_insert((envelope.first_entry, Some((envelope, signer))));
        }
        let (mut parent, mut previous, mut found) = (None, 0, None);
        let mut previous_signer = 0;
        while let Some((first, one)) = next.remove(&parent) {
            if parent.is_none() && first != 0 {
                return Err(Refused::KeyMissing);
            }
            if first < previous {
                return Err(Refused::OtherPlace);
            }
            let Some((envelope, signer)) = one else {
                return if number >= first {
                    Err(Refused::TwoKeys(parent))
                } else {
                    found.ok_or(Refused::KeyMissing)
                };
            };
            if signer < previous_signer {
                return if number >= first {
                    Err(Refused::OldMachineSigner)
                } else {
                    found.ok_or(Refused::KeyMissing)
                };
            }
            if first <= number {
                found = Some(envelope);
            }
            parent = Some(envelope.key);
            previous = first;
            previous_signer = signer;
        }
        if !next.is_empty() {
            return Err(Refused::KeyMissing);
        }
        found.ok_or(Refused::KeyMissing)
    }

    fn check(&self, signer: &Signer) -> Result<(), Refused> {
        signer.check(ENVELOPE, &self.signed(), &self.signature)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        Writer::with_space(1 + PLACE + Signature::LENGTH + LOCKED)
            .add(&[VERSION])
            .add(&self.place())
            .add(&self.signature.to_bytes())
            .add(&self.locked)
            .finish_public()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let envelope = Self {
            session: reader.id()?,
            machine: reader.id()?,
            main: KeyName::read(&mut reader)?,
            key: KeyName::read(&mut reader)?,
            first_entry: u64::from_be_bytes(reader.array()?),
            before: match reader.array()? {
                [0] if reader.array::<{ KeyName::LENGTH }>()? == [0; KeyName::LENGTH] => None,
                [1] => Some(KeyName::read(&mut reader)?),
                _ => return Err(Refused::NotReadable),
            },
            signature: Signature::from_bytes(reader.array()?),
            locked: reader.slice(LOCKED)?.to_vec(),
        };
        reader.end()?;
        Ok(envelope)
    }

    fn place(&self) -> Vec<u8> {
        let writer = Writer::with_space(PLACE)
            .id(&self.session)
            .id(&self.machine)
            .add(&self.main.to_bytes())
            .add(&self.key.to_bytes())
            .add(&self.first_entry.to_be_bytes());
        match self.before {
            Some(before) => writer.add(&[1]).add(&before.to_bytes()),
            None => writer.add(&[0]).add(&[0; KeyName::LENGTH]),
        }
        .finish_public()
    }

    fn signed(&self) -> Vec<u8> {
        Writer::with_space(PLACE + self.locked.len())
            .add(&self.place())
            .add(&self.locked)
            .finish_public()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::with_a_changed_bit;

    struct Try {
        main: MainKey,
        daemon: SigningKey,
        session: Id,
        machine: Id,
        key: SessionKey,
    }

    impl Try {
        fn new() -> Self {
            let main = MainKey::after(0);
            Self {
                key: SessionKey::random(&main.public()),
                main,
                daemon: SigningKey::random(),
                session: Id::random(),
                machine: Id::random(),
            }
        }

        fn lock(&self) -> SessionEnvelope {
            SessionEnvelope::lock(&self.key, &self.session, &self.machine, &self.daemon).unwrap()
        }

        fn open(&self, envelope: &SessionEnvelope) -> Result<SessionKey, Refused> {
            envelope.open(&self.main, &self.machine, &self.daemon.signer())
        }
    }

    #[test]
    fn a_device_gets_the_session_key_back() {
        let t = Try::new();
        let bytes = t.lock().to_bytes();
        assert_eq!(bytes.len(), 391);
        let envelope = SessionEnvelope::from_bytes(&bytes).unwrap();
        assert_eq!(
            (&envelope.session, envelope.key),
            (&t.session, t.key.name())
        );
        assert_eq!(envelope.main, t.main.public().name());
        assert_eq!(t.open(&envelope), Ok(t.key));
    }

    #[test]
    fn a_session_that_the_server_made_up_is_refused() {
        let t = Try::new();
        let server = SigningKey::random();
        let made_up = SessionEnvelope::lock(&t.key, &t.session, &t.machine, &server).unwrap();
        assert_eq!(t.open(&made_up), Err(Refused::BadSignature));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let t = Try::new();
        for bad in with_a_changed_bit(&t.lock().to_bytes()) {
            let refused = SessionEnvelope::from_bytes(&bad).and_then(|bad| t.open(&bad));
            assert!(refused.is_err());
        }
    }

    #[test]
    fn a_machine_cannot_take_over_the_session_of_another_one() {
        let t = Try::new();
        let (bad_machine, bad_daemon) = (Id::random(), SigningKey::random());
        let mut taken = t.lock();
        taken.machine = bad_machine.clone();
        taken.signature = bad_daemon.sign(ENVELOPE, &taken.signed());
        let refused = taken.open(&t.main, &bad_machine, &bad_daemon.signer());
        assert_eq!(refused, Err(Refused::CannotOpen));
        let refused = taken.open(&t.main, &t.machine, &t.daemon.signer());
        assert_eq!(refused, Err(Refused::OtherMachine));
    }

    /// The machine itself says another name than the one of the key inside.
    #[test]
    fn a_wrong_name_of_a_key_is_noticed() {
        let t = Try::new();
        let mut wrong = t.lock();
        wrong.key = SessionKey::random(&t.main.public()).name();
        wrong.signature = t.daemon.sign(ENVELOPE, &wrong.signed());
        assert_eq!(t.open(&wrong), Err(Refused::CannotOpen));
        let mut inside = wrong.place();
        inside.extend_from_slice(t.key.secret());
        let receiver = t.main.public().receiver;
        wrong.locked = receiver.lock(ENVELOPE, &inside).unwrap();
        wrong.signature = t.daemon.sign(ENVELOPE, &wrong.signed());
        assert_eq!(t.open(&wrong), Err(Refused::OtherKey));
    }

    #[test]
    fn a_removed_device_cannot_open_new_envelopes() {
        let mut t = Try::new();
        let old = t.lock();
        let lost_phone = std::mem::replace(&mut t.main, MainKey::after(0));
        t.main = MainKey::after(lost_phone.epoch());
        t.key = SessionKey::random(&t.main.public());
        let new = t.lock();
        assert_eq!(t.open(&new).as_ref(), Ok(&t.key));
        assert_eq!(t.open(&old), Err(Refused::OtherKey));
        let signer = t.daemon.signer();
        let refused = new.open(&lost_phone, &t.machine, &signer);
        assert_eq!(refused, Err(Refused::OtherKey));
        // The phone changes the name, and signs with its own key.
        let mut renamed = new;
        renamed.main = lost_phone.public().name();
        let refused = renamed.open(&lost_phone, &t.machine, &signer);
        assert_eq!(refused, Err(Refused::BadSignature));
        assert!(lost_phone.lock().open(ENVELOPE, &renamed.locked).is_err());
    }
}
