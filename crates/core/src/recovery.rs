//! The recovery key: 24 words that bring back everything that was written.
//!
//! The words are 32 random bytes in the usual form of BIP-39 (English, with 8
//! bits to notice a mistake). Nobody can guess them, so they need no slow
//! password function. Two things come from them, with HKDF-SHA256:
//!
//! - the key of the backup (label `essorun/backup/1`),
//! - a signing key (label `essorun/recovery-signer/1`), to prove to the server
//!   that somebody has the words. What it may do is in [`crate::members`].
//!
//! # What is kept on the server
//!
//! All of it is locked with XChaCha20-Poly1305, and begins in the same way:
//!
//! | Bytes | Field |
//! | --- | --- |
//! | 1 | version, now 1 |
//! | 16, twice for an older key | the name of the main key, see [`KeyName`] |
//! | 1 + 24 | version of the lock, and a random number, new each time |
//! | the rest | locked, with 16 bytes at the end that prove nothing was changed |
//!
//! The place of the locked text is the label with its length in front, and the
//! names. The names can be read, so everybody finds the right one.
//!
//! | What | Key from | Label | Locked |
//! | --- | --- | --- | --- |
//! | backup, 98 bytes | the words | `essorun/backup/1` | the main key: epoch (8), secret (32) |
//! | copy of the list | the main key | `essorun/list-copy/1` | the list as it is saved, with its version, see [`crate::devices`] |
//! | older main key, 114 bytes | the newer main key | `essorun/older-main/1` | the older main key |
//!
//! So the words open the newest main key, the main key opens the list and the
//! one before it, and so on. The other direction is impossible: an old main key
//! never opens a newer one. The list is needed to check who wrote an entry.
//!
//! # New words, and a new main key
//!
//! - **New words always come with a new main key.** Otherwise somebody who saw
//!   the old words could still open what comes later, with an old backup. The
//!   list knows which words belong to it, so [`DeviceList::backup`] refuses all
//!   others, and only [`DeviceList::with_new_words`] changes them.
//! - After a new main key, the words need a new backup, and no device keeps
//!   them. So the user types them again, or gets new ones. Until then, they open
//!   only what is older. [`backup_name`] tells which main key a backup has.
//!
//! # Somebody who finds the words
//!
//! With the words, the private network and the server, somebody can read all
//! sessions, also new ones, until the user takes new words. They cannot give
//! orders to a machine, and cannot remove anybody. They can add one device to
//! the list of the server, and all other devices see that. When the server helps
//! them, or when they have a copy of its database, nobody sees it.

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    bytes::{Reader, VERSION, Writer, random},
    devices::DeviceList,
    keys::{KeyName, MainKey, Signer, SigningKey, secret},
    lock::{derive, lock_shared, open_shared},
    sign::Label,
};

const BACKUP: Label = Label::new("essorun/backup/1");
const COPY: Label = Label::new("essorun/list-copy/1");
const OLDER: Label = Label::new("essorun/older-main/1");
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
    pub fn copy_for_recovery(&self) -> Result<Vec<u8>, CannotLock> {
        let main = self.main_key()?;
        let secret = main.lock().to_secret_bytes();
        let names = [main.public().name()];
        lock_named(COPY, secret.as_slice(), &names, &self.to_secret_bytes())
    }

    /// The list as it was when the copy was made. The server may keep an older
    /// one, so somebody can be missing in it. It is good for reading the history,
    /// and is not a list that counts now: see [`DeviceList::start_again`].
    pub fn recover(main: &MainKey, copy: &[u8]) -> Result<Self, Refused> {
        let secret = main.lock().to_secret_bytes();
        let plain = open_named(COPY, secret.as_slice(), &[main.public().name()], copy)?;
        let list = Self::from_secret_bytes(&plain)?;
        (list.main_key() == Ok(main))
            .then_some(list)
            .ok_or(Refused::OtherKey)
    }
}

impl MainKey {
    /// With the words of the user and the backup from the server.
    pub fn restore(words: &RecoveryKey, backup: &[u8]) -> Result<Self, Refused> {
        let name = backup_name(backup)?;
        let plain = open_named(BACKUP, words.0.as_slice(), &[name], backup)?;
        read_main(&plain, name)
    }

    /// Locks an older main key with this one. A part of each
    /// [`Change`](crate::members::Change) with a new main key.
    pub(crate) fn lock_older(&self, older: &MainKey) -> Result<Vec<u8>, CannotLock> {
        let names = [self.public().name(), older.public().name()];
        if names[0].epoch() <= names[1].epoch() {
            return Err(CannotLock::OtherKey);
        }
        let plain = older.write(Writer::with_space(Self::LENGTH)).finish();
        lock_named(
            OLDER,
            self.lock().to_secret_bytes().as_slice(),
            &names,
            &plain,
        )
    }

    /// One step back. Do it again with the result, until the name fits.
    pub fn open_older(&self, locked: &[u8]) -> Result<MainKey, Refused> {
        let (newer, older) = older_names(locked)?;
        if newer != self.public().name() || newer.epoch() <= older.epoch() {
            return Err(Refused::OtherKey);
        }
        let secret = self.lock().to_secret_bytes();
        let plain = open_named(OLDER, secret.as_slice(), &[newer, older], locked)?;
        read_main(&plain, older)
    }
}

/// Which main key is in this backup? When it is not the present one, the user
/// must type the words again.
pub fn backup_name(backup: &[u8]) -> Result<KeyName, Refused> {
    read_names(backup).map(|[name]| name)
}

/// The newer main key, which opens this, and the older one inside.
pub fn older_names(locked: &[u8]) -> Result<(KeyName, KeyName), Refused> {
    read_names(locked).map(|[newer, older]| (newer, older))
}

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
    use crate::{
        devices::Kind,
        testing::{known, with_a_changed_bit},
    };

    fn list(words: &RecoveryKey) -> DeviceList {
        DeviceList::first(known("mac").1, words)
    }

    #[test]
    fn the_words_open_the_backup() {
        let words = RecoveryKey::random();
        let list = list(&words);
        let backup = list.backup(&words).unwrap();
        assert_eq!(backup.len(), 98);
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
        let old = list(&words);
        let new = old.with_new_main(&old.members().unwrap()).unwrap();
        for bad in with_a_changed_bit(&old.backup(&words).unwrap()) {
            assert!(MainKey::restore(&words, &bad).is_err());
        }
        let (newer, main) = (new.main_key().unwrap(), old.main_key().unwrap());
        for bad in with_a_changed_bit(&newer.lock_older(main).unwrap()) {
            assert!(newer.open_older(&bad).is_err());
        }
        for bad in with_a_changed_bit(&old.copy_for_recovery().unwrap()) {
            assert!(DeviceList::recover(main, &bad).is_err());
        }
    }

    /// Somebody saw the old words, and the server kept the old backup.
    #[test]
    fn new_words_come_with_a_new_main_key() {
        let (old_words, new_words) = (RecoveryKey::random(), RecoveryKey::random());
        let old = list(&old_words);
        let old_backup = old.backup(&old_words).unwrap();
        // The wrong way does not exist: other words for the same main key.
        assert_eq!(old.backup(&new_words), Err(CannotLock::OtherWords));
        let new = old
            .with_new_words(&new_words, &old.members().unwrap())
            .unwrap();
        assert_ne!(new.main(), old.main());
        assert_eq!(new.backup(&old_words), Err(CannotLock::OtherWords));

        let backup = new.backup(&new_words).unwrap();
        let read = MainKey::restore(&new_words, &backup).unwrap();
        assert_eq!(Ok(&read), new.main_key());
        let refused = MainKey::restore(&old_words, &backup);
        assert_eq!(refused, Err(Refused::CannotOpen));
        let thief = MainKey::restore(&old_words, &old_backup).unwrap();
        assert_eq!(Ok(&thief), old.main_key());
        // The step from the old main key to the new one is impossible.
        let link = read.lock_older(&thief).unwrap();
        assert_eq!(thief.open_older(&link), Err(Refused::OtherKey));
        assert_eq!(read.open_older(&link), Ok(thief));
    }

    /// The user has only the 24 words. The new phone must know the signer of
    /// each machine, or it cannot check any entry of the history.
    #[test]
    fn the_words_also_bring_back_the_list() {
        let words = RecoveryKey::random();
        let mac = list(&words);
        let (_, vps) = known("vps");
        let list = mac
            .with(Kind::Machine, vps.clone(), &mac.members().unwrap())
            .unwrap();
        let (backup, copy) = (
            list.backup(&words).unwrap(),
            list.copy_for_recovery().unwrap(),
        );
        let main = MainKey::restore(&words, &backup).unwrap();
        let read = DeviceList::recover(&main, &copy).unwrap();
        assert_eq!(read, list);
        assert_eq!(read.signer_of(&vps.id), Some(vps.device.signer));

        // A copy for another main key does not open, whatever its name says.
        let next = list.with_new_main(&list.members().unwrap()).unwrap();
        let newer = next.main_key().unwrap();
        assert_eq!(DeviceList::recover(newer, &copy), Err(Refused::OtherKey));
        let mut renamed = copy.clone();
        renamed[1..17].copy_from_slice(&next.main().name().to_bytes());
        let refused = DeviceList::recover(newer, &renamed);
        assert_eq!(refused, Err(Refused::CannotOpen));
        // A copy with another main key inside, made by a bad program.
        let secret = main.lock().to_secret_bytes();
        let names = [main.public().name()];
        let lie = lock_named(COPY, secret.as_slice(), &names, &next.to_secret_bytes());
        let refused = DeviceList::recover(&main, &lie.unwrap());
        assert_eq!(refused, Err(Refused::OtherKey));
    }

    #[test]
    fn the_newest_main_key_opens_all_older_ones() {
        let first = MainKey::random();
        let second = first.next_after(0);
        // One main key was lost on the way, so an epoch is missing.
        let fourth = second.next_after(3);
        let (one, two) = (
            second.lock_older(&first).unwrap(),
            fourth.lock_older(&second).unwrap(),
        );
        assert_eq!(one.len(), 114);
        let names = (fourth.public().name(), second.public().name());
        assert_eq!(older_names(&two), Ok(names));
        let read = fourth.open_older(&two).unwrap();
        assert_eq!(read, second);
        assert_eq!(read.open_older(&one).as_ref(), Ok(&first));
        assert_eq!(second.open_older(&two), Err(Refused::OtherKey));
        assert_eq!(fourth.open_older(&one), Err(Refused::OtherKey));
        // Never forward, and never to a key with the same epoch.
        assert_eq!(first.lock_older(&second), Err(CannotLock::OtherKey));
        let same_epoch = MainKey::random();
        assert_eq!(first.lock_older(&same_epoch), Err(CannotLock::OtherKey));
    }

    /// Made by a bad program that has the newer main key.
    #[test]
    fn an_older_main_key_with_a_higher_epoch_is_refused() {
        let main = MainKey::random();
        let secret = main.lock().to_secret_bytes();
        for other in [MainKey::random(), main.next_after(0)] {
            let names = [main.public().name(), other.public().name()];
            let plain = other.write(Writer::with_space(MainKey::LENGTH)).finish();
            let lie = lock_named(OLDER, secret.as_slice(), &names, &plain).unwrap();
            assert_eq!(main.open_older(&lie), Err(Refused::OtherKey));
        }
        // The name says something else than what is inside.
        let newer = main.next_after(0);
        let names = [newer.public().name(), main.public().name()];
        let other = MainKey::random();
        let plain = other.write(Writer::with_space(MainKey::LENGTH)).finish();
        let secret = newer.lock().to_secret_bytes();
        let lie = lock_named(OLDER, secret.as_slice(), &names, &plain).unwrap();
        assert_eq!(newer.open_older(&lie), Err(Refused::OtherKey));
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
