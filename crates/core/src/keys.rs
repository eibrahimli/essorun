//! The keys: who somebody is, and what somebody can open.
//!
//! Every key comes in two halves. The secret half ([`SigningKey`], [`LockKey`],
//! [`MainKey`]) stays on its device. The public half ([`Signer`], [`Receiver`],
//! [`MainPublic`]) may be known by everybody.
//!
//! A secret type is wiped from memory when it is dropped, cannot be copied by
//! accident, and never shows its content. Wiping is a help, not a promise: the
//! compiler may leave copies behind, and so do some libraries.
//!
//! What a device saves for itself:
//!
//! | Format | Bytes |
//! | --- | --- |
//! | [`DeviceKeys::to_secret_bytes`] | version (1), signing key (32), lock key (32) |
//! | [`MainKey::to_secret_bytes`] | version (1), epoch (8), lock key (32) |
//! | [`SessionKey::to_secret_bytes`] | version (1), epoch (8), receiver of the main key (32), key (32) |
//!
//! A [`KeyName`] has 16 bytes: the epoch (8), and 8 bytes that differ for each
//! key. For a main key they are the start of the SHA-256 of the label
//! `essorun/main-name/1`, with its length in front, and its receiver. For a
//! session key they come from the key with HKDF-SHA256 and the label
//! `essorun/session-key-name/1`.
//!
//! The text form of a public key is 52 letters, 5 bits each.

use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{
    Refused,
    bytes::{Reader, VERSION, Writer, from_letters, random, to_letters},
    lock::{derive, hash},
    sign::Label,
};

/// Far more than anybody can reach, even with a bad device that goes up as fast
/// as it may (see [`crate::devices`]). So there is always a next epoch.
const MOST_EPOCHS: u64 = u64::MAX / 2;

const MAIN_NAME: Label = Label::new("essorun/main-name/1");
const SESSION_NAME: Label = Label::new("essorun/session-key-name/1");

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("this is not a key")]
pub struct NotAKey;

/// `Debug` shows only the name of the type, and `==` always takes the same time.
macro_rules! secret {
    ($name:ident) => {
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "(secret)"))
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                let (own, other) = (self.to_secret_bytes(), other.to_secret_bytes());
                subtle::ConstantTimeEq::ct_eq(own.as_slice(), other.as_slice()).into()
            }
        }

        impl Eq for $name {}
    };
}
pub(crate) use secret;

/// The text form of a public key, which is also its form in JSON.
macro_rules! public {
    ($name:ident) => {
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&to_letters(&self.to_bytes()))
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "({})"), self)
            }
        }

        impl From<$name> for String {
            fn from(key: $name) -> Self {
                key.to_string()
            }
        }

        impl TryFrom<String> for $name {
            type Error = NotAKey;

            fn try_from(text: String) -> Result<Self, NotAKey> {
                Self::from_bytes(*from_letters(&text).ok_or(NotAKey)?)
            }
        }
    };
}

/// Signs what this device sends.
pub struct SigningKey(ed25519_dalek::SigningKey);

secret!(SigningKey);

impl SigningKey {
    pub fn random() -> Self {
        Self::from_secret_bytes(&random())
    }

    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(ed25519_dalek::SigningKey::from_bytes(bytes))
    }

    pub fn to_secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.0.to_bytes())
    }

    pub fn signer(&self) -> Signer {
        Signer(self.0.verifying_key())
    }

    pub(crate) fn inner(&self) -> &ed25519_dalek::SigningKey {
        &self.0
    }
}

/// The public half of a [`SigningKey`]. It is also the name of a device.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Signer(ed25519_dalek::VerifyingKey);

public!(Signer);

impl Signer {
    /// Refuses a weak key, for which a signature fits to almost any content,
    /// and a second way to write the same key.
    pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, NotAKey> {
        let key = ed25519_dalek::VerifyingKey::from_bytes(&bytes).map_err(|_| NotAKey)?;
        let only_form = key.to_edwards().compress().to_bytes() == bytes;
        (only_form && !key.is_weak())
            .then_some(Self(key))
            .ok_or(NotAKey)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub(crate) fn inner(&self) -> &ed25519_dalek::VerifyingKey {
        &self.0
    }
}

/// Opens what was locked for its [`Receiver`].
pub struct LockKey(Zeroizing<[u8; 32]>);

secret!(LockKey);

impl LockKey {
    pub fn random() -> Self {
        Self(random())
    }

    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    pub fn to_secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    pub fn receiver(&self) -> Receiver {
        self.with_inner(|key| Receiver(key.public_key().to_bytes()))
    }

    /// The key of `crypto_box` 0.9.1 keeps two copies and wipes only one of
    /// them (<https://github.com/RustCrypto/nacl-compat/issues/191>). So it
    /// exists only for a moment, and is overwritten here.
    pub(crate) fn with_inner<T>(&self, work: impl FnOnce(&crypto_box::SecretKey) -> T) -> T {
        let mut key = crypto_box::SecretKey::from_bytes(*self.0);
        let result = work(&key);
        key = crypto_box::SecretKey::from_bytes([0; 32]);
        std::hint::black_box(&key);
        result
    }
}

/// The public half of a [`LockKey`]. Everybody can lock something for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Receiver([u8; 32]);

public!(Receiver);

impl Receiver {
    /// Refuses a weak key. Everybody could open what is locked for it.
    pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, NotAKey> {
        // The highest bit is ignored by X25519, so it would be a second way to
        // write the same key.
        let second_form = bytes[31] & 0x80 != 0;
        // With a weak key the shared secret is always zero (RFC 7748, 6.1).
        let mut point = ed25519_dalek::VerifyingKey::default().to_montgomery();
        point.0 = bytes;
        let weak = point.mul_clamped([1; 32]).to_bytes() == [0; 32];
        (!second_form && !weak)
            .then_some(Self(bytes))
            .ok_or(NotAKey)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0
    }
}

/// The secret keys of one phone, computer or daemon.
pub struct DeviceKeys {
    pub signing: SigningKey,
    pub lock: LockKey,
}

secret!(DeviceKeys);

impl DeviceKeys {
    pub fn random() -> Self {
        Self {
            signing: SigningKey::random(),
            lock: LockKey::random(),
        }
    }

    pub fn id(&self) -> DeviceId {
        DeviceId {
            signer: self.signing.signer(),
            receiver: self.lock.receiver(),
        }
    }

    /// To save them in a place that only this program can read.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        Writer::with_space(65)
            .add(&[VERSION])
            .add(self.signing.to_secret_bytes().as_slice())
            .add(self.lock.0.as_slice())
            .finish()
    }

    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let keys = Self {
            signing: SigningKey::from_secret_bytes(&*reader.secret()?),
            lock: LockKey(reader.secret()?),
        };
        reader.end()?;
        Ok(keys)
    }
}

/// The public keys of one phone, computer or daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId {
    pub signer: Signer,
    pub receiver: Receiver,
}

/// Opens all sessions. Only the devices of the user have it, never a daemon.
pub struct MainKey {
    epoch: u64,
    lock: LockKey,
}

secret!(MainKey);

impl MainKey {
    /// For the very first device. The epoch starts with 1.
    pub fn random() -> Self {
        Self {
            epoch: 1,
            lock: LockKey::random(),
        }
    }

    /// The key after this one and after `epoch`. It is new, so the old key says
    /// nothing about it. Only [`crate::devices`] makes one, for everybody.
    pub(crate) fn next_after(&self, epoch: u64) -> Self {
        Self {
            epoch: self.epoch.max(epoch).saturating_add(1),
            lock: LockKey::random(),
        }
    }

    /// Only for a second list with the same main key.
    pub(crate) fn copy(&self) -> Self {
        Self {
            epoch: self.epoch,
            lock: LockKey(self.lock.0.clone()),
        }
    }

    /// Goes up by one each time a device is removed.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn lock(&self) -> &LockKey {
        &self.lock
    }

    /// The half that a daemon gets.
    pub fn public(&self) -> MainPublic {
        MainPublic {
            epoch: self.epoch,
            receiver: self.lock.receiver(),
        }
    }

    /// To save it where only this program can read it (decision 0031).
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        self.write(Writer::with_space(1 + Self::LENGTH).add(&[VERSION]))
            .finish()
    }

    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let key = Self::read(&mut reader)?;
        reader.end()?;
        Ok(key)
    }

    /// The epoch (8 bytes) and the secret (32 bytes), inside other formats.
    pub(crate) const LENGTH: usize = 40;

    pub(crate) fn write(&self, writer: Writer) -> Writer {
        writer
            .add(&self.epoch.to_be_bytes())
            .add(self.lock.0.as_slice())
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            epoch: read_epoch(reader)?,
            lock: LockKey(reader.secret()?),
        })
    }
}

/// The public half of the [`MainKey`]: enough to lock sessions for the user,
/// but not to open them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MainPublic {
    pub epoch: u64,
    pub receiver: Receiver,
}

impl MainPublic {
    pub fn name(&self) -> KeyName {
        let hash = hash(MAIN_NAME, &self.receiver.to_bytes());
        let mut short = [0; 8];
        short.copy_from_slice(&hash[..8]);
        KeyName {
            epoch: self.epoch,
            short,
        }
    }

    /// The epoch (8 bytes) and the receiver (32 bytes), inside other formats.
    pub(crate) fn write(&self, writer: Writer) -> Writer {
        writer
            .add(&self.epoch.to_be_bytes())
            .add(&self.receiver.to_bytes())
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            epoch: read_epoch(reader)?,
            receiver: Receiver::from_bytes(reader.array()?).map_err(|_| Refused::NotReadable)?,
        })
    }
}

/// Names a main key or a session key, and says nothing about it. The server
/// finds the right envelope and entries with it.
///
/// The epoch alone is not enough. A user who lost every device starts again with
/// epoch 1, and a daemon that comes back from a backup makes a new session key
/// for the same main key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyName {
    epoch: u64,
    short: [u8; 8],
}

impl KeyName {
    pub const LENGTH: usize = 16;

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn to_bytes(&self) -> [u8; Self::LENGTH] {
        let mut bytes = [0; Self::LENGTH];
        bytes[..8].copy_from_slice(&self.epoch.to_be_bytes());
        bytes[8..].copy_from_slice(&self.short);
        bytes
    }

    pub(crate) fn read(reader: &mut Reader<'_>) -> Result<Self, Refused> {
        Ok(Self {
            epoch: read_epoch(reader)?,
            short: reader.array()?,
        })
    }
}

/// Such as `2-0h3jw8k5mz1pq`.
impl fmt::Display for KeyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.epoch, *to_letters(&self.short))
    }
}

impl fmt::Debug for KeyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

pub(crate) fn read_epoch(reader: &mut Reader<'_>) -> Result<u64, Refused> {
    let epoch = u64::from_be_bytes(reader.array()?);
    (1..=MOST_EPOCHS)
        .contains(&epoch)
        .then_some(epoch)
        .ok_or(Refused::NotReadable)
}

/// Locks the content of one session, as long as the user has one main key.
///
/// After a device was removed, every session that goes on needs a new session
/// key. The removed device still knows the old one, and would read on. So the
/// key remembers the main key that it was made for, and
/// [`SealedEntry::lock`](crate::entry::SealedEntry::lock) refuses it for another.
pub struct SessionKey {
    main: MainPublic,
    secret: Zeroizing<[u8; 32]>,
}

secret!(SessionKey);

impl SessionKey {
    /// For a new session, and for one that goes on with a new main key. Next,
    /// make the [`SessionEnvelope`](crate::envelope::SessionEnvelope) for it.
    pub fn random(main: &MainPublic) -> Self {
        Self::new(main, random())
    }

    pub(crate) fn new(main: &MainPublic, secret: Zeroizing<[u8; 32]>) -> Self {
        Self {
            main: *main,
            secret,
        }
    }

    /// The entries that this key locks and its envelope have the same name.
    pub fn name(&self) -> KeyName {
        KeyName {
            epoch: self.main.epoch,
            short: *derive(self.secret.as_slice(), SESSION_NAME),
        }
    }

    /// Can the daemon still use this key? When not, it makes a new one.
    pub fn is_for(&self, main: &MainPublic) -> bool {
        self.main == *main
    }

    /// To save it where only this program can read it.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        self.main
            .write(Writer::with_space(73).add(&[VERSION]))
            .add(self.secret.as_slice())
            .finish()
    }

    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self, Refused> {
        let mut reader = Reader::new(bytes);
        reader.version()?;
        let key = Self::new(&MainPublic::read(&mut reader)?, reader.secret()?);
        reader.end()?;
        Ok(key)
    }

    pub(crate) fn main(&self) -> &MainPublic {
        &self.main
    }

    pub(crate) fn secret(&self) -> &[u8; 32] {
        &self.secret
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_keys_can_be_read_back() {
        let keys = DeviceKeys::random();
        let saved = keys.to_secret_bytes();
        let read = DeviceKeys::from_secret_bytes(&saved).unwrap();
        assert_eq!(read, keys);
        assert_eq!(read.id(), keys.id());

        let main = MainKey::random().next_after(0);
        let saved = main.to_secret_bytes();
        let read = MainKey::from_secret_bytes(&saved).unwrap();
        assert_eq!(read, main);
        assert_eq!(read.public(), main.public());
        assert_eq!(read.epoch(), 2);

        let key = SessionKey::random(&main.public());
        let saved = key.to_secret_bytes();
        assert_eq!(saved.len(), 73);
        let read = SessionKey::from_secret_bytes(&saved).unwrap();
        assert_eq!(read, key);
        assert_eq!(read.name(), key.name());
        assert!(read.is_for(&main.public()));
    }

    #[test]
    fn saved_keys_are_read_strictly() {
        let main = MainKey::random();
        for saved in [
            DeviceKeys::random().to_secret_bytes(),
            main.to_secret_bytes(),
            SessionKey::random(&main.public()).to_secret_bytes(),
        ] {
            let mut longer = saved.to_vec();
            longer.push(0);
            let mut newer = saved.to_vec();
            newer[0] = 2;
            for bad in [&longer[..], &newer, &saved[..saved.len() - 1], &[]] {
                assert!(DeviceKeys::from_secret_bytes(bad).is_err());
                assert!(MainKey::from_secret_bytes(bad).is_err());
                assert!(SessionKey::from_secret_bytes(bad).is_err());
            }
        }
        for epoch in [0, MOST_EPOCHS + 1, u64::MAX] {
            let mut bad = main.to_secret_bytes();
            bad[1..9].copy_from_slice(&epoch.to_be_bytes());
            assert!(MainKey::from_secret_bytes(&bad).is_err(), "{epoch}");
        }
    }

    #[test]
    fn two_keys_are_never_the_same() {
        assert_ne!(SigningKey::random(), SigningKey::random());
        assert_ne!(LockKey::random(), LockKey::random());
        let main = MainKey::random();
        let public = main.public();
        assert_ne!(SessionKey::random(&public), SessionKey::random(&public));
        assert_ne!(main, main.next_after(0));
        assert_ne!(main.public().receiver, main.next_after(0).public().receiver);
    }

    #[test]
    fn a_public_key_has_a_text_form() {
        let id = DeviceKeys::random().id();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<DeviceId>(&json).unwrap(), id);
        assert_eq!(id.signer.to_string().len(), 52);
        for bad in ["", "abc", &id.signer.to_string().to_uppercase()] {
            assert!(Signer::try_from(bad.to_owned()).is_err());
            assert!(Receiver::try_from(bad.to_owned()).is_err());
        }
    }

    #[test]
    fn weak_public_keys_are_refused() {
        // The point with y = 1 fits to every signature that is made for it.
        let mut one = [0; 32];
        one[0] = 1;
        assert!(Signer::from_bytes(one).is_err());
        // The same point, written as p + 1.
        let mut second_form = [0xff; 32];
        second_form[0] = 0xee;
        second_form[31] = 0x7f;
        assert!(Signer::from_bytes(second_form).is_err());

        let mut order_8 = [0; 32];
        order_8.copy_from_slice(&[
            0xe0, 0xeb, 0x7a, 0x7c, 0x3b, 0x41, 0xb8, 0xae, 0x16, 0x56, 0xe3, 0xfa, 0xf1, 0x9f,
            0xc4, 0x6a, 0xda, 0x09, 0x8d, 0xeb, 0x9c, 0x32, 0xb1, 0xfd, 0x86, 0x62, 0x05, 0x16,
            0x5f, 0x49, 0xb8, 0x00,
        ]);
        for weak in [[0; 32], one, second_form, order_8] {
            assert!(Receiver::from_bytes(weak).is_err());
        }
        let mut high_bit = LockKey::random().receiver().to_bytes();
        high_bit[31] |= 0x80;
        assert!(Receiver::from_bytes(high_bit).is_err());
    }

    #[test]
    fn every_key_has_its_own_name() {
        let (one, two) = (MainKey::random().public(), MainKey::random().public());
        assert_eq!(one.epoch, two.epoch);
        assert_ne!(one.name(), two.name());
        assert_eq!(one.name(), one.name());
        let (first, second) = (SessionKey::random(&one), SessionKey::random(&one));
        assert_ne!(first.name(), second.name());
        assert_eq!(first.name().epoch(), 1);
        let bytes = first.name().to_bytes();
        let read = KeyName::read(&mut Reader::new(&bytes));
        assert_eq!(read, Ok(first.name()));
        // It is made from the secret, but does not show any part of it.
        let secret = first.to_secret_bytes();
        assert!(!secret.windows(4).any(|part| part == &bytes[8..12]));
    }

    /// Some points can be written in two ways, and are not weak. The second way
    /// would give one device two names.
    #[test]
    fn a_second_form_of_a_good_signer_is_refused() {
        let mut found = 0;
        // The prime is 2^255 - 19, so the second form of y is y + 2^255 - 19.
        for y in 2..19 {
            let mut second_form = [0xff; 32];
            second_form[0] = 0xed + y;
            second_form[31] = 0x7f;
            let key = ed25519_dalek::VerifyingKey::from_bytes(&second_form);
            if key.is_ok_and(|key| !key.is_weak()) {
                found += 1;
                assert_eq!(Signer::from_bytes(second_form), Err(NotAKey));
            }
        }
        assert!(found > 0);
    }
}
