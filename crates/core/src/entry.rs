//! The content of a session on the server: each line of the history, and the
//! newest state.
//!
//! [`SealedEntry`]:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16 | session |
//! | 24 | name of the session key, see [`KeyName`] |
//! | 8 | number |
//! | 1 | kind: 1 is an entry, 2 is the state of the session |
//! | 64 | signature of the daemon |
//! | 1 + 24 | version of the lock (now 1), and a random number, new each time |
//! | as long as the text | the text, locked with XChaCha20-Poly1305 |
//! | 16 | proof that nothing was changed |
//!
//! The place is session, name of the key, number and kind (49 bytes). Signed
//! are, after the label `essorun/entry/1`, the place and everything after the
//! signature. The lock uses the same label, with its length in front, and the
//! place as its associated data.
//!
//! The server sees the place and the size. It needs them to find an entry.
//!
//! **Who can write.** All devices of the user know the session key, also one
//! that was removed later. So the lock alone does not say who wrote something.
//! The signature does. Only [`SessionKeys`](crate::envelope::SessionKeys) opens
//! an entry, because it knows which key and which daemon count for its number.
//!
//! **What nobody can prevent.** The server can hide entries and a newer state.
//! A gap in the numbers shows that an entry is missing. For the newest ones, ask
//! the daemon. Somebody who took over a machine can change its sessions.

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::DeviceList,
    id::Id,
    keys::{KeyName, SessionKey, Signer, SigningKey},
    lock::{check_locked_size, hash, lock_shared, open_shared},
    members::Role,
    sign::{Label, Signature},
};

const ENTRY: Label = Label::new("essorun/entry/1");
const TEXT: Label = Label::new("essorun/entry-text/1");
/// Session, name of the key, number and kind.
const PLACE: usize = ID + KeyName::LENGTH + 8 + 1;

/// Where a text belongs. The daemon never uses a place for two different texts.
/// Both would have a good signature, and the server could choose one of them.
/// So it saves the number and the text before it sends anything. To send the
/// same text again is fine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub session: Id,
    /// For an entry, its number in the history. For the state, a counter of its
    /// own, which goes up by one with each change and never back.
    pub number: u64,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One line of the history.
    Entry = 1,
    /// The title, the project and the newest state.
    Info = 2,
}

/// One locked and signed text of a session, as the server keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedEntry {
    pub session: Id,
    /// The session key that opens it.
    pub key: KeyName,
    pub number: u64,
    pub kind: Kind,
    signature: Signature,
    locked: Vec<u8>,
}

/// What a device saves about an entry or a state that it opened: the number, and
/// a hash of the text (32 bytes). So it notices when the server shows another
/// text later. It never leaves the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub number: u64,
    pub text: [u8; 32],
}

impl Seen {
    pub(crate) fn new(number: u64, text: &[u8]) -> Self {
        Self {
            number,
            text: hash(TEXT, text),
        }
    }
}

impl SealedEntry {
    /// For the daemon, with its newest list. A session key for an older main key
    /// is refused, because a removed device may know it. Make a new one first.
    pub fn lock(
        place: &Context,
        text: &[u8],
        key: &SessionKey,
        list: &DeviceList,
        signing: &SigningKey,
    ) -> Result<Self, CannotLock> {
        let role = list.members().role(signing.signer());
        if !matches!(role, Some(Role::Machine(_))) {
            return Err(CannotLock::NotInList);
        }
        if !key.is_for(&list.main()) {
            return Err(CannotLock::OtherKey);
        }
        let mut sealed = Self {
            session: place.session.clone(),
            key: key.name(),
            number: place.number,
            kind: place.kind,
            signature: Signature::from_bytes([0; Signature::LENGTH]),
            locked: Vec::new(),
        };
        sealed.locked = lock_shared(key.secret(), &sealed.associated(), text)?;
        sealed.signature = signing.sign(ENTRY, &sealed.signed());
        Ok(sealed)
    }

    /// Nothing else in here counts before the signature was checked.
    pub(crate) fn open(
        &self,
        key: &SessionKey,
        daemon: Signer,
        session: &Id,
        kind: Kind,
        number: u64,
    ) -> Result<Vec<u8>, Refused> {
        self.check(daemon, session, kind)?;
        if self.number != number {
            return Err(Refused::OtherPlace);
        }
        if self.key != key.name() {
            return Err(Refused::OtherKey);
        }
        open_shared(key.secret(), &self.associated(), &self.locked)
            .map(|mut text| std::mem::take(&mut *text))
    }

    /// For a daemon that may come back from an old backup: the number of
    /// something that it locked itself, as the server still has it. Go on after
    /// the highest one, with a new session key when it is higher than the own.
    pub fn own_number(&self, own: &Signer, session: &Id, kind: Kind) -> Result<u64, Refused> {
        self.check(*own, session, kind)?;
        Ok(self.number)
    }

    fn check(&self, daemon: Signer, session: &Id, kind: Kind) -> Result<(), Refused> {
        daemon.check(ENTRY, &self.signed(), &self.signature)?;
        (self.session == *session && self.kind == kind)
            .then_some(())
            .ok_or(Refused::OtherPlace)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let space = 1 + PLACE + Signature::LENGTH + self.locked.len();
        self.write_place(Writer::with_space(space).add(&[VERSION]))
            .add(&self.signature.to_bytes())
            .add(&self.locked)
            .finish_public()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let session = reader.id()?;
        let key = KeyName::read(&mut reader)?;
        let number = u64::from_be_bytes(reader.array()?);
        let kind = match reader.array()? {
            [1] => Kind::Entry,
            [2] => Kind::Info,
            _ => return Err(Refused::NotReadable),
        };
        let signature = Signature::from_bytes(reader.array()?);
        let locked = reader.rest();
        check_locked_size(locked)?;
        Ok(Self {
            session,
            key,
            number,
            kind,
            signature,
            locked: locked.to_vec(),
        })
    }

    fn write_place(&self, writer: Writer) -> Writer {
        writer
            .id(&self.session)
            .add(&self.key.to_bytes())
            .add(&self.number.to_be_bytes())
            .add(&[self.kind as u8])
    }

    fn associated(&self) -> Vec<u8> {
        let place = self.write_place(Writer::with_space(PLACE)).finish_public();
        ENTRY.before(&place).finish_public()
    }

    fn signed(&self) -> Vec<u8> {
        self.write_place(Writer::with_space(PLACE + self.locked.len()))
            .add(&self.locked)
            .finish_public()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        devices::Kind as Who,
        envelope::{KeyFor, SessionEnvelope, SessionKeys},
        lock::MOST_BYTES,
        testing::{Mac, with_a_changed_bit},
    };

    /// A machine with one session.
    struct Try {
        mac: Mac,
        daemon: SigningKey,
        machine: Id,
        session: Id,
        key: SessionKey,
        envelope: SessionEnvelope,
    }

    impl Try {
        fn new() -> Self {
            let mut mac = Mac::new();
            let (daemon, vps) = mac.add(Who::Machine, "vps");
            let (daemon, machine, session) = (daemon.signing, vps.id, Id::random());
            let new = KeyFor::NewSession;
            let (key, envelope) =
                SessionEnvelope::new_key(&mac.list, &session, &machine, &daemon, new).unwrap();
            Self {
                mac,
                daemon,
                machine,
                session,
                key,
                envelope,
            }
        }

        fn place(&self, number: u64, kind: Kind) -> Context {
            Context {
                session: self.session.clone(),
                number,
                kind,
            }
        }

        fn lock(&self, number: u64, kind: Kind, text: &[u8]) -> SealedEntry {
            let place = self.place(number, kind);
            SealedEntry::lock(&place, text, &self.key, &self.mac.list, &self.daemon).unwrap()
        }

        fn keys(&self) -> SessionKeys {
            let envelopes = std::slice::from_ref(&self.envelope);
            SessionKeys::new(&self.mac.list, &self.machine, &self.session, envelopes).unwrap()
        }

        fn entry(&self, sealed: &SealedEntry, number: u64) -> Result<Vec<u8>, Refused> {
            self.keys().open_entry(sealed, number, &mut None)
        }

        fn info(&self, sealed: &SealedEntry) -> Result<Vec<u8>, Refused> {
            self.keys().open_info(sealed, &mut None)
        }

        /// The same text at the same place, signed by somebody else.
        fn forge(&self, good: &SealedEntry, by: &SigningKey) -> SealedEntry {
            let mut forged = good.clone();
            forged.signature = by.sign(ENTRY, &good.signed());
            forged
        }
    }

    #[test]
    fn what_the_daemon_locked_can_be_opened_again() {
        let t = Try::new();
        for text in [&b""[..], b"hello", &vec![7; 1024 * 1024]] {
            let bytes = t.lock(41, Kind::Entry, text).to_bytes();
            assert_eq!(bytes.len(), text.len() + 155);
            let sealed = SealedEntry::from_bytes(&bytes).unwrap();
            assert_eq!((sealed.number, sealed.key), (41, t.key.name()));
            assert!(t.entry(&sealed, 41).unwrap() == text);
            let sealed = t.lock(5, Kind::Info, text);
            assert!(t.info(&sealed).unwrap() == text);
        }
    }

    #[test]
    fn the_same_text_never_looks_the_same() {
        let t = Try::new();
        let one = t.lock(1, Kind::Entry, b"hello");
        assert_ne!(one, t.lock(1, Kind::Entry, b"hello"));
    }

    #[test]
    fn an_entry_opens_only_at_its_own_place() {
        let t = Try::new();
        let sealed = t.lock(41, Kind::Entry, b"hello");
        assert_eq!(t.entry(&sealed, 42), Err(Refused::OtherPlace));
        assert_eq!(t.info(&sealed), Err(Refused::OtherPlace));
        let info = t.lock(41, Kind::Info, b"hello");
        assert_eq!(t.entry(&info, 41), Err(Refused::OtherPlace));
        // Another session of the same machine.
        let mut other = t.place(41, Kind::Entry);
        other.session = Id::random();
        let list = &t.mac.list;
        let sealed = SealedEntry::lock(&other, b"hello", &t.key, list, &t.daemon).unwrap();
        assert_eq!(t.entry(&sealed, 41), Err(Refused::OtherPlace));
        // Another key for the same main key.
        let key = SessionKey::random(&list.main());
        let place = t.place(41, Kind::Entry);
        let sealed = SealedEntry::lock(&place, b"hello", &key, list, &t.daemon).unwrap();
        assert_eq!(t.entry(&sealed, 41), Err(Refused::OtherKey));
    }

    #[test]
    fn the_server_cannot_move_an_entry() {
        let t = Try::new();
        let good = t.lock(41, Kind::Entry, b"hello");
        let check = |change: fn(&mut SealedEntry), open: fn(&Try, &SealedEntry) -> _| {
            let mut moved = good.clone();
            change(&mut moved);
            let read: Result<Vec<u8>, Refused> = open(&t, &moved);
            assert_eq!(read, Err(Refused::BadSignature));
        };
        check(|moved| moved.number = 42, |t, moved| t.entry(moved, 42));
        check(
            |moved| moved.session = Id::random(),
            |t, moved| t.entry(moved, 41),
        );
        check(|moved| moved.kind = Kind::Info, |t, moved| t.info(moved));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let t = Try::new();
        let good = t.lock(41, Kind::Entry, b"hello").to_bytes();
        let keys = t.keys();
        for bad in with_a_changed_bit(&good) {
            let bad = SealedEntry::from_bytes(&bad);
            let read = bad.and_then(|bad| keys.open_entry(&bad, 41, &mut None));
            assert!(read.is_err());
        }
    }

    /// A removed phone still has the session key, and the server helps it.
    #[test]
    fn only_the_daemon_can_write() {
        let mut t = Try::new();
        let good = t.lock(41, Kind::Entry, b"good");
        let (phone, _) = t.mac.add(Who::Device, "phone");
        let (pi, _) = t.mac.add(Who::Machine, "pi");
        for by in [&phone.signing, &pi.signing, &t.mac.keys.signing] {
            let made_up = t.forge(&good, by);
            assert_eq!(t.entry(&made_up, 41), Err(Refused::BadSignature));
        }
        // With another text and the signature of the real entry.
        let mut mixed = good.clone();
        mixed.locked = t.lock(41, Kind::Entry, b"bad!").locked;
        assert_eq!(t.entry(&mixed, 41), Err(Refused::BadSignature));
        assert_eq!(t.entry(&good, 41), Ok(b"good".to_vec()));
        // Only a machine can lock an entry at all.
        let (place, list) = (t.place(41, Kind::Entry), &t.mac.list);
        let refused = SealedEntry::lock(&place, b"bad", &t.key, list, &phone.signing);
        assert_eq!(refused, Err(CannotLock::NotInList));
    }

    #[test]
    fn an_older_state_is_refused() {
        let t = Try::new();
        let old = t.lock(7, Kind::Info, b"working");
        let new = t.lock(8, Kind::Info, b"needs you");
        let (keys, mut seen) = (t.keys(), None);
        assert_eq!(keys.open_info(&old, &mut seen), Ok(b"working".to_vec()));
        assert_eq!(keys.open_info(&new, &mut seen), Ok(b"needs you".to_vec()));
        assert_eq!(keys.open_info(&old, &mut seen), Err(Refused::Older));
        // The same one again does no harm, and also not when it is sent again.
        for again in [&new, &t.lock(8, Kind::Info, b"needs you")] {
            assert_eq!(keys.open_info(again, &mut seen), Ok(b"needs you".to_vec()));
        }
        let other = t.lock(8, Kind::Info, b"ready");
        let refused = keys.open_info(&other, &mut seen);
        assert_eq!(refused, Err(Refused::Conflict(8)));
        // The server cannot give the old one a higher number.
        let mut renamed = old;
        renamed.number = 9;
        let refused = keys.open_info(&renamed, &mut seen);
        assert_eq!(refused, Err(Refused::BadSignature));
        assert_eq!(seen, Some(Seen::new(8, b"needs you")));
    }

    /// After all devices were lost, the user starts again with a new main key.
    /// It has epoch 1 too, but it is another key.
    #[test]
    fn a_key_for_another_main_key_with_the_same_epoch_is_noticed() {
        let t = Try::new();
        let other = Try::new();
        assert_eq!(other.mac.list.main().epoch, t.mac.list.main().epoch);
        let (place, list) = (t.place(1, Kind::Entry), &t.mac.list);
        let refused = SealedEntry::lock(&place, b"hello", &other.key, list, &t.daemon);
        assert_eq!(refused, Err(CannotLock::OtherKey));
    }

    #[test]
    fn a_daemon_believes_only_its_own_numbers() {
        let t = Try::new();
        let own = t.daemon.signer();
        let ask = |entry: &SealedEntry, kind| entry.own_number(&own, &t.session, kind);
        let newest = t.lock(500, Kind::Entry, b"hello");
        assert_eq!(ask(&newest, Kind::Entry), Ok(500));
        assert_eq!(ask(&newest, Kind::Info), Err(Refused::OtherPlace));
        // The server wants to push it to the end.
        let mut pushed = newest.clone();
        pushed.number = u64::MAX;
        assert_eq!(ask(&pushed, Kind::Entry), Err(Refused::BadSignature));
        let made_up = t.forge(&pushed, &SigningKey::random());
        assert_eq!(ask(&made_up, Kind::Entry), Err(Refused::BadSignature));
        let refused = newest.own_number(&own, &Id::random(), Kind::Entry);
        assert_eq!(refused, Err(Refused::OtherPlace));
    }

    #[test]
    fn a_text_that_is_too_large_is_refused_on_both_sides() {
        let t = Try::new();
        let place = t.place(1, Kind::Entry);
        let large = vec![1; MOST_BYTES + 1000];
        let refused = SealedEntry::lock(&place, &large, &t.key, &t.mac.list, &t.daemon);
        assert_eq!(refused, Err(CannotLock::TooLarge));
        let mut bytes = t.lock(1, Kind::Entry, b"hello").to_bytes();
        bytes.extend_from_slice(&large);
        assert_eq!(SealedEntry::from_bytes(&bytes), Err(Refused::NotReadable));
    }
}
