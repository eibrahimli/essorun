//! The key of a session, kept on the server for the devices of the user.
//!
//! [`SessionEnvelope`], always 293 bytes:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16 | session |
//! | 16 | machine |
//! | 16 | name of the main key that opens it, see [`KeyName`] |
//! | 16 | name of the session key inside |
//! | 64 | signature of the daemon |
//! | 164 | locked for the main key |
//!
//! Signed, after the label `essorun/envelope/1`: session, machine, both names and
//! the locked part. Without the signature, the server could make up a session.
//!
//! Locked, after the same label: session, machine and both names again, and the
//! session key (32). They are inside too, because otherwise a machine could sign
//! the locked part of another machine as its own. A device would then show that
//! session on the wrong machine, and send the next message there.
//!
//! A session can have several envelopes. The server keeps all of them, by the
//! session and the name of the session key. An entry names the key that it needs
//! (see [`crate::entry`]). The daemon makes a new session key and envelope for
//! each session that goes on:
//!
//! - when there is a new main key, because a removed device knows the old one,
//! - when it comes back from an old backup, so that no place has two texts.
//!
//! A user who lost all devices starts again with a new main key. Then the daemon
//! locks **all** its sessions once more, with new session keys. The old envelopes
//! stay on the server, and nobody can open them.

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    id::Id,
    keys::{KeyName, MainKey, SessionKey, Signer, SigningKey},
    sign::{Label, Signature},
};

const ENVELOPE: Label = Label::new("essorun/envelope/1");
/// Session, machine, and the names of both keys.
const PLACE: usize = 2 * ID + 2 * KeyName::LENGTH;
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
        let mut envelope = Self {
            session: session.clone(),
            machine: machine.clone(),
            main: key.main().name(),
            key: key.name(),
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

    /// `daemon` comes from [`DeviceList::signer_of`] for `machine`, never from
    /// anything that the server says.
    ///
    /// [`DeviceList::signer_of`]: crate::devices::DeviceList::signer_of
    pub fn open(
        &self,
        main: &MainKey,
        machine: &Id,
        daemon: &Signer,
    ) -> Result<SessionKey, Refused> {
        if self.machine != *machine {
            return Err(Refused::OtherMachine);
        }
        daemon.check(ENVELOPE, &self.signed(), &self.signature)?;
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
            signature: Signature::from_bytes(reader.array()?),
            locked: reader.slice(LOCKED)?.to_vec(),
        };
        reader.end()?;
        Ok(envelope)
    }

    fn place(&self) -> Vec<u8> {
        Writer::with_space(PLACE)
            .id(&self.session)
            .id(&self.machine)
            .add(&self.main.to_bytes())
            .add(&self.key.to_bytes())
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
            let main = MainKey::random();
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
        assert_eq!(bytes.len(), 293);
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
        let lost_phone = std::mem::replace(&mut t.main, MainKey::random());
        t.main = lost_phone.next_after(0);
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
