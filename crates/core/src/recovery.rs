//! The 24 words derive a signing key and a receiver key.
//! The server holds a main-key letter for that receiver at each head.

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::random,
    devices::{DeviceList, Known},
    keys::{DeviceId, KeyName, LockKey, MainKey, Signer, SigningKey, secret},
    lock::derive,
    members::{Change, CheckedMembers, ServerView},
    sign::Label,
};

const SIGNER: Label = Label::new("essorun/recovery-signer/1");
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

    /// Proves to the server that somebody has the words. No machine accepts it.
    pub fn signing(&self) -> SigningKey {
        SigningKey::from_secret_bytes(&derive(self.0.as_slice(), SIGNER))
    }

    /// The public half. It is in the list, and says nothing about the words.
    pub fn signer(&self) -> Signer {
        self.signing().signer()
    }

    pub(crate) fn lock_key(&self) -> LockKey {
        LockKey::from_secret_bytes(&derive(self.0.as_slice(), Label::new("essorun/recovery-lock/2")))
    }

    pub fn public(&self) -> DeviceId {
        DeviceId { signer: self.signer(), receiver: self.lock_key().receiver() }
    }
}

/// A recovered list can read history and start a chain after local approval.
#[derive(Debug, PartialEq, Eq)]
pub struct OldList(pub(crate) DeviceList);

impl OldList {
    pub fn check_members(&self, view: ServerView<'_>) -> Result<CheckedMembers, Refused> {
        self.0.check_members(view)
    }

    pub fn main_for(&self, name: KeyName) -> Option<&MainKey> {
        self.0.main_for(name)
    }

    pub fn session_keys(&self, machine: &crate::id::Id, session: &crate::id::Id, envelopes: &[crate::envelope::SessionEnvelope]) -> Result<crate::envelope::SessionKeys, Refused> {
        crate::envelope::SessionKeys::new(&self.0, machine, session, envelopes)
    }

    pub fn start_again(&self, this: Known, by: &SigningKey, words: &RecoveryKey) -> Result<Change, CannotLock> {
        self.0.start_again(this, by, words)
    }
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

}
