//! What somebody with a changed program can do: take the formats apart, write
//! anything into them, and sign with the own key.
//!
//! This uses nothing of the crate but its keys and labels.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use essorun_core::{
    devices::DeviceList,
    keys::{DeviceId, LockKey, Receiver, SigningKey},
    members::Change,
    recovery::RecoveryKey,
    sign::Label,
};
use sha2::{Digest, Sha256};

pub const LETTER: Label = Label::new("essorun/main-letter/1");
const LINK: Label = Label::new("essorun/members/1");
const NEW_WORDS: Label = Label::new("essorun/new-words/1");

pub struct Cut<'a>(pub &'a [u8]);

impl<'a> Cut<'a> {
    pub fn slice(&mut self, length: usize) -> &'a [u8] {
        let (first, rest) = self.0.split_at(length);
        self.0 = rest;
        first
    }

    pub fn array<const N: usize>(&mut self) -> [u8; N] {
        self.slice(N).try_into().unwrap()
    }

    pub fn number(&mut self, length: usize) -> usize {
        let bytes = self.slice(length).iter();
        bytes.fold(0, |number, byte| number << 8 | usize::from(*byte))
    }

    pub fn part(&mut self) -> &'a [u8] {
        let length = self.number(4);
        self.slice(length)
    }

    pub fn end(self) {
        assert!(self.0.is_empty(), "{} bytes too many", self.0.len());
    }
}

pub fn part(part: &[u8]) -> Vec<u8> {
    [&(part.len() as u32).to_be_bytes()[..], part].concat()
}

/// SHA-256 of a label with its length in front, and the content.
pub fn hash(label: &str, content: &[u8]) -> [u8; 32] {
    Sha256::digest([&[label.len() as u8], label.as_bytes(), content].concat()).into()
}

pub fn derive(secret: &[u8], label: &str) -> [u8; 32] {
    let mut key = [0; 32];
    let hkdf = hkdf::Hkdf::<Sha256>::new(None, secret);
    hkdf.expand(label.as_bytes(), &mut key).unwrap();
    key
}

pub fn lock_shared(key: &[u8; 32], place: &str, plain: &[u8]) -> Vec<u8> {
    let payload = Payload {
        msg: plain,
        aad: place.as_bytes(),
    };
    let locked = XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from([5; 24]), payload)
        .unwrap();
    [&[1][..], &[5; 24], &locked].concat()
}

pub fn open_shared(key: &[u8; 32], place: &str, locked: &[u8]) -> Vec<u8> {
    let nonce: [u8; 24] = locked[1..25].try_into().unwrap();
    let payload = Payload {
        msg: &locked[25..],
        aad: place.as_bytes(),
    };
    XChaCha20Poly1305::new(key.into())
        .decrypt(&XNonce::from(nonce), payload)
        .unwrap()
}

pub const MACHINE: u8 = 1;
pub const COMPUTER: u8 = 2;
pub const PHONE: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M {
    pub kind: u8,
    pub id: [u8; 16],
    pub signer: [u8; 32],
    pub receiver: [u8; 32],
    pub added_by: [u8; 32],
    pub name: [u8; 32],
}

impl M {
    /// Somebody new with this device keys.
    pub fn new(kind: u8, id: &str, device: DeviceId, added_by: &SigningKey) -> Self {
        Self {
            kind,
            id: id.as_bytes().try_into().unwrap(),
            signer: device.signer.to_bytes(),
            receiver: device.receiver.to_bytes(),
            added_by: added_by.signer().to_bytes(),
            name: [9; 32],
        }
    }

    fn read(cut: &mut Cut<'_>) -> Self {
        Self {
            kind: cut.array::<1>()[0],
            id: cut.array(),
            signer: cut.array(),
            receiver: cut.array(),
            added_by: cut.array(),
            name: cut.array(),
        }
    }

    pub fn write(&self) -> Vec<u8> {
        let keys = [self.signer, self.receiver, self.added_by, self.name];
        [&[self.kind], &self.id[..], &keys.concat()].concat()
    }
}

/// The content of a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub before: [u8; 32],
    pub number: u64,
    pub epoch: u64,
    pub main: [u8; 32],
    pub words: [u8; 32],
    pub words_receiver: [u8; 32],
    pub words_by: [u8; 32],
    pub devices: Vec<M>,
    pub machines: Vec<M>,
    pub copy: [u8; 32],
    pub words_letter: [u8; 32],
    pub letters: Vec<[u8; 32]>,
    /// Only in the first link.
    pub past: Vec<u8>,
}

/// Where the content of a link begins: version, signer, and two signatures.
pub const CONTENT: usize = 1 + 32 + 64 + 64;

impl Link {
    pub fn read(bytes: &[u8]) -> Self {
        let mut cut = Cut(&bytes[CONTENT..]);
        let before = cut.array();
        let number = cut.number(8) as u64;
        let epoch = cut.number(8) as u64;
        let [main, words, words_receiver, words_by] = [(); 4].map(|()| cut.array());
        let mut people = || (0..cut.number(2)).map(|_| M::read(&mut cut)).collect();
        let (devices, machines): (Vec<_>, _) = (people(), people());
        let link = Self {
            before,
            number,
            epoch,
            main,
            words,
            words_receiver,
            words_by,
            copy: cut.array(),
            words_letter: cut.array(),
            letters: devices.iter().map(|_| cut.array()).collect(),
            devices,
            machines,
            past: match number {
                1 => std::mem::take(&mut cut.0).to_vec(),
                _ => Vec::new(),
            },
        };
        cut.end();
        assert_eq!(link.content(), bytes[CONTENT..]);
        link
    }

    fn content(&self) -> Vec<u8> {
        let people = |list: &[M]| {
            let all = list.iter().flat_map(M::write).collect::<Vec<_>>();
            [&(list.len() as u16).to_be_bytes()[..], &all].concat()
        };
        [
            &self.before[..],
            &self.number.to_be_bytes(),
            &self.epoch.to_be_bytes(),
            &self.main,
            &self.words,
            &self.words_receiver,
            &self.words_by,
            &people(&self.devices),
            &people(&self.machines),
            &self.copy,
            &self.words_letter,
            &self.letters.concat(),
            &self.past,
        ]
        .concat()
    }

    pub fn sign(&self, by: &SigningKey, words: Option<&SigningKey>) -> Vec<u8> {
        let content = self.content();
        let words = words.map_or([0; 64], |words| words.sign(NEW_WORDS, &content).to_bytes());
        sign_all(&[&words[..], &content].concat(), by)
    }

    pub fn set_words(&mut self, words: &RecoveryKey, by: &SigningKey) {
        self.words = words.public().signer.to_bytes();
        self.words_receiver = words.public().receiver.to_bytes();
        self.words_by = by.signer().to_bytes();
    }

    pub fn device(&mut self, id: &str) -> &mut M {
        let mut devices = self.devices.iter_mut();
        devices.find(|m| m.id == id.as_bytes()).unwrap()
    }
}

fn sign_all(signed: &[u8], by: &SigningKey) -> Vec<u8> {
    let signature = by.sign(LINK, signed).to_bytes();
    [&[1][..], &by.signer().to_bytes(), &signature, signed].concat()
}

/// A link with any content, and without new words.
pub fn sign_content(content: &[u8], by: &SigningKey) -> Vec<u8> {
    sign_all(&[&[0; 64][..], content].concat(), by)
}

/// A change, taken apart.
#[derive(Debug, Clone)]
pub struct Forged {
    pub link: Link,
    pub copy: Vec<u8>,
    pub words_letter: Vec<u8>,
    pub letters: Vec<Vec<u8>>,
}

impl Forged {
    pub fn of(change: &Change) -> Self {
        let bytes = change.to_bytes();
        let mut cut = Cut(&bytes[1..]);
        let link = Link::read(cut.part());
        let forged = Self {
            copy: cut.part().to_vec(),
            words_letter: cut.part().to_vec(),
            letters: link.letters.iter().map(|_| cut.part().to_vec()).collect(),
            link,
        };
        cut.end();
        // The hashes really fit to the parts.
        let mut again = forged.clone();
        again.fit();
        assert_eq!(again.link, forged.link);
        forged
    }

    /// Makes the number of letters and all hashes right again.
    pub fn fit(&mut self) {
        let part = |bytes: &Vec<u8>| hash("essorun/change-part/1", bytes);
        self.letters.resize(self.link.devices.len(), vec![7; 100]);
        self.link.letters = self.letters.iter().map(part).collect();
        self.link.copy = part(&self.copy);
        self.link.words_letter = part(&self.words_letter);
    }

    /// Letters for a main key of the own choice.
    pub fn set_main(&mut self, epoch: u64, secret: &[u8; 32]) {
        let lock = LockKey::from_secret_bytes(secret);
        (self.link.epoch, self.link.main) = (epoch, lock.receiver().to_bytes());
        let letter = |to: &[u8; 32]| {
            let to = Receiver::from_bytes(*to).unwrap();
            to.lock(LETTER, secret).unwrap()
        };
        self.letters = self
            .link
            .devices
            .iter()
            .map(|m| letter(&m.receiver))
            .collect();
        self.words_letter = letter(&self.link.words_receiver);
        let copy = Copy {
            for_words: self.words_letter.clone(),
            ..Copy::default()
        };
        self.copy = copy.lock(secret);
    }

    pub fn sign(&mut self, by: &SigningKey, words: Option<&RecoveryKey>) -> Vec<u8> {
        self.fit();
        let words = words.map(RecoveryKey::signing);
        self.write(&self.link.sign(by, words.as_ref()))
    }

    pub fn write(&self, link: &[u8]) -> Vec<u8> {
        let letters = self.letters.iter().flat_map(|letter| part(letter));
        [
            vec![1],
            part(link),
            part(&self.copy),
            part(&self.words_letter),
            letters.collect(),
        ]
        .concat()
    }
}

/// The link inside of a change.
pub fn link_of(change: &[u8]) -> &[u8] {
    Cut(&change[1..]).part()
}

/// The name of a link.
pub fn name_of(link: &[u8]) -> [u8; 32] {
    hash("essorun/members-name/1", link)
}

/// The content of the private copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Copy {
    pub names: Vec<([u8; 16], String)>,
    /// Name of the key, and the key.
    pub keys: Vec<([u8; 24], [u8; 32])>,
    /// The letter for the 24 words.
    pub for_words: Vec<u8>,
}

const COPY: &str = "essorun/list-copy/1";

impl Copy {
    fn read(cut: &mut Cut<'_>) -> Self {
        let names = (0..cut.number(4)).map(|_| {
            let salt = cut.array();
            let length = cut.number(2);
            let name = String::from_utf8(cut.slice(length).to_vec()).unwrap();
            (salt, name)
        });
        let names = names.collect();
        let keys = (0..cut.number(4)).map(|_| (cut.array(), cut.array()));
        let keys = keys.collect();
        let for_words = cut.part().to_vec();
        Self {
            names,
            keys,
            for_words,
        }
    }

    pub fn open(main: &[u8; 32], locked: &[u8]) -> Self {
        let plain = open_shared(&derive(main, COPY), COPY, locked);
        let mut cut = Cut(&plain);
        let copy = Self::read(&mut cut);
        cut.end();
        copy
    }

    pub fn write(&self) -> Vec<u8> {
        let mut bytes = (self.names.len() as u32).to_be_bytes().to_vec();
        for (salt, name) in &self.names {
            bytes.extend(salt);
            bytes.extend((name.len() as u16).to_be_bytes());
            bytes.extend(name.as_bytes());
        }
        bytes.extend((self.keys.len() as u32).to_be_bytes());
        for (name, key) in &self.keys {
            bytes.extend(name);
            bytes.extend(key);
        }
        bytes.extend(part(&self.for_words));
        bytes
    }

    pub fn lock(&self, main: &[u8; 32]) -> Vec<u8> {
        lock_shared(&derive(main, COPY), COPY, &self.write())
    }
}

/// Everything private in a list.
pub fn private(list: &DeviceList) -> Copy {
    let bytes = list.to_secret_bytes();
    let mut cut = Cut(&bytes[1..]);
    for _ in 0..cut.number(4) {
        cut.part();
    }
    match cut.number(1) {
        0 => Copy::default(),
        _ => Copy::read(&mut cut),
    }
}

/// The present main key.
pub fn main_secret(list: &DeviceList) -> [u8; 32] {
    let receiver = list.main().receiver;
    let mut keys = private(list).keys.into_iter().map(|(_, key)| key);
    let is_it = |key: &[u8; 32]| LockKey::from_secret_bytes(key).receiver() == receiver;
    keys.find(is_it).expect("this one has the main key")
}
