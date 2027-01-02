//! Adds a machine or a device with a code that counts once.
//!
//! One side shows a [`PairingCode`], and the user carries it to the other side
//! (a QR code, or typed). The new one sends an offer. The connected device
//! adds it to the list, and answers with a [`Welcome`]. Both meet on the server
//! at [`PairingCode::slot`]. The server does not know the code, so it can
//! neither read nor change them.
//!
//! The welcome says only which link of the chain is the right one. The new one
//! gets everything else from the server, like all others: the links, and for a
//! device its letter and the copy. It checks the whole chain up to this link. So
//! the server cannot show another list, and no secret is in the welcome.
//!
//! **Who sees the code can take the place of the new one.** So it counts once
//! and for [`COUNTS_FOR`] milliseconds, and the user must say before what the
//! connected device adds: a machine, a computer or a phone. Only the last two get
//! the main key, and only a computer may remove others. Before the new one is
//! added, the user should see its name. The new one checks that the chain has it
//! as what it is.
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
//! | 1 | [`Kind`]: 1 is a machine, 2 a computer, 3 a phone |
//! | 2 | length of the name in bytes |
//! | 1 to 400 | name |
//!
//! | Welcome, bytes | Field |
//! | --- | --- |
//! | 32 | SHA-256 of the label `essorun/offer-hash/1`, with its length, and the offer |
//! | 32 | name of the newest link that the connected device has |
//!
//! # Words to compare
//!
//! When nobody else saw the code, nothing else is needed. When somebody may have
//! seen it (a screen share, a camera, a shared room), both screens can show the
//! same 6 words:
//!
//! - [`Known::offer_words`], **before** the new one is added to the list. When they
//!   are the same, the connected device really talks to the new one, and gives
//!   the main key to nobody else. This is the important one for a new **device**.
//! - [`Welcome::words`], **after** the welcome came. When they are the same, the
//!   new one really got the list of this user. This is the important one for a
//!   new **machine**: it must not follow the list before the user agreed, because
//!   whoever made the list gives it orders.
//!
//! The words come from the SHA-256 of a label (`essorun/offer-words/1` or
//! `essorun/welcome-words/1`, with its length), and the offer, or for the second one
//! the hash of the offer and the locked welcome. Each word is 11 bits, from the
//! list of BIP-39. 6 words are 66 bits. A short number would not be enough:
//! somebody who knows the code can try millions of offers in a second, until a
//! number of 6 digits is the same.

use std::sync::Arc;

use bip39::Language;
use zeroize::Zeroizing;

use crate::{
    CannotLock, Refused,
    api::Moment,
    bytes::{Reader, Writer, from_letters, random, to_letters},
    devices::{DeviceList, Followed, Kind, Known},
    id::Id,
    keys::{DeviceKeys, secret},
    lock::{derive, hash, lock_shared, open_shared},
    members::{Member, MembersName, ServerView, read_device, write_device},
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

const MOST_MESSAGE: usize = 1000;
const WORDS: usize = 6;

const TEXT: usize = 28;

#[derive(Clone, Copy)]
pub(crate) enum CodeKind {
    Pairing,
    Server,
    Door,
    Start,
}

impl CodeKind {
    fn check(self, bytes: &[u8]) -> [u8; 2] {
        // Different masks guarantee distinct checks for the same 128 bits.
        let mask = match self {
            Self::Pairing => 0,
            Self::Server => 1,
            Self::Door => 2,
            Self::Start => 3,
        };
        let [first, second, ..] = hash(CHECK, bytes);
        [first ^ mask, second & 0xf0]
    }

    pub(crate) fn write(self, bytes: &[u8; 16]) -> Zeroizing<String> {
        let all = Writer::with_space(18)
            .add(bytes)
            .add(&self.check(bytes))
            .finish();
        let all = to_letters(&all);
        let mut text = Zeroizing::new(String::with_capacity(TEXT + TEXT / 4));
        for (place, letter) in all.chars().take(TEXT).enumerate() {
            if place > 0 && place % 4 == 0 {
                text.push('-');
            }
            text.push(letter);
        }
        text
    }

    pub(crate) fn read(self, text: &str) -> Result<Zeroizing<[u8; 16]>, Mistyped> {
        let mut letters = Zeroizing::new(String::with_capacity(TEXT + 1));
        for letter in text.chars() {
            if letter == '-'
                || matches!(self, Self::Pairing | Self::Start) && letter.is_whitespace()
            {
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
        let mut code = Zeroizing::new([0; 16]);
        code.copy_from_slice(&bytes[..16]);
        (self.check(code.as_slice()) == bytes[16..])
            .then_some(code)
            .ok_or(Mistyped::DoesNotFit)
    }
}

/// Connects two sides that do not know each other yet.
pub struct PairingCode(Zeroizing<[u8; 16]>);

secret!(PairingCode);

/// A separate secret for one local start approval.
#[derive(Clone)]
pub struct StartCode(Zeroizing<[u8; 16]>);

secret!(StartCode);

impl StartCode {
    pub fn random() -> Self {
        Self(random())
    }

    pub fn to_secret_bytes(&self) -> Zeroizing<[u8; 16]> {
        self.0.clone()
    }

    pub fn to_secret_text(&self) -> Zeroizing<String> {
        CodeKind::Start.write(&self.0)
    }

    pub fn from_text(text: &str) -> Result<Self, Mistyped> {
        CodeKind::Start.read(text).map(Self)
    }
}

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
        CodeKind::Pairing.write(&self.0)
    }

    /// Reads a typed or scanned code. Letter case, spaces and lines between the
    /// groups do not matter, and `o`, `i` and `l` are read as numbers.
    pub fn from_text(text: &str) -> Result<Self, Mistyped> {
        CodeKind::Pairing.read(text).map(Self)
    }

    /// The name of the place on the server where both sides meet. It says
    /// nothing about the code.
    pub fn slot(&self) -> Id {
        let bytes = derive::<10>(self.0.as_slice(), SLOT);
        Id::try_from(to_letters(bytes.as_slice()).to_string()).expect("10 bytes are 16 letters")
    }

    fn lock(&self, label: Label, plain: &[u8]) -> Result<Vec<u8>, CannotLock> {
        let key = derive(self.0.as_slice(), label);
        lock_shared(&key, label.as_str().as_bytes(), plain)
    }

    fn open(&self, label: Label, locked: &[u8]) -> Result<Zeroizing<Vec<u8>>, Refused> {
        if locked.len() > MOST_MESSAGE {
            return Err(Refused::NotReadable);
        }
        let key = derive(self.0.as_slice(), label);
        open_shared(&key, label.as_str().as_bytes(), locked)
    }
}

/// Does a code that was made at `made` still count? The side that made it and
/// the server both ask this, each with its own clock.
pub fn still_counts(made: Moment, now: Moment) -> bool {
    (0..COUNTS_FOR).contains(&now.0.saturating_sub(made.0))
}

impl Known {
    /// The new one says who it is.
    pub fn offer(&self, code: &PairingCode) -> Result<Vec<u8>, CannotLock> {
        code.lock(OFFER, &self.to_plain())
    }

    /// 6 words that both screens show before the new one is added. See above.
    pub fn offer_words(&self) -> String {
        to_words(hash(OFFER_WORDS, &self.to_plain()))
    }

    fn to_plain(&self) -> Vec<u8> {
        write_device(Writer::with_space(500).id(&self.id), &self.device)
            .add(&[self.kind as u8])
            .name(&self.name)
            .finish_public()
    }

    fn offer_hash(&self) -> [u8; 32] {
        hash(OFFER_HASH, &self.to_plain())
    }
}

/// An offer that the user did not see yet. Show its name, and its words when
/// somebody else may have seen the code.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct UnconfirmedOffer(Known);

impl UnconfirmedOffer {
    /// For the connected device. `expected` is what the user wants to add. So a
    /// machine cannot say that it is a device and get the main key, and a phone
    /// cannot say that it is a computer. The user can only choose what the connected
    /// device [may add](Kind::may_add).
    pub fn open(code: &PairingCode, expected: Kind, locked: &[u8]) -> Result<Self, Refused> {
        let plain = code.open(OFFER, locked)?;
        let mut reader = Reader::new(&plain);
        let new = Known {
            id: reader.id()?,
            device: read_device(&mut reader)?,
            kind: Kind::read(&mut reader)?,
            name: reader.name()?,
        };
        reader.end()?;
        (new.kind == expected)
            .then_some(Self(new))
            .ok_or(Refused::OtherKind)
    }

    pub fn name(&self) -> &Name {
        &self.0.name
    }

    pub fn words(&self) -> String {
        self.0.offer_words()
    }

    /// For [`Edit::Add`](crate::devices::Edit::Add).
    pub fn user_agreed(self) -> Known {
        self.0
    }
}

/// The answer of the connected device: which link of the chain is the right one.
#[derive(Debug, PartialEq, Eq)]
pub struct Welcome {
    kind: Kind,
    trusted: MembersName,
}

/// A welcome that the user did not agree to yet. Show its words when somebody
/// else may have seen the code.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct UnconfirmedWelcome {
    welcome: Welcome,
    words: String,
}

impl UnconfirmedWelcome {
    pub fn words(&self) -> &str {
        &self.words
    }

    pub fn user_agreed(self) -> Welcome {
        self.welcome
    }
}

impl Welcome {
    /// For the connected device, when its list already has the new one with
    /// exactly the id and the keys of the offer. So the server took the change.
    pub fn lock(list: &DeviceList, code: &PairingCode, new: &Known) -> Result<Vec<u8>, CannotLock> {
        let head = list.members();
        let is_new = |m: &Arc<Member>| (m.kind, &m.id, m.device) == (new.kind, &new.id, new.device);
        if !head.roster.everybody().any(is_new) {
            return Err(CannotLock::NotInList);
        }
        code.lock(
            WELCOME,
            &[new.offer_hash(), head.name().to_bytes()].concat(),
        )
    }

    /// For the new one. `own` is what it said in its offer.
    pub fn open(
        code: &PairingCode,
        own: &Known,
        locked: &[u8],
    ) -> Result<UnconfirmedWelcome, Refused> {
        let plain = code.open(WELCOME, locked)?;
        let mut reader = Reader::new(&plain);
        if reader.array()? != own.offer_hash() {
            return Err(Refused::OtherOffer);
        }
        let trusted = MembersName::read(&mut reader)?;
        reader.end()?;
        Ok(UnconfirmedWelcome {
            welcome: Self {
                kind: own.kind,
                trusted,
            },
            words: Self::words(own, locked),
        })
    }

    /// The first list of the new one. The server shows all links from the first
    /// one on. A device that had a list before gives it as `old`, and keeps its
    /// names and main keys. For a machine it is only somebody new: it throws all
    /// session keys away, and sends its sessions again
    /// (see [`crate::envelope`]).
    pub fn join(
        &self,
        keys: &DeviceKeys,
        server: &ServerView<'_>,
        old: Option<&DeviceList>,
    ) -> Result<Followed, Refused> {
        DeviceList::join(self.kind, self.trusted, old, keys, server)
    }

    /// 6 words that both screens show after the welcome came. `locked` are its
    /// bytes as they were sent. See above.
    pub fn words(new: &Known, locked: &[u8]) -> String {
        let content = [&new.offer_hash()[..], locked].concat();
        to_words(hash(WELCOME_WORDS, &content))
    }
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
        devices::Edit,
        keys::DeviceId,
        testing::{Mac, with_a_changed_bit},
    };

    fn offer(keys: &DeviceKeys, kind: Kind) -> Known {
        Known {
            id: Id::random(),
            device: keys.id(),
            kind,
            name: Name::new("Büro VPS").unwrap(),
        }
    }

    fn add(mac: &mut Mac, new: &Known) {
        mac.change(Edit::Add(new));
    }

    #[test]
    fn a_machine_joins_and_gets_nothing_private() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        mac.add(Kind::Phone, "phone");
        let keys = DeviceKeys::random();
        let offer = offer(&keys, Kind::Machine);
        let locked = offer.offer(&code).unwrap();
        // The other side reads the code from the screen.
        let typed = PairingCode::from_text(&code.to_secret_text()).unwrap();
        let shown = UnconfirmedOffer::open(&typed, Kind::Machine, &locked).unwrap();
        assert_eq!(
            (shown.name(), shown.words()),
            (&offer.name, offer.offer_words())
        );
        let seen = shown.user_agreed();
        assert_eq!(seen, offer);
        // The Mac must add it first.
        let early = Welcome::lock(&mac.list, &typed, &seen);
        assert_eq!(early, Err(CannotLock::NotInList));
        add(&mut mac, &seen);
        let locked = Welcome::lock(&mac.list, &typed, &seen).unwrap();
        assert_eq!(locked.len(), 105);

        let welcome = Welcome::open(&code, &offer, &locked).unwrap();
        assert_eq!(welcome.words(), Welcome::words(&seen, &locked));
        // Even when the server gives it everything.
        let mut view = mac.server.view(mac.keys.id().signer, 0);
        let joined = welcome.user_agreed().join(&keys, &view, None).unwrap();
        assert_eq!(joined.list.members(), mac.list.members());
        assert_eq!(
            joined.list.present_signer(&offer.id),
            Some(keys.id().signer)
        );
        assert!(!joined.list.has_main_key());
        let phone = &mac.list.members().devices()[1];
        assert_eq!(joined.list.name_of(phone).as_str(), phone.id.short());
        assert_eq!(mac.list.name_of(phone).as_str(), "phone");

        // The server hides the first links, or everything.
        let welcome = || Welcome::open(&code, &offer, &locked).unwrap().user_agreed();
        view.links.remove(0);
        assert_eq!(welcome().join(&keys, &view, None), Err(Refused::BadChange));
        view.links.clear();
        assert_eq!(
            welcome().join(&keys, &view, None),
            Err(Refused::NotReadable)
        );
    }

    #[test]
    fn a_device_joins_and_gets_the_main_key_and_the_names() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        mac.add(Kind::Machine, "vps");
        let old_main = mac.list.main().name();
        mac.change(Edit::NewMain);
        let keys = DeviceKeys::random();
        let offer = offer(&keys, Kind::Computer);
        add(&mut mac, &offer);
        let locked = Welcome::lock(&mac.list, &code, &offer).unwrap();
        // Somebody else changes the list before the new one is there.
        mac.add(Kind::Phone, "watch");
        let welcome = Welcome::open(&code, &offer, &locked).unwrap().user_agreed();
        let view = mac.server.view(keys.id().signer, 0);
        let joined = welcome.join(&keys, &view, None).unwrap();
        assert_eq!(joined.list, mac.list);
        assert!(joined.list.is_complete() && joined.list.main_for(old_main).is_some());
        assert!(joined.removed_by.is_none() && !joined.refresh);
    }

    /// The server has the public halves of everybody, and makes its own list.
    #[test]
    fn the_server_cannot_show_another_list_to_a_new_one() {
        let (mut mac, mut other) = (Mac::new(), Mac::new());
        let (code, keys) = (PairingCode::random(), DeviceKeys::random());
        let offer = offer(&keys, Kind::Machine);
        add(&mut mac, &offer);
        add(&mut other, &offer);
        let locked = Welcome::lock(&mac.list, &code, &offer).unwrap();
        let welcome = Welcome::open(&code, &offer, &locked).unwrap().user_agreed();
        let view = other.server.view(keys.id().signer, 0);
        assert_eq!(welcome.join(&keys, &view, None), Err(Refused::OtherMembers));
        let view = mac.server.view(keys.id().signer, 0);
        assert!(welcome.join(&keys, &view, None).is_ok());
        // With other keys, or one other key, and after it was removed again.
        let mut other = DeviceKeys::random();
        for _ in 0..2 {
            let refused = welcome.join(&other, &view, None);
            assert_eq!(refused, Err(Refused::Removed));
            let signing = keys.signing.to_secret_bytes();
            other.signing = crate::keys::SigningKey::from_secret_bytes(&signing);
        }
        let (signers, words) = (&[keys.id().signer][..], None);
        mac.change(Edit::Remove { signers, words });
        let view = mac.server.view(keys.id().signer, 0);
        assert_eq!(welcome.join(&keys, &view, None), Err(Refused::Removed));
    }

    /// Somebody saw the code, and says to be the phone that is already known.
    #[test]
    fn a_welcome_is_only_for_somebody_in_the_list() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        let (_, phone) = mac.add(Kind::Phone, "phone");
        let good = phone;
        assert!(Welcome::lock(&mac.list, &code, &good).is_ok());
        let thief = DeviceKeys::random().id();
        for change in [
            |offer: &mut Known, thief: DeviceId| offer.device.receiver = thief.receiver,
            |offer: &mut Known, thief: DeviceId| offer.device.signer = thief.signer,
            |offer: &mut Known, _: DeviceId| offer.id = Id::random(),
            |offer: &mut Known, _: DeviceId| offer.kind = Kind::Machine,
            |offer: &mut Known, _: DeviceId| offer.kind = Kind::Computer,
        ] {
            let mut offer = good.clone();
            change(&mut offer, thief);
            let refused = Welcome::lock(&mac.list, &code, &offer);
            assert_eq!(refused, Err(CannotLock::NotInList));
        }
    }

    #[test]
    fn both_screens_show_the_same_words_only_for_the_same_messages() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        let mine = offer(&DeviceKeys::random(), Kind::Machine);
        let locked = mine.offer(&code).unwrap();
        let seen = UnconfirmedOffer::open(&code, Kind::Machine, &locked).unwrap();
        assert_eq!(seen.words(), mine.offer_words());
        assert_eq!(mine.offer_words().split(' ').count(), 6);
        // Somebody in the middle, who knows the code, sends another offer.
        let mut other = mine.clone();
        other.device.receiver = DeviceKeys::random().id().receiver;
        assert_ne!(other.offer_words(), mine.offer_words());

        add(&mut mac, &mine);
        let send = || Welcome::lock(&mac.list, &code, &mine).unwrap();
        let sent = send();
        let words = Welcome::words(&mine, &sent);
        let read = Welcome::open(&code, &mine, &sent).unwrap();
        assert_eq!(read.words(), words);
        assert_ne!(words, mine.offer_words());
        // The same welcome, but for the offer of somebody else.
        assert_ne!(words, Welcome::words(&other, &sent));
        assert_ne!(words, Welcome::words(&mine, &send()));
    }

    #[test]
    fn a_message_that_is_too_long_is_refused_before_it_is_opened() {
        let code = PairingCode::random();
        let offer = offer(&DeviceKeys::random(), Kind::Computer);
        // A shorter one would be `CannotOpen`, because nothing in it is right.
        for (more, why) in [(0, Refused::CannotOpen), (1, Refused::NotReadable)] {
            let long = vec![1; MOST_MESSAGE + more];
            let refused = UnconfirmedOffer::open(&code, Kind::Computer, &long);
            assert_eq!(refused, Err(why.clone()));
            assert_eq!(Welcome::open(&code, &offer, &long), Err(why));
        }
        let mut longest = offer;
        longest.name = Name::new(&"\u{10400}".repeat(100)).unwrap();
        let locked = longest.offer(&code).unwrap();
        assert!(UnconfirmedOffer::open(&code, Kind::Computer, &locked).is_ok());
    }

    const KINDS: [Kind; 3] = [Kind::Machine, Kind::Computer, Kind::Phone];

    #[test]
    fn nobody_can_say_to_be_another_kind_than_the_user_wants_to_add() {
        let code = PairingCode::random();
        for own in KINDS {
            let offer = offer(&DeviceKeys::random(), own);
            let locked = offer.offer(&code).unwrap();
            for expected in KINDS {
                let read = UnconfirmedOffer::open(&code, expected, &locked);
                let read = read.map(UnconfirmedOffer::user_agreed);
                match own == expected {
                    true => assert_eq!(read.as_ref(), Ok(&offer)),
                    false => assert_eq!(read, Err(Refused::OtherKind)),
                }
            }
        }
    }

    /// The connected device has a changed program, and adds a computer as a phone,
    /// or a phone as a computer.
    #[test]
    fn the_new_one_notices_that_it_was_added_as_another_kind() {
        let code = PairingCode::random();
        for own in KINDS {
            for said in KINDS {
                let (mut mac, keys) = (Mac::new(), DeviceKeys::random());
                let new = offer(&keys, own);
                add(
                    &mut mac,
                    &Known {
                        kind: said,
                        ..new.clone()
                    },
                );
                let honest = Welcome::lock(&mac.list, &code, &new);
                let newest = mac.list.members().name().to_bytes();
                let content = [new.offer_hash(), newest].concat();
                let locked = code.lock(WELCOME, &content).unwrap();
                let welcome = Welcome::open(&code, &new, &locked).unwrap().user_agreed();
                let view = mac.server.view(keys.id().signer, 0);
                let joined = welcome.join(&keys, &view, None).map(drop);
                match own == said {
                    true => assert_eq!((honest.map(drop), joined), (Ok(()), Ok(()))),
                    false => {
                        assert_eq!(honest, Err(CannotLock::NotInList));
                        assert_eq!(joined, Err(Refused::OtherKind));
                    }
                }
            }
        }
    }

    #[test]
    fn a_wrong_code_and_a_message_that_is_sent_back_open_nothing() {
        let (code, wrong) = (PairingCode::random(), PairingCode::random());
        assert_ne!(code.slot(), wrong.slot());
        let offer = offer(&DeviceKeys::random(), Kind::Computer);
        let mut mac = Mac::new();
        add(&mut mac, &offer);
        let sent = offer.offer(&code).unwrap();
        let welcome = Welcome::lock(&mac.list, &code, &offer).unwrap();
        for (code, first, second) in [(&wrong, &sent, &welcome), (&code, &welcome, &sent)] {
            let refused = UnconfirmedOffer::open(code, Kind::Computer, first);
            assert_eq!(refused, Err(Refused::CannotOpen));
            let refused = Welcome::open(code, &offer, second);
            assert_eq!(refused, Err(Refused::CannotOpen));
        }
    }

    #[test]
    fn a_welcome_for_another_offer_is_refused() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        let [mine, other] = [(); 2].map(|()| offer(&DeviceKeys::random(), Kind::Computer));
        add(&mut mac, &other);
        let locked = Welcome::lock(&mac.list, &code, &other).unwrap();
        let refused = Welcome::open(&code, &mine, &locked);
        assert_eq!(refused, Err(Refused::OtherOffer));
    }

    #[test]
    fn a_single_changed_bit_is_noticed() {
        let (mut mac, code) = (Mac::new(), PairingCode::random());
        let offer = offer(&DeviceKeys::random(), Kind::Machine);
        add(&mut mac, &offer);
        for bad in with_a_changed_bit(&offer.offer(&code).unwrap()) {
            assert!(UnconfirmedOffer::open(&code, Kind::Machine, &bad).is_err());
        }
        for bad in with_a_changed_bit(&Welcome::lock(&mac.list, &code, &offer).unwrap()) {
            assert!(Welcome::open(&code, &offer, &bad).is_err());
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
        let offer = offer(&DeviceKeys::random(), Kind::Computer);
        let good = offer.to_plain();
        let open = |plain: &[u8]| {
            UnconfirmedOffer::open(&code, Kind::Computer, &code.lock(OFFER, plain).unwrap())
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
