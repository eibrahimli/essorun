//! Adds a machine or a device with a code that counts once.
//!
//! One side shows a [`PairingCode`], and the user carries it to the other side
//! (a QR code, or typed). The new one sends an [`Offer`], and the connected
//! device answers with a [`Welcome`]. Both meet on the server at
//! [`PairingCode::slot`]. The server does not know the code, so it can neither
//! read nor change them.
//!
//! **Who sees the code can take the place of the new one.** So it counts once
//! and for [`COUNTS_FOR`] milliseconds, and the connected device must say
//! before what it adds: a machine or a device. Only a device gets the main key.
//! Before the `Welcome` is sent, the user should see the name in the `Offer`.
//!
//! The code is 16 random bytes. As text it has 28 letters in groups of 4: the
//! code (128 bits) and the first 12 bits of the SHA-256 of the label
//! `essorun/pairing-check/1`, with its length in front, and the code.
//!
//! From the code, with HKDF-SHA256: the slot (10 bytes, label
//! `essorun/pairing-slot/1`), the key for the offer (label `essorun/offer/1`)
//! and the key for the welcome (label `essorun/welcome/1`). The label is also
//! the place of the locked text. Because each direction has its own key, a
//! message that is sent back to its sender does not open.
//!
//! Both are version (1), random number (24), locked text and tag (16).
//!
//! | Offer, bytes | Field |
//! | --- | --- |
//! | 16 | id that the new one chose for itself |
//! | 32 + 32 | signer and receiver |
//! | 1 | kind: 1 is a machine, 2 a device |
//! | 2 + 1 to 400 | name |
//!
//! | Welcome, bytes | Field |
//! | --- | --- |
//! | 32 | SHA-256 of the label `essorun/offer-hash/1`, with its length, and the offer |
//! | the rest | locked once more, for the receiver in the offer, label `essorun/welcome/1` |
//!
//! Inside of the second lock are the signer of the connected device (32) and
//! the list of everybody that belongs to the user, as in [`crate::devices`]. A
//! machine gets only the public half of the main key in it.
//!
//! The second lock protects the main key when the code leaks later, for example
//! in a photo of the screen: the server may have kept the messages.
//!
//! # Words to compare
//!
//! When nobody else saw the code, nothing else is needed. When somebody may have
//! seen it (a screen share, a camera, a shared room), both screens can show the
//! same 6 words:
//!
//! - [`Offer::words`], **before** the welcome is sent. When they are the same,
//!   the connected device really talks to the new one, and gives the main key to
//!   nobody else. This is the important one for a new **device**.
//! - [`Welcome::words`], **after** the welcome came. When they are the same, the
//!   new one really got the list of this user. This is the important one for a
//!   new **machine**: it must not follow the list before the user agreed, because
//!   whoever made the list gives it orders.
//!
//! The words come from the SHA-256 of a label (`essorun/offer-words/1` or
//! `essorun/welcome-words/1`, with its length), the offer, and for the second one
//! the locked welcome. Each word is 11 bits, from the list of BIP-39. 6 words are
//! 66 bits. A short number would not be enough: somebody who knows the code can
//! try millions of offers in a second, until a number of 6 digits is the same.

use bip39::Language;
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    api::Moment,
    bytes::{Reader, Writer, from_letters, random, to_letters},
    devices::{DeviceList, KNOWN, Kind, Known, read_kind},
    members::{read_receiver, read_signer},
    id::Id,
    keys::{DeviceId, LockKey, Signer, secret},
    lock::{derive, hash, lock_shared, open_shared},
    name::Name,
    sign::Label,
};

/// 10 minutes, in milliseconds.
pub const COUNTS_FOR: i64 = 10 * 60 * 1000;

const CHECK: Label = Label::new("essorun/pairing-check/1");
const SLOT: Label = Label::new("essorun/pairing-slot/1");
const OFFER: Label = Label::new("essorun/offer/1");
const OFFER_HASH: Label = Label::new("essorun/offer-hash/1");
const OFFER_WORDS: Label = Label::new("essorun/offer-words/1");
const WELCOME: Label = Label::new("essorun/welcome/1");
const WELCOME_WORDS: Label = Label::new("essorun/welcome-words/1");

const MOST_OFFER: usize = 1000;
const MOST_WELCOME: usize = crate::lock::MOST_BYTES + 512;
const WORDS: usize = 6;

const TEXT: usize = 28;

/// Connects two sides that do not know each other yet.
pub struct PairingCode(Zeroizing<[u8; 16]>);

secret!(PairingCode);

/// Why this is not a code. Nothing was sent yet, so the user can try again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Mistyped {
    #[error("the code has 28 letters and numbers")]
    Length,
    #[error("letter {0} of the code cannot be right")]
    Letter(usize),
    #[error("there is a typing mistake in the code")]
    DoesNotFit,
}

impl PairingCode {
    pub fn random() -> Self {
        Self(random())
    }

    pub(crate) fn to_secret_bytes(&self) -> Zeroizing<[u8; 16]> {
        self.0.clone()
    }

    /// For the screen and the QR code, such as `0k3f-9m2x-...`.
    pub fn to_secret_text(&self) -> Zeroizing<String> {
        let [first, second] = self.check();
        let all = Writer::with_space(18).add(self.0.as_slice());
        let all = to_letters(&all.add(&[first, second]).finish());
        let mut text = Zeroizing::new(String::with_capacity(TEXT + TEXT / 4));
        for (place, letter) in all.chars().take(TEXT).enumerate() {
            if place > 0 && place % 4 == 0 {
                text.push('-');
            }
            text.push(letter);
        }
        text
    }

    /// Reads a typed or scanned code. Letter case, spaces and lines between the
    /// groups do not matter, and `o`, `i` and `l` are read as numbers.
    pub fn from_text(text: &str) -> Result<Self, Mistyped> {
        let mut letters = Zeroizing::new(String::with_capacity(TEXT + 1));
        for letter in text.chars() {
            if letter.is_whitespace() || letter == '-' {
                continue;
            }
            if letters.len() == TEXT {
                return Err(Mistyped::Length);
            }
            letters.push(match letter.to_ascii_lowercase() {
                'o' => '0',
                'i' | 'l' => '1',
                'u' => return Err(Mistyped::Letter(letters.len() + 1)),
                letter if letter.is_ascii_alphanumeric() => letter,
                _ => return Err(Mistyped::Letter(letters.len() + 1)),
            });
        }
        if letters.len() != TEXT {
            return Err(Mistyped::Length);
        }
        // 28 letters are 140 bits. One more makes 18 bytes and an empty bit.
        letters.push('0');
        let bytes = from_letters::<18>(&letters).ok_or(Mistyped::DoesNotFit)?;
        let mut code = random::<16>();
        code.copy_from_slice(&bytes[..16]);
        let code = Self(code);
        (code.check() == bytes[16..])
            .then_some(code)
            .ok_or(Mistyped::DoesNotFit)
    }

    /// The name of the place on the server where both sides meet. It says
    /// nothing about the code.
    pub fn slot(&self) -> Id {
        let bytes = derive::<10>(self.0.as_slice(), SLOT);
        Id::try_from(to_letters(bytes.as_slice()).to_string()).expect("10 bytes are 16 letters")
    }

    fn check(&self) -> [u8; 2] {
        let [first, second, ..] = hash(CHECK, self.0.as_slice());
        [first, second & 0xf0]
    }

    fn key(&self, label: Label) -> Zeroizing<[u8; 32]> {
        derive(self.0.as_slice(), label)
    }
}

/// Does a code that was made at `made` still count? The side that made it and
/// the server both ask this, each with its own clock.
pub fn still_counts(made: Moment, now: Moment) -> bool {
    (0..COUNTS_FOR).contains(&now.0.saturating_sub(made.0))
}

/// The new one says who it is. Generate fresh keys for every machine pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// Made by the new one.
    pub id: Id,
    pub device: DeviceId,
    pub kind: Kind,
    pub name: Name,
}

impl Offer {
    /// For [`DeviceList::with`], which also refuses somebody who is known.
    pub fn known(&self) -> Known {
        Known {
            id: self.id.clone(),
            device: self.device,
            name: self.name.clone(),
        }
    }

    /// 6 words that both screens show before the welcome is sent. See above.
    pub fn words(&self) -> String {
        to_words(hash(OFFER_WORDS, &self.to_plain()))
    }

    pub fn lock(&self, code: &PairingCode) -> Result<Vec<u8>, CannotLock> {
        lock_shared(
            &code.key(OFFER),
            OFFER.as_str().as_bytes(),
            &self.to_plain(),
        )
    }

    /// For the connected device. `expected` is what the user wants to add, so
    /// that a machine cannot say it is a device and get the main key.
    pub fn open(code: &PairingCode, expected: Kind, locked: &[u8]) -> Result<UnconfirmedOffer, Refused> {
        check_size(locked, MOST_OFFER)?;
        let plain = open_shared(&code.key(OFFER), OFFER.as_str().as_bytes(), locked)?;
        let mut reader = Reader::new(&plain);
        let id = reader.id()?;
        let device = DeviceId {
            signer: read_signer(&mut reader)?,
            receiver: read_receiver(&mut reader)?,
        };
        let kind = read_kind(&mut reader)?;
        let name = reader.name()?;
        let offer = Self {
            id,
            device,
            kind,
            name,
        };
        reader.end()?;
        (offer.kind == expected)
            .then_some(UnconfirmedOffer(offer))
            .ok_or(Refused::OtherKind)
    }

    fn to_plain(&self) -> Vec<u8> {
        Writer::with_space(KNOWN + 1)
            .id(&self.id)
            .add(&self.device.signer.to_bytes())
            .add(&self.device.receiver.to_bytes())
            .add(&[self.kind as u8])
            .name(&self.name)
            .finish_public()
    }

    fn hash(&self) -> [u8; 32] {
        hash(OFFER_HASH, &self.to_plain())
    }
}

/// Compare these words before adding the offered member.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct UnconfirmedOffer(Offer);

impl UnconfirmedOffer {
    pub fn words(&self) -> String { self.0.words() }
    pub fn user_agreed(self) -> Offer { self.0 }
}

/// The connected device answers with the list of everybody that belongs to the
/// user. This is the only list that counts without an older one, because the
/// code was made or typed on the new one itself (see [`crate::devices`]).
#[derive(Debug, PartialEq, Eq)]
pub struct Welcome {
    /// The connected device.
    pub by: Signer,
    /// The new one is already in it. The first list for a machine, or the first
    /// one after a new start, replaces everything that was known before.
    pub list: DeviceList,
}

/// Show the comparison words and get the user's agreement before using this.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct UnconfirmedWelcome(Welcome);

impl UnconfirmedWelcome {
    pub fn user_agreed(self) -> Welcome { self.0 }
}

impl Welcome {
    /// For the connected device, which is `by`. The new one must be in the list
    /// already, with exactly the id and the keys of the offer. Otherwise somebody
    /// who saw the code could say to be a known phone, with another key. Only the one who made this offer can open it, and a machine gets
    /// only the part of the list that is for a machine.
    pub fn lock(
        by: &Signer,
        list: &DeviceList,
        code: &PairingCode,
        offer: &Offer,
    ) -> Result<Vec<u8>, CannotLock> {
        let head = list.members();
        if head.device(*by).is_none() || list.kind() != Kind::Device {
            return Err(CannotLock::OtherSigner);
        }
        let matches = |member: &crate::members::Member| member.id == offer.id && member.keys == offer.device;
        if !head.roster.people(offer.kind).iter().any(matches) {
            return Err(if head.roster.everybody().any(matches) { CannotLock::OtherKind } else { CannotLock::NotInList });
        }
        let content = match offer.kind {
            Kind::Machine => list.for_machine().to_secret_bytes(),
            Kind::Device => list.to_secret_bytes(),
        };
        let plain = Writer::with_space(32 + content.len())
            .add(&by.to_bytes())
            .add(&content)
            .finish();
        let inner = offer.device.receiver.lock(WELCOME, &plain)?;
        let outer = Writer::with_space(32 + inner.len())
            .add(&offer.hash())
            .add(&inner)
            .finish();
        lock_shared(&code.key(WELCOME), WELCOME.as_str().as_bytes(), &outer)
    }

    /// For the new one, with the offer that it sent and its own key.
    pub fn open(
        code: &PairingCode,
        offer: &Offer,
        key: &LockKey,
        locked: &[u8],
    ) -> Result<UnconfirmedWelcome, Refused> {
        check_size(locked, MOST_WELCOME)?;
        let outer = open_shared(&code.key(WELCOME), WELCOME.as_str().as_bytes(), locked)?;
        let mut reader = Reader::new(&outer);
        if reader.array()? != offer.hash() {
            return Err(Refused::OtherOffer);
        }
        let plain = key.open(WELCOME, reader.rest())?;
        let mut reader = Reader::new(&plain);
        let by = read_signer(&mut reader)?;
        let list = DeviceList::from_own_database(reader.rest())?;
        let head = list.members();
        if list.kind() != offer.kind { return Err(Refused::OtherKind); }
        let good = head.roster.people(offer.kind).iter()
            .any(|m| m.id == offer.id && m.keys == offer.device);
        (head.device(by).is_some() && good && key.receiver() == offer.device.receiver)
            .then_some(UnconfirmedWelcome(Self { by, list }))
            .ok_or(Refused::BadList)
    }

    /// 6 words that both screens show after the welcome came. `locked` are its
    /// bytes as they were sent. See above.
    pub fn words(offer: &Offer, locked: &[u8]) -> String {
        to_words(hash(WELCOME_WORDS, &[&offer.hash()[..], locked].concat()))
    }
}

fn check_size(locked: &[u8], most: usize) -> Result<(), Refused> {
    (locked.len() <= most)
        .then_some(())
        .ok_or(Refused::NotReadable)
}

/// The first 66 bits, 11 for each word.
fn to_words(hash: [u8; 32]) -> String {
    let list = Language::English.word_list();
    let mut bits = hash[..16]
        .iter()
        .fold(0u128, |bits, byte| bits << 8 | u128::from(*byte));
    let mut words = Vec::with_capacity(WORDS);
    for _ in 0..WORDS {
        words.push(list[(bits >> 117) as usize]);
        bits <<= 11;
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        keys::DeviceKeys,
        recovery::RecoveryKey,
        testing::{family, first, install, known, with_a_changed_bit},
        devices::Edit,
        members::{Change, ServerState},
    };

    fn offer(keys: &DeviceKeys, kind: Kind) -> Offer {
        Offer {
            id: Id::random(),
            device: keys.id(),
            kind,
            name: Name::new("Büro VPS").unwrap(),
        }
    }

    /// From a Mac that already knows a machine.
    fn welcome(offer: &Offer) -> Welcome {
        let [(keys, mac), (_, vps)] = ["MacBook", "vps"].map(known);
        let by = mac.device.signer;
        let words = RecoveryKey::random();
        let (mut list, mut server) = first(mac, &keys, &words);
        for (kind, new) in [(Kind::Machine, vps), (offer.kind, offer.known())] {
            let change = Change::new(&list, &keys.signing, Edit::Add(kind, new)).unwrap();
            list = install(change, &mut server);
        }
        Welcome { by, list }
    }

    fn send(welcome: &Welcome, code: &PairingCode, offer: &Offer) -> Vec<u8> {
        Welcome::lock(&welcome.by, &welcome.list, code, offer).unwrap()
    }

    #[test]
    fn a_machine_gets_only_the_public_half_of_the_main_key() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Machine);
        let locked = offer.lock(&code).unwrap();
        // The other side reads the code from the screen.
        let typed = PairingCode::from_text(&code.to_secret_text()).unwrap();
        let seen = Offer::open(&typed, Kind::Machine, &locked).unwrap().user_agreed();
        assert_eq!(seen, offer);

        let answer = welcome(&seen);
        let locked = send(&answer, &typed, &seen);
        let read = Welcome::open(&code, &offer, &keys.lock, &locked)
            .unwrap()
            .user_agreed();
        assert_eq!((read.by, read.list.number()), (answer.by, 3));
        assert_eq!(read.list.main(), answer.list.main());
        assert_eq!(read.list.main_key(), Err(CannotLock::OtherKind));
        assert_eq!(read.list.members().devices(), answer.list.members().devices());
        assert_eq!(read.list, answer.list.for_machine());

        // Not even when the user adds it as a device by mistake.
        let mut wrong = seen;
        wrong.kind = Kind::Device;
        let refused = Welcome::lock(&answer.by, &answer.list, &typed, &wrong);
        assert_eq!(refused, Err(CannotLock::OtherKind));
    }

    #[test]
    fn a_device_gets_the_main_key() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Device);
        let answer = welcome(&offer);
        let locked = send(&answer, &code, &offer);
        let read = Welcome::open(&code, &offer, &keys.lock, &locked)
            .unwrap()
            .user_agreed();
        assert_eq!(read, answer);
        assert!(read.list.main_key().is_ok());
    }

    #[test]
    fn a_welcome_that_breaks_a_rule_is_refused() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let mut offer = offer(&keys, Kind::Device);
        let forge = |by: &Signer, list: &DeviceList, offer: &Offer| {
            let plain = [&by.to_bytes()[..], &list.to_secret_bytes()].concat();
            let receiver = offer.device.receiver;
            let inner = receiver.lock(WELCOME, &plain).unwrap();
            let outer = [&offer.hash()[..], &inner].concat();
            let place = WELCOME.as_str().as_bytes();
            lock_shared(&code.key(WELCOME), place, &outer).unwrap()
        };
        let Welcome { by, list } = welcome(&offer);
        let open = |offer: &Offer, locked: &[u8]| {
            Welcome::open(&code, offer, &keys.lock, locked).unwrap_err()
        };
        // Nobody knows who sent it.
        let stranger = DeviceKeys::random().id().signer;
        let locked = forge(&stranger, &list, &offer);
        assert_eq!(open(&offer, &locked), Refused::BadList);
        // A separate chain has no member matching the offer.
        let (keys, known) = known("elsewhere");
        let change = Change::start(known, &keys.signing, &RecoveryKey::random()).unwrap();
        let server = ServerState::start(&change.to_bytes()).unwrap();
        let missing = change.accepted(server.head().name()).unwrap();
        let locked = forge(&keys.id().signer, &missing, &offer);
        assert_eq!(open(&offer, &locked), Refused::BadList);
        // It is in it with another id, or with another key.
        let mut other = offer.clone();
        other.id = Id::random();
        let locked = forge(&by, &list, &other);
        assert_eq!(open(&other, &locked), Refused::BadList);
        // A machine gets the main key.
        offer.kind = Kind::Machine;
        let locked = forge(&by, &list, &offer);
        assert_eq!(open(&offer, &locked), Refused::OtherKind);
    }

    /// Somebody saw the code, and says to be the phone that is already known.
    #[test]
    fn a_welcome_is_only_for_somebody_in_the_list() {
        let ([mac, phone, ..], _) = family();
        let code = PairingCode::random();
        let good = Offer {
            id: phone.known.id.clone(),
            device: phone.known.device,
            kind: Kind::Device,
            name: phone.known.name.clone(),
        };
        let lock = |offer: &Offer| Welcome::lock(&mac.known.device.signer, &mac.list, &code, offer);
        assert!(lock(&good).is_ok());
        let thief = DeviceKeys::random().id();
        for change in [
            |offer: &mut Offer, thief: DeviceId| offer.device.receiver = thief.receiver,
            |offer: &mut Offer, thief: DeviceId| offer.device.signer = thief.signer,
            |offer: &mut Offer, _: DeviceId| offer.id = Id::random(),
        ] {
            let mut offer = good.clone();
            change(&mut offer, thief);
            assert_eq!(lock(&offer), Err(CannotLock::NotInList));
        }
        // The sender must be a device in the list too.
        for by in [thief.signer, mac.list.members().machines()[0].keys.signer] {
            let refused = Welcome::lock(&by, &mac.list, &code, &good);
            assert_eq!(refused, Err(CannotLock::OtherSigner));
        }
    }

    #[test]
    fn both_screens_show_the_same_words_only_for_the_same_messages() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let mine = offer(&keys, Kind::Machine);
        let seen = Offer::open(&code, Kind::Machine, &mine.lock(&code).unwrap()).unwrap().user_agreed();
        assert_eq!(seen.words(), mine.words());
        assert_eq!(mine.words().split(' ').count(), 6);
        // Somebody in the middle, who knows the code, sends another offer.
        let mut other = mine.clone();
        other.device.receiver = DeviceKeys::random().id().receiver;
        assert_ne!(other.words(), mine.words());

        let sent = send(&welcome(&mine), &code, &mine);
        let words = Welcome::words(&mine, &sent);
        assert_eq!(words, Welcome::words(&seen, &sent));
        assert_ne!(words, mine.words());
        // The same welcome, but for the offer of somebody else.
        assert_ne!(words, Welcome::words(&other, &sent));
        let other = send(&welcome(&mine), &code, &mine);
        assert_ne!(words, Welcome::words(&mine, &other));
    }

    #[test]
    fn a_message_that_is_too_long_is_refused_before_it_is_opened() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Device);
        // A shorter one would be `CannotOpen`, because nothing in it is right.
        for (most, why) in [(0, Refused::CannotOpen), (1, Refused::NotReadable)] {
            let long = vec![1; MOST_OFFER + most];
            let refused = Offer::open(&code, Kind::Device, &long);
            assert_eq!(refused, Err(why.clone()));
            let long = vec![1; MOST_WELCOME + most];
            let refused = Welcome::open(&code, &offer, &keys.lock, &long);
            assert_eq!(refused, Err(why));
        }
    }

    #[test]
    fn a_machine_cannot_say_that_it_is_a_device() {
        let code = PairingCode::random();
        let offer = offer(&DeviceKeys::random(), Kind::Device);
        let locked = offer.lock(&code).unwrap();
        let refused = Offer::open(&code, Kind::Machine, &locked);
        assert_eq!(refused, Err(Refused::OtherKind));
    }

    #[test]
    fn a_wrong_code_opens_nothing() {
        let (code, wrong, keys) = (
            PairingCode::random(),
            PairingCode::random(),
            DeviceKeys::random(),
        );
        assert_ne!(code.slot(), wrong.slot());
        let offer = offer(&keys, Kind::Device);
        let locked = offer.lock(&code).unwrap();
        let refused = Offer::open(&wrong, Kind::Device, &locked);
        assert_eq!(refused, Err(Refused::CannotOpen));
        let locked = send(&welcome(&offer), &code, &offer);
        let refused = Welcome::open(&wrong, &offer, &keys.lock, &locked);
        assert_eq!(refused, Err(Refused::CannotOpen));
    }

    #[test]
    fn a_message_that_is_sent_back_to_its_sender_is_refused() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Device);
        let sent = offer.lock(&code).unwrap();
        let refused = Welcome::open(&code, &offer, &keys.lock, &sent);
        assert_eq!(refused, Err(Refused::CannotOpen));
        let sent = send(&welcome(&offer), &code, &offer);
        assert!(Offer::open(&code, Kind::Device, &sent).is_err());
    }

    #[test]
    fn a_welcome_for_another_offer_is_refused() {
        let (code, keys, thief) = (
            PairingCode::random(),
            DeviceKeys::random(),
            DeviceKeys::random(),
        );
        let (mine, other) = (offer(&keys, Kind::Device), offer(&thief, Kind::Device));
        let locked = send(&welcome(&other), &code, &other);
        let refused = Welcome::open(&code, &mine, &keys.lock, &locked);
        assert_eq!(refused, Err(Refused::OtherOffer));

        // Somebody who learns the code later still cannot read the main key.
        let locked = send(&welcome(&mine), &code, &mine);
        let refused = Welcome::open(&code, &mine, &thief.lock, &locked);
        assert_eq!(refused, Err(Refused::CannotOpen));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Machine);
        let answer = welcome(&offer);
        for bad in with_a_changed_bit(&offer.lock(&code).unwrap()) {
            assert!(Offer::open(&code, Kind::Machine, &bad).is_err());
        }
        for bad in with_a_changed_bit(&send(&answer, &code, &offer)) {
            assert!(Welcome::open(&code, &offer, &keys.lock, &bad).is_err());
        }
    }

    #[test]
    fn a_code_can_be_typed_in_many_ways() {
        let code = PairingCode::random();
        let text = code.to_secret_text();
        assert_eq!(text.len(), 34);
        for typed in [
            text.to_uppercase(),
            text.replace('-', " "),
            text.replace('-', ""),
            format!("\n{}\t", text.replace('0', "O").replace('1', "l")),
            text.replace('1', "I"),
        ] {
            assert!(PairingCode::from_text(&typed).unwrap() == code);
        }
    }

    #[test]
    fn typing_mistakes_are_noticed() {
        // A fixed code, because 1 mistake of 4096 is not noticed.
        let code = PairingCode(Zeroizing::new([42; 16]));
        let text = code.to_secret_text().replace('-', "");
        let check = |typed: &str| PairingCode::from_text(typed).unwrap_err();
        let mut noticed = 0;
        for place in 0..TEXT {
            let mut typed = text.clone().into_bytes();
            typed[place] = if typed[place] == b'7' { b'8' } else { b'7' };
            let typed = String::from_utf8(typed).unwrap();
            noticed += usize::from(PairingCode::from_text(&typed).is_err());
        }
        assert_eq!(noticed, TEXT);
        assert_eq!(check(&text[1..]), Mistyped::Length);
        assert_eq!(check(&format!("{text}0")), Mistyped::Length);
        assert_eq!(check(""), Mistyped::Length);
        assert_eq!(check(&"a".repeat(1_000_000)), Mistyped::Length);
        assert_eq!(check(&format!("ab-u{}", &text[3..])), Mistyped::Letter(3));
        assert_eq!(check(&format!("é{}", &text[1..])), Mistyped::Letter(1));
    }

    #[test]
    fn a_code_counts_for_10_minutes() {
        let made = Moment(1_800_000_000_000);
        let after = |time: i64| still_counts(made, Moment(made.0 + time));
        assert!(after(0) && after(COUNTS_FOR - 1));
        assert!(!after(COUNTS_FOR) && !after(-1));
        assert!(!still_counts(Moment(i64::MIN), Moment(i64::MAX)));
        assert!(!still_counts(Moment(i64::MAX), Moment(i64::MIN)));
    }

    /// Somebody else's program may not check the name.
    #[test]
    fn a_bad_name_in_an_offer_is_refused() {
        let code = PairingCode::random();
        let offer = offer(&DeviceKeys::random(), Kind::Device);
        let good = offer.to_plain();
        let place = OFFER.as_str().as_bytes();
        let open = |plain: &[u8]| {
            let locked = lock_shared(&code.key(OFFER), place, plain).unwrap();
            Offer::open(&code, Kind::Device, &locked)
        };
        assert_eq!(open(&good).unwrap().user_agreed(), offer);
        let start = &good[..81];
        for name in ["", " ", "\u{1b}[2J", " a", "a\u{202e}b", &"a".repeat(101)] {
            let length = u16::try_from(name.len()).unwrap().to_be_bytes();
            let plain = [start, &length, name.as_bytes()].concat();
            assert_eq!(open(&plain), Err(Refused::NotReadable), "{name:?}");
        }
    }
}
