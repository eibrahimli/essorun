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
//! The place is session, name of the key, number and kind (49 bytes). Signed, after the
//! label `essorun/entry/1`: the place and everything after the signature. The
//! lock uses the same label, with its length in front, and the place as its
//! associated data.
//!
//! The server sees the place and the size. It needs them to find an entry.
//!
//! **Who can write.** All devices of the user know the session key, also one
//! that was removed later. So the lock alone does not say who wrote something.
//! The signature binds the entry to the daemon's signing key.
//!
//! Use the signed envelope chain to select a key for an entry. Save the
//! latest state number and report missing or conflicting data. The server can
//! hide entries or a newer state, so ask the daemon when it is available.

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    id::Id,
    keys::{KeyName, MainPublic, SessionKey, Signer, SigningKey},
    lock::{check_locked_size, hash, lock_shared, open_shared},
    sign::{Label, Signature},
};

const ENTRY: Label = Label::new("essorun/entry/1");
const ENTRY_TEXT: Label = Label::new("essorun/entry-text/1");
/// Session, name of the key, number and kind.
const PLACE: usize = ID + KeyName::LENGTH + 8 + 1;

/// Where a text belongs. The daemon never uses a place for two different texts.
/// Both would have a good signature, and the server could choose one of them.
/// So it saves the number before it sends anything.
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

/// The latest verified state number and text digest. Save these together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenInfo {
    pub number: u64,
    pub digest: [u8; 32],
}

impl SealedEntry {
    /// For the daemon. `main` is the public main key that it has now, and
    /// `signing` its own key. A session key for an older main key is refused,
    /// because a removed device may know it: make a new one for `main` first.
    pub fn lock(
        place: &Context,
        plain: &[u8],
        key: &SessionKey,
        main: &MainPublic,
        signing: &SigningKey,
    ) -> Result<Self, CannotLock> {
        if !key.is_for(main) {
            return Err(CannotLock::OtherKey);
        }
        let Context {
            session,
            number,
            kind,
        } = place.clone();
        let mut sealed = Self {
            session,
            key: key.name(),
            number,
            kind,
            signature: Signature::from_bytes([0; Signature::LENGTH]),
            locked: Vec::new(),
        };
        sealed.locked = lock_shared(key.secret(), &sealed.associated(), plain)?;
        sealed.signature = signing.sign(ENTRY, &sealed.signed());
        Ok(sealed)
    }

    pub(crate) fn open_seen(
        &self, key: &SessionKey, daemon: &Signer, session: &Id, number: u64,
        seen: &mut Option<[u8; 32]>,
    ) -> Result<Vec<u8>, Refused> {
        let plain = self.open_entry(key, daemon, session, number)?;
        let name = hash(ENTRY_TEXT, &plain);
        if seen.is_some_and(|earlier| earlier != name) {
            return Err(Refused::EntryConflict(number));
        }
        *seen = Some(name);
        Ok(plain)
    }

    pub(crate) fn open_seen_info(
        &self, key: &SessionKey, daemon: &Signer, session: &Id, number: u64,
        seen: &mut Option<SeenInfo>,
    ) -> Result<Vec<u8>, Refused> {
        if self.number != number { return Err(Refused::OtherPlace); }
        let mut high = seen.as_ref().map_or(0, |previous| previous.number);
        let plain = self.open_info(key, daemon, session, &mut high)?;
        let digest = hash(ENTRY_TEXT, &plain);
        if seen.as_ref().is_some_and(|previous| previous.number == number && previous.digest != digest) {
            return Err(Refused::EntryConflict(number));
        }
        *seen = Some(SeenInfo { number, digest });
        Ok(plain)
    }

    /// Opens entry `number` with the key chosen from the signed envelopes.
    /// Use the signer registered for that part of the session history.
    fn open_entry(
        &self,
        key: &SessionKey,
        daemon: &Signer,
        session: &Id,
        number: u64,
    ) -> Result<Vec<u8>, Refused> {
        self.check(daemon, session, Kind::Entry)?;
        if self.number != number {
            return Err(Refused::OtherPlace);
        }
        self.unlock(key)
    }

    /// Opens the state and advances its saved number only on success.
    fn open_info(
        &self,
        key: &SessionKey,
        daemon: &Signer,
        session: &Id,
        seen: &mut u64,
    ) -> Result<Vec<u8>, Refused> {
        self.check(daemon, session, Kind::Info)?;
        if self.number < *seen {
            return Err(Refused::Older);
        }
        let plain = self.unlock(key)?;
        *seen = self.number;
        Ok(plain)
    }

    /// For a daemon that may come back from an old backup: the number of
    /// something that it locked itself, as the server still has it. Go on after
    /// the highest one, with a new session key when it is higher than the own.
    pub fn own_number(&self, own: &Signer, session: &Id, kind: Kind) -> Result<u64, Refused> {
        self.check(own, session, kind)?;
        Ok(self.number)
    }

    /// Nothing else in here counts before the signature was checked.
    fn check(&self, daemon: &Signer, session: &Id, kind: Kind) -> Result<(), Refused> {
        daemon.check(ENTRY, &self.signed(), &self.signature)?;
        (self.session == *session && self.kind == kind)
            .then_some(())
            .ok_or(Refused::OtherPlace)
    }

    fn unlock(&self, key: &SessionKey) -> Result<Vec<u8>, Refused> {
        if self.key != key.name() {
            return Err(Refused::OtherKey);
        }
        open_shared(key.secret(), &self.associated(), &self.locked)
            .map(|mut plain| std::mem::take(&mut *plain))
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
        devices::{Edit, Kind as Who},
        envelope::SessionEnvelope,
        keys::MainKey,
        members::{Change, ServerState},
        recovery::RecoveryKey,
        testing::{known, with_a_changed_bit},
    };

    /// A machine with one session, and the main key of the user.
    struct Try {
        main: MainKey,
        daemon: SigningKey,
        machine: Id,
        session: Id,
        key: SessionKey,
    }

    impl Try {
        fn new() -> Self {
            let main = MainKey::after(0);
            Self {
                key: SessionKey::random(&main.public()),
                daemon: SigningKey::random(),
                machine: Id::random(),
                session: Id::random(),
                main,
            }
        }

        fn place(&self, number: u64, kind: Kind) -> Context {
            Context {
                session: self.session.clone(),
                number,
                kind,
            }
        }

        fn lock(&self, number: u64, kind: Kind, plain: &[u8]) -> SealedEntry {
            let (place, main) = (self.place(number, kind), self.main.public());
            SealedEntry::lock(&place, plain, &self.key, &main, &self.daemon).unwrap()
        }

        fn entry(&self, sealed: &SealedEntry, number: u64) -> Result<Vec<u8>, Refused> {
            sealed.open_entry(&self.key, &self.daemon.signer(), &self.session, number)
        }

        fn info(&self, sealed: &SealedEntry, mut seen: u64) -> Result<Vec<u8>, Refused> {
            sealed.open_info(&self.key, &self.daemon.signer(), &self.session, &mut seen)
        }

        fn envelope(&self) -> SessionEnvelope {
            SessionEnvelope::seal(&self.key, &self.session, &self.machine, &self.daemon, 0, None).unwrap()
        }
    }

    #[test]
    fn what_the_daemon_locked_can_be_opened_again() {
        let t = Try::new();
        for plain in [&b""[..], b"hello", &vec![7; 1024 * 1024]] {
            let bytes = t.lock(41, Kind::Entry, plain).to_bytes();
            assert_eq!(bytes.len(), plain.len() + 155);
            let sealed = SealedEntry::from_bytes(&bytes).unwrap();
            assert_eq!((sealed.number, sealed.key), (41, t.key.name()));
            assert!(t.entry(&sealed, 41).unwrap() == plain);
            let sealed = t.lock(5, Kind::Info, plain);
            assert!(t.info(&sealed, 0).unwrap() == plain);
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
        assert_eq!(t.info(&sealed, 0), Err(Refused::OtherPlace));
        let info = t.lock(41, Kind::Info, b"hello");
        assert_eq!(t.entry(&info, 41), Err(Refused::OtherPlace));
        let signer = t.daemon.signer();
        let refused = sealed.open_entry(&t.key, &signer, &Id::random(), 41);
        assert_eq!(refused, Err(Refused::OtherPlace));
        // Another key of the same epoch.
        let other = SessionKey::random(&t.main.public());
        let refused = sealed.open_entry(&other, &signer, &t.session, 41);
        assert_eq!(refused, Err(Refused::OtherKey));
    }

    #[test]
    fn the_server_cannot_move_an_entry() {
        let t = Try::new();
        let good = t.lock(41, Kind::Entry, b"hello");
        let mut moved = good.clone();
        moved.number = 42;
        assert_eq!(t.entry(&moved, 42), Err(Refused::BadSignature));
        let mut moved = good.clone();
        moved.session = Id::random();
        let refused = moved.open_entry(&t.key, &t.daemon.signer(), &moved.session, 41);
        assert_eq!(refused, Err(Refused::BadSignature));
        let mut moved = good.clone();
        moved.kind = Kind::Info;
        assert_eq!(t.info(&moved, 0), Err(Refused::BadSignature));
        let mut moved = good;
        moved.key = SessionKey::random(&t.main.public()).name();
        assert_eq!(t.entry(&moved, 41), Err(Refused::BadSignature));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let t = Try::new();
        let good = t.lock(41, Kind::Entry, b"hello").to_bytes();
        for bad in with_a_changed_bit(&good) {
            let refused = SealedEntry::from_bytes(&bad).and_then(|bad| t.entry(&bad, 41));
            assert!(refused.is_err());
        }
    }

    /// A removed phone still has the session key, and the server helps it.
    #[test]
    fn only_the_daemon_can_write() {
        let t = Try::new();
        let phone = SigningKey::random();
        let (place, main) = (t.place(41, Kind::Entry), t.main.public());
        let made_up = SealedEntry::lock(&place, b"bad", &t.key, &main, &phone).unwrap();
        assert_eq!(t.entry(&made_up, 41), Err(Refused::BadSignature));

        // With the signature of the real entry at this place.
        let real = t.lock(41, Kind::Entry, b"good");
        let mut mixed = made_up;
        mixed.signature = real.signature;
        assert_eq!(t.entry(&mixed, 41), Err(Refused::BadSignature));
        assert_eq!(t.entry(&real, 41), Ok(b"good".to_vec()));

        // Another machine of the user is not the daemon of this session.
        let other = SigningKey::random();
        let made_up = SealedEntry::lock(&place, b"bad", &t.key, &main, &other).unwrap();
        assert_eq!(t.entry(&made_up, 41), Err(Refused::BadSignature));
    }

    #[test]
    fn an_older_state_is_refused() {
        let t = Try::new();
        let (old, new) = (
            t.lock(7, Kind::Info, b"working"),
            t.lock(8, Kind::Info, b"needs you"),
        );
        assert_eq!(t.info(&old, 0), Ok(b"working".to_vec()));
        assert_eq!(t.info(&new, old.number), Ok(b"needs you".to_vec()));
        assert_eq!(t.info(&old, new.number), Err(Refused::Older));
        // The same one again does no harm.
        assert_eq!(t.info(&new, new.number), Ok(b"needs you".to_vec()));
        // The server cannot give the old one a higher number.
        let mut renamed = old;
        renamed.number = 9;
        assert_eq!(t.info(&renamed, 8), Err(Refused::BadSignature));
    }

    #[test]
    fn a_removed_device_can_neither_read_nor_write_what_comes_after() {
        let words = RecoveryKey::random();
        let ((keys, mac), (lost_phone, phone)) = (known("mac"), known("phone"));
        let first = Change::start(mac, &keys.signing, &words).unwrap();
        let mut server = ServerState::start(&first.to_bytes()).unwrap();
        let list = first.accepted(server.head().name()).unwrap();
        let addition = Change::new(&list, &keys.signing, Edit::Add(Who::Device, phone)).unwrap();
        let head = server.apply(&addition.to_bytes()).unwrap();
        let list = addition.accepted(head).unwrap();
        let mut t = Try::new();
        t.main = list.main_key().unwrap().copy();
        t.key = SessionKey::random(&t.main.public());
        let before = t.lock(1, Kind::Entry, b"before");
        // The lost phone keeps everything that it had.
        let old_envelope = t.envelope();
        let signer = t.daemon.signer();
        let lost_key = old_envelope.open(&t.main, &t.machine, &signer).unwrap();
        let removal = Change::new(&list, &keys.signing, Edit::Remove {
            signers: &[lost_phone.signing.signer()], words: None,
        }).unwrap();
        let head = server.apply(&removal.to_bytes()).unwrap();
        let next = removal.accepted(head).unwrap();
        let lost_main = std::mem::replace(&mut t.main, next.main_key().unwrap().copy());

        // The daemon cannot go on with the old key by mistake.
        let (place, main) = (t.place(2, Kind::Entry), t.main.public());
        assert!(!t.key.is_for(&main));
        let refused = SealedEntry::lock(&place, b"after", &t.key, &main, &t.daemon);
        assert_eq!(refused, Err(CannotLock::OtherKey));
        t.key = SessionKey::random(&main);
        let (envelope, after) = (t.envelope(), t.lock(2, Kind::Entry, b"after"));
        assert_eq!((envelope.main, envelope.key), (main.name(), after.key));

        // It cannot read.
        let refused = after.open_entry(&lost_key, &signer, &t.session, 2);
        assert_eq!(refused, Err(Refused::OtherKey));
        let mut renamed = after.clone();
        renamed.key = lost_key.name();
        assert!(renamed.unlock(&lost_key).is_err());
        let refused = envelope.open(&lost_main, &t.machine, &signer);
        assert_eq!(refused, Err(Refused::OtherKey));

        // It cannot write, neither for the new key nor for the old one.
        let (old, phone) = (lost_main.public(), &lost_phone.signing);
        let made_up = SealedEntry::lock(&place, b"bad", &lost_key, &old, phone).unwrap();
        for name in [lost_key.name(), t.key.name()] {
            let mut made_up = made_up.clone();
            made_up.key = name;
            for key in [&t.key, &lost_key] {
                let refused = made_up.open_entry(key, &signer, &t.session, 2);
                assert_eq!(refused, Err(Refused::BadSignature));
            }
        }

        // It still opens what it could read before.
        let old = before.open_entry(&lost_key, &signer, &t.session, 1);
        assert_eq!(old, Ok(b"before".to_vec()));
    }

    /// After all devices were lost, the user starts again with a new main key.
    /// It has epoch 1 too, but it is another key.
    #[test]
    fn a_key_for_another_main_key_with_the_same_epoch_is_noticed() {
        let t = Try::new();
        let new = MainKey::after(0).public();
        assert_eq!(new.epoch, t.main.epoch());
        assert!(t.key.is_for(&t.main.public()) && !t.key.is_for(&new));
        let place = t.place(1, Kind::Entry);
        let refused = SealedEntry::lock(&place, b"hello", &t.key, &new, &t.daemon);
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
        let (place, main) = (t.place(u64::MAX, Kind::Entry), t.main.public());
        let other = SigningKey::random();
        let made_up = SealedEntry::lock(&place, b"x", &t.key, &main, &other).unwrap();
        assert_eq!(ask(&made_up, Kind::Entry), Err(Refused::BadSignature));
        let refused = newest.own_number(&own, &Id::random(), Kind::Entry);
        assert_eq!(refused, Err(Refused::OtherPlace));
    }

    /// The backup knows entry 40 and state 300. The phone already saw 41 and 500.
    #[test]
    fn a_daemon_that_comes_back_from_a_backup_never_uses_a_place_twice() {
        let mut t = Try::new();
        let phone_key = SessionKey::from_secret_bytes(&t.key.to_secret_bytes()).unwrap();
        let (own, session) = (t.daemon.signer(), t.session.clone());
        let entry = t.lock(41, Kind::Entry, b"The tests fail");
        let state = t.lock(500, Kind::Info, b"failed");
        let numbers = [(40, &entry, Kind::Entry), (300, &state, Kind::Info)];
        let [next_entry, next_state] = numbers.map(|(backup, newest, kind)| {
            let known = newest.own_number(&own, &session, kind).unwrap();
            assert!(known > backup);
            known + 1
        });
        // It noticed the backup, so it takes a new session key.
        t.key = SessionKey::random(&t.main.public());
        let after = t.lock(next_entry, Kind::Entry, b"The tests pass");
        assert_eq!(t.entry(&after, 42), Ok(b"The tests pass".to_vec()));
        let newer = t.lock(next_state, Kind::Info, b"ready");
        assert_eq!(t.info(&newer, state.number), Ok(b"ready".to_vec()));

        let read = entry.open_entry(&phone_key, &own, &session, 41);
        assert_eq!(read, Ok(b"The tests fail".to_vec()));
    }

    #[test]
    fn a_text_that_is_too_large_is_refused_on_both_sides() {
        use crate::lock::MOST_BYTES;
        let t = Try::new();
        let (place, main) = (t.place(1, Kind::Entry), t.main.public());
        let large = vec![1; MOST_BYTES + 1000];
        let refused = SealedEntry::lock(&place, &large, &t.key, &main, &t.daemon);
        assert_eq!(refused, Err(CannotLock::TooLarge));
        let mut bytes = t.lock(1, Kind::Entry, b"hello").to_bytes();
        bytes.extend_from_slice(&large);
        assert_eq!(SealedEntry::from_bytes(&bytes), Err(Refused::NotReadable));
    }
}
