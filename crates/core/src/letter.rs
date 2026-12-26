//! A text that is signed by one device and then locked for another one.
//!
//! What is locked, after the label (see [`crate::lock`]):
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 32 | who signed it |
//! | 64 | the signature |
//! | the rest | the content |
//!
//! What is signed, after the label (see [`crate::sign`]): the public key of the
//! receiver (32) and the content. The receiver is a part of it, because
//! otherwise somebody who may open a letter could lock it again for somebody
//! else, and it would look as if it was written to them.

use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, Writer},
    keys::{LockKey, Receiver, Signer, SigningKey},
    sign::{Label, Signature},
};

pub(crate) fn lock(
    label: Label,
    from: &SigningKey,
    to: &Receiver,
    content: &[u8],
) -> Result<Vec<u8>, CannotLock> {
    let signature = from.sign(label, &signed(to, content));
    let letter = Writer::with_space(32 + Signature::LENGTH + content.len())
        .add(&from.signer().to_bytes())
        .add(&signature.to_bytes())
        .add(content)
        .finish();
    to.lock(label, &letter)
}

/// Opens a letter that must come from one of the `known` devices. Nothing of
/// the content is read before the signature was checked.
pub(crate) fn open(
    label: Label,
    key: &LockKey,
    known: &[Signer],
    locked: &[u8],
) -> Result<(Signer, Zeroizing<Vec<u8>>), Refused> {
    let letter = key.open(label, locked)?;
    let mut reader = Reader::new(&letter);
    let from = reader.array()?;
    let signature = Signature::from_bytes(reader.array()?);
    let content = reader.rest();
    // Compared as bytes, so that a strange key is just an unknown one.
    let from = known
        .iter()
        .find(|signer| signer.to_bytes() == from)
        .ok_or(Refused::UnknownDevice)?;
    from.check(label, &signed(&key.receiver(), content), &signature)?;
    Ok((*from, Zeroizing::new(content.to_vec())))
}

fn signed(to: &Receiver, content: &[u8]) -> Zeroizing<Vec<u8>> {
    Writer::with_space(32 + content.len())
        .add(&to.to_bytes())
        .add(content)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LABEL: Label = Label::new("essorun/test/1");

    #[test]
    fn a_letter_cannot_be_passed_on_to_somebody_else() {
        let from = SigningKey::random();
        let (first, second) = (LockKey::random(), LockKey::random());
        let locked = lock(LABEL, &from, &first.receiver(), b"hello").unwrap();
        let known = [from.signer()];
        let (signer, content) = open(LABEL, &first, &known, &locked).unwrap();
        assert_eq!((signer, content.as_slice()), (from.signer(), &b"hello"[..]));

        let letter = first.open(LABEL, &locked).unwrap();
        let passed_on = second.receiver().lock(LABEL, &letter).unwrap();
        let refused = open(LABEL, &second, &known, &passed_on);
        assert_eq!(refused, Err(Refused::BadSignature));
    }

    #[test]
    fn only_known_devices_count() {
        let (from, key) = (SigningKey::random(), LockKey::random());
        let locked = lock(LABEL, &from, &key.receiver(), b"hello").unwrap();
        for known in [&[][..], &[SigningKey::random().signer()]] {
            let refused = open(LABEL, &key, known, &locked);
            assert_eq!(refused, Err(Refused::UnknownDevice));
        }
    }
}
