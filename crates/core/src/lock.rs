//! Locking: what is locked can be read only with the right key, and a single
//! changed bit is noticed.
//!
//! **With a shared key** (XChaCha20-Poly1305), as a part of other formats:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 24 | random number, new each time (nonce) |
//! | as long as the text | the locked text |
//! | 16 | proof that nothing was changed (tag) |
//!
//! Both sides must also name the same place (associated data), which is not
//! sent. Everybody who has the key can lock something with it. For the content
//! of a session, that is not enough, so there is [`crate::entry`].
//!
//! **For a receiver** (a sealed box of `crypto_box`: X25519 and
//! XSalsa20-Poly1305):
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 32 | public key that is used only once |
//! | 16 | proof that nothing was changed (tag) |
//! | the rest, locked | length of the label (1), the label, the text |
//!
//! Everybody can lock something for a receiver, also the server. So a sealed
//! box never says who made it. Where that matters, the text is signed too.
//!
//! The size of the text can be seen in both.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, VERSION, Writer, random},
    keys::{LockKey, Receiver},
    sign::Label,
};

/// The largest text that can be locked in one piece: 16 MiB.
pub const MOST_BYTES: usize = 16 * 1024 * 1024;
/// Version, one-time key or random number, label and tag. A bit more than needed.
const MOST_EXTRA: usize = 512;

impl Receiver {
    /// Only the owner of the [`LockKey`] can open it, not even the one who
    /// locked it.
    pub fn lock(&self, label: Label, plain: &[u8]) -> Result<Vec<u8>, CannotLock> {
        check_size(plain)?;
        let inside = label.before(plain).finish();
        let sealed = crypto_box::PublicKey::from_bytes(self.to_bytes())
            .seal(&mut crypto_box::aead::OsRng, &inside)
            .map_err(|_| CannotLock::TooLarge)?;
        Ok(Writer::with_space(1 + sealed.len())
            .add(&[VERSION])
            .add(&sealed)
            .finish_public())
    }
}

impl LockKey {
    pub fn open(&self, label: Label, locked: &[u8]) -> Result<Zeroizing<Vec<u8>>, Refused> {
        let sealed = read_start(locked)?.rest();
        if sealed.len() < crypto_box::SEALBYTES {
            return Err(Refused::NotReadable);
        }
        let inside = self
            .with_inner(|key| key.unseal(sealed))
            .map(Zeroizing::new)
            .map_err(|_| Refused::CannotOpen)?;
        let mut reader = Reader::new(&inside);
        if reader.short_text()? != label.as_str() {
            return Err(Refused::CannotOpen);
        }
        Ok(Zeroizing::new(reader.rest().to_vec()))
    }
}

/// `place` is not sent, but both sides need the same one.
pub(crate) fn lock_shared(
    key: &[u8; 32],
    place: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, CannotLock> {
    check_size(plain)?;
    let nonce = *random::<24>();
    let payload = Payload {
        msg: plain,
        aad: place,
    };
    let text = XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from(nonce), payload)
        .map_err(|_| CannotLock::TooLarge)?;
    Ok(Writer::with_space(1 + nonce.len() + text.len())
        .add(&[VERSION])
        .add(&nonce)
        .add(&text)
        .finish_public())
}

pub(crate) fn open_shared(
    key: &[u8; 32],
    place: &[u8],
    locked: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Refused> {
    let mut reader = read_start(locked)?;
    let nonce = XNonce::from(reader.array::<24>()?);
    let payload = Payload {
        msg: reader.rest(),
        aad: place,
    };
    XChaCha20Poly1305::new(key.into())
        .decrypt(&nonce, payload)
        .map(Zeroizing::new)
        .map_err(|_| Refused::CannotOpen)
}

/// A key for one purpose, made from another secret (HKDF-SHA256, RFC 5869).
/// Keys with different labels say nothing about each other.
pub(crate) fn derive<const N: usize>(secret: &[u8], label: Label) -> Zeroizing<[u8; N]> {
    let mut key = Zeroizing::new([0; N]);
    Hkdf::<Sha256>::new(None, secret)
        .expand(label.as_str().as_bytes(), key.as_mut_slice())
        .expect("a short key is always possible");
    key
}

/// SHA-256 of a label, with its length in front, and the content.
pub(crate) fn hash(label: Label, content: &[u8]) -> [u8; 32] {
    Sha256::digest(label.before(content).finish().as_slice()).into()
}

fn check_size(plain: &[u8]) -> Result<(), CannotLock> {
    (plain.len() <= MOST_BYTES)
        .then_some(())
        .ok_or(CannotLock::TooLarge)
}

pub(crate) fn check_locked_size(locked: &[u8]) -> Result<(), Refused> {
    (locked.len() <= MOST_BYTES + MOST_EXTRA)
        .then_some(())
        .ok_or(Refused::NotReadable)
}

/// Checks the size and the version before anything else is done.
fn read_start(locked: &[u8]) -> Result<Reader<'_>, Refused> {
    check_locked_size(locked)?;
    let mut reader = Reader::new(locked);
    reader.version()?;
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::with_a_changed_bit;

    const LABEL: Label = Label::new("essorun/test/1");
    const OTHER: Label = Label::new("essorun/test/2");

    const KEY: &[u8; 32] = &[5; 32];

    #[test]
    fn a_locked_text_can_be_opened_again() {
        let lock = LockKey::random();
        for plain in [&b""[..], b"hello", &vec![7; 1024 * 1024]] {
            let locked = lock_shared(KEY, b"here", plain).unwrap();
            assert_eq!(locked.len(), plain.len() + 41);
            assert!(*open_shared(KEY, b"here", &locked).unwrap() == plain);
            let locked = lock.receiver().lock(LABEL, plain).unwrap();
            assert!(*lock.open(LABEL, &locked).unwrap() == plain);
        }
    }

    #[test]
    fn a_text_that_is_too_large_is_refused_on_both_sides() {
        let lock = LockKey::random();
        let large = vec![1; MOST_BYTES + 1];
        let refused = Err(CannotLock::TooLarge);
        assert_eq!(lock_shared(KEY, b"here", &large), refused);
        assert_eq!(lock.receiver().lock(LABEL, &large), refused);
        // Whatever can be locked is small enough to be opened.
        assert_eq!(check_size(&large[1..]), Ok(()));
        let large = vec![1; MOST_BYTES + MOST_EXTRA + 1];
        assert!(read_start(&large[1..]).is_ok());
        let refused = open_shared(KEY, b"here", &large);
        assert_eq!(refused, Err(Refused::NotReadable));
        assert_eq!(lock.open(LABEL, &large), Err(Refused::NotReadable));
    }

    #[test]
    fn the_same_text_never_looks_the_same() {
        let one = lock_shared(KEY, b"here", b"a");
        assert_ne!(one, lock_shared(KEY, b"here", b"a"));
        let receiver = LockKey::random().receiver();
        assert_ne!(receiver.lock(LABEL, b"a"), receiver.lock(LABEL, b"a"));
    }

    #[test]
    fn a_locked_text_opens_only_at_its_place_and_with_its_key() {
        let locked = lock_shared(KEY, b"here", b"hello").unwrap();
        let refused = Err(Refused::CannotOpen);
        assert_eq!(open_shared(KEY, b"there", &locked), refused);
        assert_eq!(open_shared(&[6; 32], b"here", &locked), refused);
    }

    #[test]
    fn a_sealed_text_opens_only_with_its_label_and_key() {
        let lock = LockKey::random();
        let locked = lock.receiver().lock(LABEL, b"hello").unwrap();
        assert_eq!(lock.open(OTHER, &locked), Err(Refused::CannotOpen));
        let other = LockKey::random();
        assert_eq!(other.open(LABEL, &locked), Err(Refused::CannotOpen));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        for bad in with_a_changed_bit(&lock_shared(KEY, b"here", b"hello").unwrap()) {
            assert!(open_shared(KEY, b"here", &bad).is_err());
        }
        let lock = LockKey::random();
        for bad in with_a_changed_bit(&lock.receiver().lock(LABEL, b"hello").unwrap()) {
            assert!(lock.open(LABEL, &bad).is_err());
        }
    }

    #[test]
    fn keys_for_different_purposes_are_different() {
        let secret = [5; 32];
        assert_eq!(derive::<32>(&secret, LABEL), derive(&secret, LABEL));
        assert_ne!(derive::<32>(&secret, LABEL), derive(&secret, OTHER));
        assert_ne!(derive::<32>(&secret, LABEL), derive(&[6; 32], LABEL));
    }
}
