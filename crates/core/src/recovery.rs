//! The 24 words: a device that is always off.
//!
//! The words are 32 random bytes, written with the English list of BIP-39. From
//! them come two keys, with HKDF-SHA256:
//!
//! - a signing key (label `essorun/recovery-signer/1`). It signs a link when
//!   the words are new, and lets somebody in who has the words.
//! - a lock key (label `essorun/recovery-lock/1`). Every link has a letter with
//!   the main key for it, like the letter for a device.
//!
//! So the words open everything at any time, and nobody has to type them after
//! a change. When the user takes new words, the old ones open nothing that is
//! written later.
//!
//! How to use them: the device gets the bytes of the
//! [`ServerState`](crate::members::ServerState) from the server, and opens them
//! itself. The words never leave the device.

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::{
    bytes::random,
    devices::DeviceList,
    keys::{DeviceId, LockKey, SigningKey, secret},
    lock::derive,
    sign::Label,
};

const SIGNER: Label = Label::new("essorun/recovery-signer/1");
const LOCK: Label = Label::new("essorun/recovery-lock/1");
const WORDS: usize = 24;
/// 24 words have at most 215 letters and spaces. More is no typing mistake.
const MOST_TEXT: usize = 2000;

/// Only the user has it, on paper or in a password manager.
pub struct RecoveryKey(Zeroizing<[u8; 32]>);

secret!(RecoveryKey);

/// Why these are not the 24 words. A wrong word is never repeated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WrongWords {
    #[error("there are {0} words, but 24 are needed")]
    Count(usize),
    #[error("word {0} is not in the list. Check how it is written")]
    Unknown(usize),
    #[error("these words do not belong together. Check each word and the order")]
    DoNotFit,
}

impl RecoveryKey {
    pub fn random() -> Self {
        Self(random())
    }

    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self(Zeroizing::new(*bytes))
    }

    pub fn to_secret_bytes(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    /// The 24 words with one space between them, to show them to the user once.
    pub fn to_secret_words(&self) -> Zeroizing<String> {
        let words = Mnemonic::from_entropy_in(Language::English, self.0.as_slice())
            .expect("32 bytes are always 24 words");
        let mut text = Zeroizing::new(String::with_capacity(WORDS * 9));
        for word in words.words() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
        }
        text
    }

    /// Reads the words in any letter case, with any spaces between them.
    pub fn from_words(text: &str) -> Result<Self, WrongWords> {
        let count = text.split_whitespace().take(WORDS + 1).count();
        if count != WORDS {
            return Err(WrongWords::Count(text.split_whitespace().count()));
        }
        if text.len() > MOST_TEXT {
            return Err(WrongWords::DoNotFit);
        }
        let mut normal = Zeroizing::new(String::with_capacity(text.len()));
        for word in text.split_whitespace() {
            if !normal.is_empty() {
                normal.push(' ');
            }
            normal.push_str(word);
        }
        normal.make_ascii_lowercase();
        let words =
            Mnemonic::parse_in_normalized(Language::English, &normal).map_err(|problem| {
                match problem {
                    bip39::Error::UnknownWord(place) => WrongWords::Unknown(place + 1),
                    _ => WrongWords::DoNotFit,
                }
            })?;
        let (bytes, _) = words.to_entropy_array();
        let bytes = Zeroizing::new(bytes);
        let mut key = random::<32>();
        key.copy_from_slice(&bytes[..32]);
        Ok(Self(key))
    }

    /// Signs links with new words, and lets somebody in. No machine takes orders
    /// from it.
    pub fn signing(&self) -> SigningKey {
        SigningKey::from_secret_bytes(&derive(self.0.as_slice(), SIGNER))
    }

    pub(crate) fn lock_key(&self) -> LockKey {
        LockKey::from_secret_bytes(&derive(self.0.as_slice(), LOCK))
    }

    /// The public halves. They are in the chain, and say nothing about the words.
    pub fn public(&self) -> DeviceId {
        DeviceId {
            signer: self.signing().signer(),
            receiver: self.lock_key().receiver(),
        }
    }
}

/// What the 24 words opened. It reads every session, and a new chain can start
/// from it ([`DeviceList::start_again`]). It changes nothing in the old chain,
/// because whoever typed the words is no member there.
#[derive(Debug, PartialEq, Eq)]
pub struct OldList {
    pub list: DeviceList,
    /// `false` when a device in the wrong hands spoiled the copy. Then the names
    /// and the older main keys are missing. They come back with the next change
    /// of another device.
    pub complete: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_words_are_refused_and_never_repeated() {
        // "abandon" 23 times and "art" are the words for 32 zeros.
        let good = format!("{}art", "abandon ".repeat(23));
        assert!(RecoveryKey::from_words(&good).is_ok());
        let check = |words: &str| RecoveryKey::from_words(words).unwrap_err();

        assert_eq!(check(good.trim_end_matches(" art")), WrongWords::Count(23));
        assert_eq!(check(&format!("{good} art")), WrongWords::Count(25));
        assert_eq!(check(""), WrongWords::Count(0));
        assert_eq!(check(&"a ".repeat(100_000)), WrongWords::Count(100_000));

        let unknown = good.replacen("abandon", "secretword", 3);
        assert_eq!(check(&unknown), WrongWords::Unknown(1));
        assert!(!check(&unknown).to_string().contains("secretword"));
        let last = good.replace("art", "arty");
        assert_eq!(check(&last), WrongWords::Unknown(24));

        let changed_places = format!("art {}", "abandon ".repeat(23));
        assert_eq!(check(&changed_places), WrongWords::DoNotFit);
        assert_eq!(check(&"abandon ".repeat(24)), WrongWords::DoNotFit);
        let long = good.replace("art", &"art".repeat(1000));
        assert_eq!(check(&long), WrongWords::DoNotFit);
    }

    #[test]
    fn the_keys_of_the_words_are_always_the_same_and_no_other_key() {
        let words = RecoveryKey::random();
        let again = RecoveryKey::from_words(&words.to_secret_words()).unwrap();
        assert_eq!(again.public(), words.public());
        assert_ne!(words.public(), RecoveryKey::random().public());
        let raw = words.to_secret_bytes();
        assert_ne!(
            words.public().signer,
            SigningKey::from_secret_bytes(&raw).signer()
        );
        assert_ne!(
            words.public().receiver,
            LockKey::from_secret_bytes(&raw).receiver()
        );
        assert_ne!(
            words.signing().to_secret_bytes(),
            words.lock_key().to_secret_bytes()
        );
    }

    /// Two changed places would open something else. The checksum has only 8
    /// bits, so a few get through, but they are never the same words.
    #[test]
    fn two_changed_places_are_never_the_same_words() {
        let words = RecoveryKey::random();
        let text = words.to_secret_words();
        let good = text.split(' ').collect::<Vec<_>>();
        for first in 0..WORDS {
            for second in first + 1..WORDS {
                let mut changed = good.clone();
                changed.swap(first, second);
                if changed != good {
                    let read = RecoveryKey::from_words(&changed.join(" "));
                    assert!(read.is_err() || read.is_ok_and(|read| read != words));
                }
            }
        }
    }
}
