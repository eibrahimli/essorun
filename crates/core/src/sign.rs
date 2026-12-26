//! Signatures with Ed25519: they prove who wrote something.
//!
//! What is signed (version 1 of each format is a part of its label):
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | length of the label |
//! | 1 to 255 | label, such as `essorun/command/1` |
//! | any | the content |
//!
//! The label is there so that a signature for one purpose never counts for
//! another one. A signature has 64 bytes and does not contain the content.

use std::fmt;

use ed25519_dalek::Signer as _;
use serde::{Deserialize, Serialize};

use crate::{
    Refused,
    bytes::{Writer, from_letters, to_letters},
    keys::{NotAKey, Signer, SigningKey},
};

/// The purpose of something that is signed or locked. It never changes, and
/// every purpose has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Label(&'static str);

impl Label {
    /// Use it for a `const`, so that a wrong length is noticed when building.
    pub const fn new(text: &'static str) -> Self {
        assert!(
            !text.is_empty() && text.len() <= 255,
            "a label has 1 to 255 bytes"
        );
        Self(text)
    }

    pub(crate) fn as_str(self) -> &'static str {
        self.0
    }

    /// The label with its length in front, and then the content.
    pub(crate) fn before(self, content: &[u8]) -> Writer {
        Writer::with_space(1 + self.0.len() + content.len())
            .short_text(self.0)
            .add(content)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Signature([u8; Self::LENGTH]);

impl Signature {
    pub const LENGTH: usize = 64;

    pub fn from_bytes(bytes: [u8; Self::LENGTH]) -> Self {
        Self(bytes)
    }

    pub fn to_bytes(&self) -> [u8; Self::LENGTH] {
        self.0
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signature({})", *to_letters(&self.0))
    }
}

impl From<Signature> for String {
    fn from(signature: Signature) -> Self {
        to_letters(&signature.0).to_string()
    }
}

impl TryFrom<String> for Signature {
    type Error = NotAKey;

    fn try_from(text: String) -> Result<Self, NotAKey> {
        from_letters(&text).map(|bytes| Self(*bytes)).ok_or(NotAKey)
    }
}

impl SigningKey {
    pub fn sign(&self, label: Label, content: &[u8]) -> Signature {
        let signed = label.before(content).finish();
        Signature(self.inner().sign(&signed).to_bytes())
    }
}

impl Signer {
    /// Uses the strict check: weak keys and second forms of a good signature
    /// are refused.
    pub fn check(
        &self,
        label: Label,
        content: &[u8],
        signature: &Signature,
    ) -> Result<(), Refused> {
        let signed = label.before(content).finish();
        let signature = ed25519_dalek::Signature::from_bytes(&signature.0);
        self.inner()
            .verify_strict(&signed, &signature)
            .map_err(|_| Refused::BadSignature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::with_a_changed_bit;

    const ONE: Label = Label::new("essorun/test-one/1");
    const TWO: Label = Label::new("essorun/test-two/1");
    const LOOSE: [u128; 4] = [
        0x01000000000000000000000000000000,
        0x00000000000000000000000000000000,
        0xc5c3b62c766fd8f741eeace2934bd1f4,
        0x7ac9aad4a8a01afcba2d89b10a1a7008,
    ];

    #[test]
    fn a_signature_counts_only_for_its_label_content_and_key() {
        let key = SigningKey::random();
        for content in [&b""[..], b"hello", &[7; 100_000]] {
            let signature = key.sign(ONE, content);
            let signer = key.signer();
            assert_eq!(signer.check(ONE, content, &signature), Ok(()));
            let refused = Err(Refused::BadSignature);
            assert_eq!(signer.check(TWO, content, &signature), refused);
            assert_eq!(signer.check(ONE, b"other", &signature), refused);
            let other = SigningKey::random().signer();
            assert_eq!(other.check(ONE, content, &signature), refused);
        }
    }

    #[test]
    fn the_end_of_a_label_cannot_move_into_the_content() {
        let (short, long) = (Label::new("essorun/a"), Label::new("essorun/ab"));
        let key = SigningKey::random();
        let signature = key.sign(long, b"c");
        assert!(key.signer().check(short, b"bc", &signature).is_err());
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let key = SigningKey::random();
        let good = key.sign(ONE, b"hello").to_bytes();
        for bad in with_a_changed_bit(&good) {
            let bad = Signature::from_bytes(bad.try_into().unwrap());
            assert!(key.signer().check(ONE, b"hello", &bad).is_err());
        }
    }

    /// The owner of a key can make a signature that the usual check accepts and
    /// the strict one refuses: with 0 for its first half (the point with y = 1),
    /// and hash times key for the second half. Computed with a second program,
    /// for the key 1, 1, 1, ... and the content "hello".
    #[test]
    fn a_signature_that_only_the_usual_check_accepts_is_refused() {
        use ed25519_dalek::Verifier as _;
        let key = SigningKey::from_secret_bytes(&[1; 32]);
        let bytes = LOOSE.map(|part| part.to_be_bytes()).concat();
        let loose = Signature::from_bytes(bytes.try_into().unwrap());
        let signed = ONE.before(b"hello").finish();
        let usual = ed25519_dalek::Signature::from_bytes(&loose.to_bytes());
        assert!(key.signer().inner().verify(&signed, &usual).is_ok());
        let refused = key.signer().check(ONE, b"hello", &loose);
        assert_eq!(refused, Err(Refused::BadSignature));
    }

    #[test]
    fn a_signature_has_a_text_form() {
        let signature = SigningKey::random().sign(ONE, b"hello");
        let json = serde_json::to_string(&signature).unwrap();
        assert_eq!(serde_json::from_str::<Signature>(&json).unwrap(), signature);
        assert!(serde_json::from_str::<Signature>("\"abc\"").is_err());
    }
}
