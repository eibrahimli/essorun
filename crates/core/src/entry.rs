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
//! an entry, because it knows the keys and the daemon.
//!
//! **What nobody can prevent.** The server can hide entries and a newer state.
//! A gap in the numbers shows that an entry is missing. For the newest ones, ask
//! the daemon. Somebody who took over a machine can change its sessions.
//!
//! **An entry that no device can open** ([`Refused::KeyMissing`]). A device in the
//! wrong hands can make a main key and give it to nobody. What a daemon locks
//! until the next change opens only there. The daemon has the text. So it locks
//! everything again that has the same [`SealedEntry::key`], with a new key and the
//! same numbers.

use crate::{
    CannotLock, Refused,
    bytes::{ID, Reader, VERSION, Writer},
    devices::DeviceList,
    envelope::SessionKey,
    id::Id,
    keys::{KeyName, Signer, SigningKey},
    lock::{check_locked_size, hash, lock_shared, open_shared},
    sign::{Label, Signature},
};

const ENTRY: Label = Label::new("essorun/entry/1");
const TEXT: Label = Label::new("essorun/entry-text/1");
/// Session, name of the key, number and kind.
const PLACE: usize = ID + KeyName::LENGTH + 8 + 1;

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
    /// For an entry, its number in the history. For the state, a counter of its
    /// own, which goes up by one with each change and never back.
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
    /// is refused, because a removed device may know it. So is one from before a
    /// new pairing. Make a new one first.
    ///
    /// Never use a number for two different texts. Both would have a good
    /// signature, and the server could choose one of them. So save the number and
    /// the text before you send anything. To send the same text again is fine.
    pub fn lock(
        key: &SessionKey,
        kind: Kind,
        number: u64,
        text: &[u8],
        list: &DeviceList,
        signing: &SigningKey,
    ) -> Result<Self, CannotLock> {
        if !key.counts(list, signing.signer()) {
            return Err(CannotLock::OtherKey);
        }
        let mut sealed = Self {
            session: key.envelope().session.clone(),
            key: key.envelope().key,
            number,
            kind,
            signature: Signature::from_bytes([0; Signature::LENGTH]),
            locked: Vec::new(),
        };
        sealed.locked = lock_shared(key.secret(), &sealed.associated(), text)?;
        sealed.signature = signing.sign(ENTRY, &sealed.signed());
        Ok(sealed)
    }

    /// After [`check`](Self::check), with the key that it names.
    pub(crate) fn open(&self, key: &SessionKey) -> Result<Vec<u8>, Refused> {
        open_shared(key.secret(), &self.associated(), &self.locked)
            .map(|mut text| std::mem::take(&mut *text))
    }

    /// For a daemon that may come back from an old backup: the number of
    /// something that it locked itself, as the server still has it. Go on after
    /// the highest one. The server can hide the newest ones. When you do not trust
    /// it, pair the machine again instead.
    pub fn own_number(&self, own: &Signer, session: &Id, kind: Kind) -> Result<u64, Refused> {
        self.check(*own, session, kind)?;
        Ok(self.number)
    }

    /// Nothing else in here counts before this.
    pub(crate) fn check(&self, daemon: Signer, session: &Id, kind: Kind) -> Result<(), Refused> {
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
        envelope::SessionKeys,
        lock::MOST_BYTES,
        testing::{Mac, with_a_changed_bit},
    };

    /// A machine with one session.
    struct Try {
        mac: Mac,
        daemon: SigningKey,
        machine: Id,
        key: SessionKey,
    }

    impl Try {
        fn new() -> Self {
            let mut mac = Mac::new();
            let (daemon, vps) = mac.add(Who::Machine, "vps");
            let (daemon, session) = (daemon.signing, Id::random());
            Self {
                key: SessionKey::new(&mac.list, &session, &daemon).unwrap(),
                machine: vps.id,
                daemon,
                mac,
            }
        }

        fn session(&self) -> &Id {
            &self.key.envelope().session
        }

        fn lock(&self, number: u64, kind: Kind, text: &[u8]) -> SealedEntry {
            self.lock_with(&self.key, number, kind, text)
        }

        fn lock_with(&self, key: &SessionKey, number: u64, kind: Kind, text: &[u8]) -> SealedEntry {
            SealedEntry::lock(key, kind, number, text, &self.mac.list, &self.daemon).unwrap()
        }

        fn keys(&self) -> SessionKeys {
            let envelopes = std::slice::from_ref(self.key.envelope());
            SessionKeys::new(&self.mac.list, &self.machine, self.session(), envelopes).unwrap()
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
            assert_eq!((sealed.number, sealed.key), (41, t.key.envelope().key));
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
        let other = SessionKey::new(&t.mac.list, &Id::random(), &t.daemon).unwrap();
        let sealed = t.lock_with(&other, 41, Kind::Entry, b"hello");
        assert_eq!(t.entry(&sealed, 41), Err(Refused::OtherPlace));
        // A key of this session that the server hides.
        let hidden = SessionKey::new(&t.mac.list, t.session(), &t.daemon).unwrap();
        let sealed = t.lock_with(&hidden, 41, Kind::Entry, b"hello");
        assert_eq!(t.entry(&sealed, 41), Err(Refused::KeyMissing));
        // The daemon names the wrong key.
        let mut wrong = sealed;
        wrong.key = t.key.envelope().key;
        let wrong = t.forge(&wrong, &t.daemon);
        assert_eq!(t.entry(&wrong, 41), Err(Refused::CannotOpen));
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

    /// Another user has a main key with epoch 1 too, and so has a new start.
    #[test]
    fn a_key_for_another_main_key_with_the_same_epoch_is_noticed() {
        let (t, other) = (Try::new(), Try::new());
        assert_eq!(other.mac.list.main().epoch, t.mac.list.main().epoch);
        let mut key = t.key.to_secret_bytes();
        // Version, secret, version, session and machine come before the main key.
        key[66..90].copy_from_slice(&other.mac.list.main().name().to_bytes());
        let key = SessionKey::from_secret_bytes(&key).unwrap();
        let refused = SealedEntry::lock(&key, Kind::Entry, 1, b"x", &t.mac.list, &t.daemon);
        assert_eq!(refused, Err(CannotLock::OtherKey));
    }

    #[test]
    fn a_daemon_believes_only_its_own_numbers() {
        let t = Try::new();
        let own = t.daemon.signer();
        let ask = |entry: &SealedEntry, kind| entry.own_number(&own, t.session(), kind);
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
        let large = vec![1; MOST_BYTES + 1000];
        let refused = SealedEntry::lock(&t.key, Kind::Entry, 1, &large, &t.mac.list, &t.daemon);
        assert_eq!(refused, Err(CannotLock::TooLarge));
        let mut bytes = t.lock(1, Kind::Entry, b"hello").to_bytes();
        bytes.extend_from_slice(&large);
        assert_eq!(SealedEntry::from_bytes(&bytes), Err(Refused::NotReadable));
    }
}
