//! Recovery words open a backup and the matching copy of the device list.
//! Keep the pair together, including while the live main key is newer.
//! A recovered list can read history and start a chain after a local reset.

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, VERSION, Writer, random},
    devices::{DeviceList, Known},
    id::Id,
    keys::{KeyName, MainKey, Signer, SigningKey, secret},
    lock::{derive, lock_shared, open_shared},
    members::{CheckedMembers, Members, ServerView, part_name},
    sign::Label,
};

const BACKUP: Label = Label::new("essorun/backup/1");
const COPY: Label = Label::new("essorun/list-copy/1");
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
}

impl DeviceList {
    /// The main key for the server, locked with the words. Only the words that
    /// belong to this list are accepted.
    pub fn backup(&self, words: &RecoveryKey) -> Result<Vec<u8>, CannotLock> {
        if self.recovery() != Some(words.signer()) {
            return Err(CannotLock::OtherWords);
        }
        let main = self.main_key()?;
        let plain = main.write(Writer::with_space(MainKey::LENGTH)).finish();
        lock_named(BACKUP, words.0.as_slice(), &[main.public().name()], &plain)
    }

    /// The list for the server, locked with the main key. A device that comes
    /// back with the words needs it to check the history.
    pub(crate) fn copy_for_recovery(&self) -> Result<Vec<u8>, CannotLock> {
        let main = self.main_key()?;
        let secret = main.lock().to_secret_bytes();
        let names = [main.public().name()];
        lock_named(COPY, secret.as_slice(), &names, &self.content())
    }
}

/// The two objects that the server stores for recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryPair {
    main: KeyName,
    backup: Vec<u8>,
    copy: Vec<u8>,
    head: Members,
}

impl RecoveryPair {
    pub(crate) fn new(backup: Vec<u8>, copy: Vec<u8>, head: Members) -> Result<Self, Refused> {
        let main = backup_name(&backup)?;
        if main != head.main() || copy_name(&copy)? != main || part_name(&copy) != head.copy {
            return Err(Refused::OtherKey);
        }
        Ok(Self {
            main,
            backup,
            copy,
            head,
        })
    }

    pub fn from_bytes(backup: Vec<u8>, copy: Vec<u8>, signed: &[u8]) -> Result<Self, Refused> {
        Self::new(backup, copy, Members::read(signed)?)
    }

    pub fn parts(&self) -> (&[u8], &[u8], &[u8]) {
        (&self.backup, &self.copy, self.head.to_bytes())
    }

    pub fn main(&self) -> KeyName {
        self.main
    }

    pub(crate) fn refresh_copy(&mut self, copy: &[u8], head: &Members) -> Result<(), Refused> {
        if copy_name(copy)? != head.main() {
            return Err(Refused::OtherKey);
        }
        if self.main == head.main() {
            self.copy = copy.to_vec();
            self.head.clone_from(head);
        }
        Ok(())
    }

    pub fn restore(&self, words: &RecoveryKey) -> Result<OldList, Refused> {
        let main = MainKey::restore(words, &self.backup)?;
        let secret = main.lock().to_secret_bytes();
        let plain = open_named(COPY, secret.as_slice(), &[self.main], &self.copy)?;
        let mut list = DeviceList::read_content(&plain)?;
        if list.main_key() != Ok(&main) || list.recovery() != Some(words.signer()) {
            return Err(Refused::OtherKey);
        }
        list.bind_recovered(self.head.clone())?;
        Ok(OldList(list))
    }
}

/// History recovered with the words. It cannot authorize commands or changes.
#[derive(Debug, PartialEq, Eq)]
pub struct OldList(DeviceList);

impl OldList {
    /// Check the chain from the backup to ask for read-only access.
    pub fn check_members(&self, view: ServerView<'_>) -> Result<CheckedMembers, Refused> {
        self.0.check_members(view)
    }

    pub fn main_for(&self, name: KeyName) -> Option<&MainKey> {
        self.0.main_for(name)
    }

    pub fn history_signers<'a>(&'a self, machine: &'a Id) -> impl Iterator<Item = Signer> + 'a {
        self.0.history_signers(machine)
    }

    pub fn history_gap(&self) -> bool {
        self.0.history_gap()
    }

    /// Resetting the server with this new chain needs local user approval.
    pub fn start_again(&self, this: Known, words: &RecoveryKey) -> Result<DeviceList, CannotLock> {
        self.0.start_again(this, words)
    }
}

impl MainKey {
    /// With the words of the user and the backup from the server.
    pub fn restore(words: &RecoveryKey, backup: &[u8]) -> Result<Self, Refused> {
        let name = backup_name(backup)?;
        let plain = open_named(BACKUP, words.0.as_slice(), &[name], backup)?;
        read_main(&plain, name)
    }
}

pub fn backup_name(backup: &[u8]) -> Result<KeyName, Refused> {
    read_names(backup).map(|[name]| name)
}

/// The newer main key, which opens this, and the older one inside.
pub(crate) fn copy_name(copy: &[u8]) -> Result<KeyName, Refused> {
    read_names(copy).map(|[name]| name)
}

fn read_names<const N: usize>(locked: &[u8]) -> Result<[KeyName; N], Refused> {
    let mut reader = Reader::new(locked);
    reader.version()?;
    let mut names = Vec::with_capacity(N);
    for _ in 0..N {
        names.push(KeyName::read(&mut reader)?);
    }
    names.try_into().map_err(|_| Refused::NotReadable)
}

/// The main key inside must be the one that the name says.
fn read_main(plain: &[u8], name: KeyName) -> Result<MainKey, Refused> {
    let mut reader = Reader::new(plain);
    let main = MainKey::read(&mut reader)?;
    reader.end()?;
    (main.public().name() == name)
        .then_some(main)
        .ok_or(Refused::OtherKey)
}

fn write_names(names: &[KeyName]) -> Vec<u8> {
    names.iter().flat_map(KeyName::to_bytes).collect()
}

fn lock_named(
    label: Label,
    secret: &[u8],
    names: &[KeyName],
    plain: &[u8],
) -> Result<Vec<u8>, CannotLock> {
    let names = write_names(names);
    let place = label.before(&names).finish_public();
    let locked = lock_shared(&derive(secret, label), &place, plain)?;
    Ok(Writer::with_space(1 + names.len() + locked.len())
        .add(&[VERSION])
        .add(&names)
        .add(&locked)
        .finish_public())
}

fn open_named(
    label: Label,
    secret: &[u8],
    names: &[KeyName],
    bytes: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Refused> {
    let names = write_names(names);
    let mut reader = Reader::new(bytes);
    reader.version()?;
    if reader.slice(names.len())? != names {
        return Err(Refused::OtherKey);
    }
    let place = label.before(&names).finish_public();
    open_shared(&derive(secret, label), &place, reader.rest())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{known, with_a_changed_bit};

    fn list(words: &RecoveryKey) -> DeviceList {
        DeviceList::first(known("mac").1, words)
    }

    #[test]
    fn the_words_open_the_backup() {
        let words = RecoveryKey::random();
        let list = list(&words);
        let backup = list.backup(&words).unwrap();
        assert_eq!(backup.len(), 106);
        assert_eq!(backup_name(&backup), Ok(list.main().name()));
        let shown = words.to_secret_words();
        assert_eq!(shown.split(' ').count(), 24);
        let typed = format!("  {}\n", shown.to_uppercase().replace(' ', " \t "));
        for text in [shown.as_str(), &typed] {
            let words = RecoveryKey::from_words(text).unwrap();
            let main = MainKey::restore(&words, &backup).unwrap();
            assert_eq!(Ok(&main), list.main_key());
        }
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let words = RecoveryKey::random();
        let (keys, known) = known("mac");
        let mut old = DeviceList::first(known, &words);
        let change = crate::members::Change::start(&mut old, &keys.signing, &words).unwrap();
        let state = crate::members::ServerState::start(&change.to_bytes()).unwrap();
        let (backup, copy, head) = state.recovery().unwrap().parts();
        for bad in with_a_changed_bit(backup) {
            assert!(MainKey::restore(&words, &bad).is_err());
        }
        for bad in with_a_changed_bit(copy) {
            let pair = RecoveryPair::from_bytes(backup.to_vec(), bad, head);
            assert!(pair.and_then(|pair| pair.restore(&words)).is_err());
        }
    }

    #[test]
    fn the_signer_of_the_words_is_always_the_same_and_no_other_key() {
        let words = RecoveryKey::random();
        let typed = RecoveryKey::from_words(&words.to_secret_words()).unwrap();
        assert_eq!(typed.signer(), words.signer());
        assert_ne!(RecoveryKey::random().signer(), words.signer());
        let secret = words.signing().to_secret_bytes();
        assert_ne!(*secret, *words.to_secret_bytes());
        assert_ne!(*secret, *derive::<32>(words.0.as_slice(), BACKUP));
    }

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

    /// 8 bits notice 255 of 256 mistakes. The backup notices the rest.
    #[test]
    fn two_changed_places_never_open_the_backup() {
        let words = RecoveryKey::random();
        let backup = list(&words).backup(&words).unwrap();
        let shown = words.to_secret_words();
        let shown = shown.split(' ').collect::<Vec<_>>();
        for first in 0..shown.len() {
            for second in 0..first {
                let mut changed = shown.clone();
                changed.swap(first, second);
                if changed == shown {
                    continue;
                }
                if let Ok(words) = RecoveryKey::from_words(&changed.join(" ")) {
                    assert!(MainKey::restore(&words, &backup).is_err());
                }
            }
        }
    }
}
