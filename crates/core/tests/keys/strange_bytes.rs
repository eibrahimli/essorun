//! Everything that comes from outside can be anything. It is refused, and
//! nothing ever panics.

use essorun_core::{
    Refused,
    api::{Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Edit, Known, Parts},
    entry::{Kind as Content, SealedEntry},
    envelope::{SessionEnvelope, SessionKey, SessionKeys},
    id::Id,
    keys::{DeviceId, DeviceKeys, Receiver, Signer, SigningKey},
    members::{Change, ServerState, ServerView},
    name::Name,
    pairing::{PairingCode, UnconfirmedOffer, Welcome},
    recovery::RecoveryKey,
    sign::{Label, Signature},
};
use sha2::{Digest, Sha256};

use crate::{
    commands::NOW,
    forge::{CONTENT, Copy, Forged, LETTER, derive, hash, lock_shared},
    sessions::{Session, lock},
    world::{LONG_NAMES, World},
};

/// Bytes that look random but are the same in each run, so that a failed test
/// fails again.
pub struct Noise(pub u64);

impl Noise {
    pub fn bytes(&mut self, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while bytes.len() < length {
            self.0 += 1;
            bytes.extend_from_slice(&Sha256::digest(self.0.to_be_bytes()));
        }
        bytes.truncate(length);
        bytes
    }

    pub fn below(&mut self, most: usize) -> usize {
        let bytes = self.bytes(8).try_into().unwrap();
        (u64::from_be_bytes(bytes) % most as u64) as usize
    }

    /// Something of any length up to `most`, often with a good first byte.
    fn message(&mut self, most: usize) -> Vec<u8> {
        let length = self.below(most + 1);
        let mut bytes = self.bytes(length);
        if let (Some(first), true) = (bytes.first_mut(), self.below(4) != 0) {
            *first = 1;
        }
        bytes
    }
}

struct Try {
    w: World,
    /// The next change. The office computer does not have it yet.
    change: Change,
    session: Session,
    keys: SessionKeys,
    command: Id,
    code: PairingCode,
    /// The one that goes through the pairing.
    new: Known,
}

type Reads = fn(&Try, &[u8]) -> Result<(), Refused>;

fn good_part(t: &Try, letter: Option<&[u8]>, copy: Option<&[u8]>) -> Result<(), Refused> {
    let mut office = t.w.office.view(&t.w.server);
    office.links.push(t.change.link().to_bytes());
    (office.letter, office.copy) = (letter, copy);
    let followed = t.w.office.list.follow(&t.w.office.keys, &office, None)?;
    (followed.parts == Parts::Good)
        .then_some(())
        .ok_or(Refused::CannotOpen)
}

/// Every function that reads something from outside.
const READERS: &[(&str, Reads)] = &[
    ("command", |t, bytes| {
        let (seen, vps) = (&mut SeenInMemory::default(), &t.w.vps);
        LockedCommand::from_bytes(bytes)?
            .open(&vps.keys, vps.id(), &vps.list, NOW, seen)
            .map(drop)
    }),
    ("answer", |t, bytes| {
        let phone = &t.w.phone;
        LockedAnswer::from_bytes(bytes)
            .open(&phone.keys.lock, &phone.list, t.w.vps.id(), &t.command)
            .map(drop)
    }),
    ("envelope", |t, bytes| {
        let envelope = SessionEnvelope::from_bytes(bytes)?;
        let (session, list) = (&t.session, &t.w.phone.list);
        SessionKeys::new(list, &session.machine, &session.id, &[envelope])?
            .open_entry(&session.entries[0], 0, &mut None)
            .map(drop)
    }),
    ("entry", |t, bytes| {
        let entry = SealedEntry::from_bytes(bytes)?;
        t.keys.open_entry(&entry, 0, &mut None).map(drop)
    }),
    ("state of a session", |t, bytes| {
        let state = SealedEntry::from_bytes(bytes)?;
        t.keys.open_info(&state, &mut None).map(drop)
    }),
    ("sealed", |t, bytes| {
        t.w.phone.keys.lock.open(SEALED, bytes).map(drop)
    }),
    ("offer", |t, bytes| {
        UnconfirmedOffer::open(&t.code, t.new.kind, bytes).map(drop)
    }),
    ("welcome", |t, bytes| {
        Welcome::open(&t.code, &t.new, bytes).map(drop)
    }),
    ("letter", |t, bytes| {
        good_part(t, Some(bytes), Some(t.change.copy()))
    }),
    ("copy", |t, bytes| {
        let letter = t.change.letter_for(t.w.office.signer());
        good_part(t, letter, Some(bytes))
    }),
    ("confirmation", |t, bytes| {
        t.w.phone.list.check_confirmation(bytes).map(drop)
    }),
    ("change", |t, bytes| t.w.server.clone().apply(bytes)),
    ("first change", |_, bytes| {
        ServerState::start(bytes).map(drop)
    }),
    ("link", |t, bytes| {
        let links = vec![bytes];
        let view = ServerView {
            links,
            ..Default::default()
        };
        t.w.vps.list.follow(&t.w.vps.keys, &view, None).map(drop)
    }),
    ("let in", |t, bytes| t.w.server.clone().let_in(bytes)),
    ("server", |_, bytes| {
        ServerState::from_bytes(bytes).map(drop)
    }),
    ("saved list", |_, bytes| {
        DeviceList::from_own_database(bytes).map(drop)
    }),
    ("saved session key", |_, bytes| {
        SessionKey::from_secret_bytes(bytes).map(drop)
    }),
    ("saved device keys", |_, bytes| {
        DeviceKeys::from_secret_bytes(bytes).map(drop)
    }),
];

const SEALED: Label = Label::new("essorun/test/1");

/// The function that reads one kind of message.
fn reader(name: &str) -> Reads {
    let found = READERS.iter().find(|(other, _)| *other == name);
    found.expect("there is such a reader").1
}

impl Try {
    fn new() -> Self {
        Self::of(World::new())
    }

    fn of(w: World) -> Self {
        let session = Session::new(&w.vps, &["hello"]);
        Self {
            change: w.mac.make(Edit::NewMain),
            keys: session.keys(&w.phone.list),
            session,
            command: Id::random(),
            code: PairingCode::random(),
            new: w.office.known.clone(),
            w,
        }
    }

    /// One good message for each of the [`READERS`].
    fn good(&self) -> Vec<(&'static str, Vec<u8>)> {
        let (phone, vps) = (&self.w.phone, &self.w.vps);
        let command = Command {
            id: self.command.clone(),
            from: phone.signer(),
            to: vps.id().clone(),
            sent: NOW,
            lifetime_seconds: 600,
            request: Request::Status,
        };
        let answer = Answer {
            command: self.command.clone(),
            reply: Reply::Done,
        };
        let command = command.lock(&phone.keys.signing, &phone.list);
        let answer = answer.lock(&vps.keys.signing, &vps.list, phone.signer());
        let Session { key, .. } = &self.session;
        let state = lock(vps, key, Content::Info, 0, "hello");
        let words = &self.w.words;
        let first = Known {
            id: Id::random(),
            ..phone.known.clone()
        };
        let first = DeviceList::start(&first, &phone.keys.signing, words).unwrap();
        let (guest, signer) = (Id::random(), SigningKey::random().signer());
        let letter = self.change.letter_for(self.w.office.signer());
        vec![
            ("command", command.unwrap().to_bytes()),
            ("answer", answer.unwrap().to_bytes()),
            ("envelope", key.envelope().to_bytes()),
            ("entry", self.session.entries[0].to_bytes()),
            ("state of a session", state.to_bytes()),
            (
                "sealed",
                phone.known.device.receiver.lock(SEALED, b"hello").unwrap(),
            ),
            ("offer", self.new.offer(&self.code).unwrap()),
            (
                "welcome",
                Welcome::lock(&phone.list, &self.code, &self.new).unwrap(),
            ),
            ("letter", letter.unwrap().to_vec()),
            ("copy", self.change.copy().to_vec()),
            (
                "confirmation",
                vps.list.confirm(vps.id(), &vps.keys.signing),
            ),
            ("change", self.change.to_bytes()),
            ("first change", first.to_bytes()),
            ("link", self.change.link().to_bytes().to_vec()),
            (
                "let in",
                self.w
                    .server
                    .ask_to_be_let_in(words, &guest, signer)
                    .unwrap(),
            ),
            ("server", self.w.server.to_bytes()),
            ("saved list", phone.list.to_secret_bytes().to_vec()),
            ("saved session key", key.to_secret_bytes().to_vec()),
            ("saved device keys", phone.keys.to_secret_bytes().to_vec()),
        ]
    }
}

#[test]
fn cut_off_and_longer_messages_are_refused() {
    let t = Try::new();
    let messages = t.good();
    assert_eq!(messages.len(), READERS.len());
    for (name, good) in messages {
        let read = reader(name);
        assert_eq!(read(&t, &good), Ok(()), "{name}");
        for length in 0..good.len() {
            assert!(read(&t, &good[..length]).is_err(), "{name} {length}");
        }
        for extra in [0, 1, 0xff] {
            let mut longer = good.clone();
            longer.push(extra);
            assert!(read(&t, &longer).is_err(), "{name}");
        }
        let mut newer = good;
        newer[0] = 2;
        assert!(read(&t, &newer).is_err(), "{name}");
    }
}

/// For what has no test like this next to its code.
#[test]
fn a_single_changed_bit_is_noticed() {
    let t = Try::new();
    let names = ["envelope", "letter", "copy", "confirmation", "let in"];
    let messages = t.good().into_iter();
    for (name, good) in messages.filter(|(name, _)| names.contains(name)) {
        for place in 0..good.len() {
            let mut bad = good.clone();
            bad[place] ^= 1 << (place % 8);
            assert!(reader(name)(&t, &bad).is_err(), "{name} {place}");
        }
    }
}

#[test]
fn random_bytes_are_refused() {
    let t = Try::new();
    let mut noise = Noise(0);
    for &(name, read) in READERS {
        for round in 0..150 {
            let bytes = noise.message(400);
            // Keys are random, so any bytes of the right length are good ones.
            if (name, bytes.len()) == ("saved device keys", 65) {
                continue;
            }
            assert!(read(&t, &bytes).is_err(), "{name} {round}");
        }
    }
}

/// Attack h16.
#[test]
fn messages_that_are_far_too_long_are_refused() {
    let t = Try::new();
    let long = vec![1; 17 * 1024 * 1024];
    for &(name, read) in READERS {
        assert!(read(&t, &long).is_err(), "{name}");
    }
    // A length inside that lies.
    for name in ["change", "first change", "server", "saved list"] {
        let lie = [&[1][..], &[0xff; 200]].concat();
        assert_eq!(reader(name)(&t, &lie), Err(Refused::NotReadable));
    }
}

/// A known device with a bad program signs anything. This gets past the locks
/// and the signature, up to the code that reads the content.
#[test]
fn strange_content_with_a_good_signature_is_refused() {
    let t = Try::new();
    let mut noise = Noise(1_000_000);
    let (phone, vps) = (&t.w.phone, &t.w.vps);
    let letter = |label, from: &DeviceKeys, to: &Receiver, content: &[u8]| {
        let signed = [&to.to_bytes()[..], content].concat();
        let signature = from.signing.sign(label, &signed).to_bytes();
        let signer = from.signing.signer().to_bytes();
        let letter = [&signer[..], &signature, content].concat();
        to.lock(label, &letter).unwrap()
    };
    let own_id = vps.id().as_str().as_bytes();
    let session = t.session.id.as_str().as_bytes();
    let time = NOW.0.to_be_bytes();
    let lifetime = 600_u16.to_be_bytes();
    let head = phone.list.members();
    for round in 0..150 {
        let noise = noise.message(200);
        let mut content = noise.clone();
        if round % 3 == 0 {
            // Good fields at first, and then strange JSON.
            let name = head.name().to_bytes();
            content = [own_id, own_id, &time, &lifetime, &name, &noise].concat();
        }
        let label = Label::new("essorun/command/1");
        let command = letter(label, &phone.keys, &vps.known.device.receiver, &content);
        let bytes = [&[1], own_id, &command].concat();
        assert!(reader("command")(&t, &bytes).is_err(), "command {round}");

        let label = Label::new("essorun/answer/1");
        let answer = letter(label, &vps.keys, &phone.known.device.receiver, &content);
        assert!(reader("answer")(&t, &answer).is_err(), "answer {round}");

        // An entry and an envelope have their signature on the outside.
        let label = Label::new("essorun/entry/1");
        let key = t.session.key.envelope().key.to_bytes();
        let place = [session, &key, &[0; 8], &[1]].concat();
        let signed = [&place[..], &noise].concat();
        let signature = vps.keys.signing.sign(label, &signed).to_bytes();
        let entry = [&[1][..], &place, &signature, &noise].concat();
        assert!(reader("entry")(&t, &entry).is_err(), "entry {round}");

        let label = Label::new("essorun/envelope/1");
        let mut envelope = t.session.envelopes[0].to_bytes();
        let locked = phone.list.main().receiver.lock(label, &noise).unwrap();
        envelope.truncate(145);
        envelope.extend(locked);
        envelope.resize(325, 0);
        let signed = [&envelope[1..81], &envelope[145..]].concat();
        let signature = vps.keys.signing.sign(label, &signed).to_bytes();
        envelope[81..145].copy_from_slice(&signature);
        let refused = reader("envelope")(&t, &envelope);
        let inside = [Err(Refused::CannotOpen), Err(Refused::OtherPlace)];
        assert!(inside.contains(&refused), "envelope {round}: {refused:?}");

        let label = Label::new("essorun/list-confirmed/1");
        let content = [own_id, &noise].concat();
        let signature = vps.keys.signing.sign(label, &content).to_bytes();
        let confirmed = [&[1][..], &signature, &content].concat();
        // The machine can say any number, but never by chance that it has the
        // same list.
        let read = phone.list.check_confirmation(&confirmed);
        let same = read.is_ok_and(|(_, agreement)| agreement == Agreement::Same);
        assert!(!same, "confirmation {round}");

        // A link with good fields at first, and then anything.
        let label = Label::new("essorun/members/1");
        let good = t.change.link().to_bytes();
        let start = [
            0,
            97,
            CONTENT + 40,
            CONTENT + 176,
            CONTENT + 178,
            CONTENT + 615,
        ];
        let start = &good[97..start[round % 6].max(97)];
        let own = [start, &noise].concat();
        let signature = phone.keys.signing.sign(label, &own).to_bytes();
        let signer = phone.signer().to_bytes();
        let link = [&[1][..], &signer, &signature, &own].concat();
        assert!(reader("link")(&t, &link).is_err(), "link {round}");
        // And a change with a good link, and then anything.
        let length = (good.len() as u32).to_be_bytes();
        let change = [&[1][..], &length, good, &noise].concat();
        assert!(reader("change")(&t, &change).is_err(), "change {round}");
    }
}

/// The same for the two parts that only the other devices can open.
#[test]
fn a_strange_letter_or_copy_in_a_good_link_is_noticed() {
    let mut noise = Noise(4_000_000);
    let secret = [3; 32];
    for round in 0..30 {
        let mut w = World::new();
        let mut forged = Forged::of(&w.office.make(Edit::NewMain));
        forged.set_main(2, &secret);
        let noise = noise.message(200);
        match round % 2 {
            0 => {
                let mac = w.mac.known.device.receiver;
                forged.letters[0] = mac.lock(LETTER, &noise).unwrap();
            }
            _ => forged.copy = lock_copy(&secret, &noise),
        }
        let change = forged.sign(&w.office.keys.signing, None);
        w.server.apply(&change).unwrap();
        let news = w.mac.follow(&w.server).unwrap();
        assert_eq!(news.parts, Parts::BadFrom(w.office.signer()), "{round}");
    }
}

fn lock_copy(main: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let label = "essorun/list-copy/1";
    lock_shared(&derive(main, label), label, plain)
}

/// Good links and copies with a few changed bytes, from a computer that signs all
/// of it. What a device accepts can be saved and read back.
#[test]
fn changed_links_with_a_good_signature_never_panic() {
    let mut w = World::new();
    w.mac.change(&mut w.server, Edit::NewMain);
    let server = w.server.clone();
    for who in w.everybody() {
        who.follow(&server).unwrap();
    }
    let signing = &w.office.keys.signing;
    let good = Forged::of(&w.office.make(Edit::NewMain));
    let link = good.link.sign(signing, None);
    let secret = [3; 32];
    let mut of_copy = good.clone();
    of_copy.set_main(3, &secret);
    let copy = Copy {
        names: vec![([1; 16], "x".to_owned()); 3],
        keys: vec![([1; 24], [1; 32]); 3],
        for_words: vec![1; 80],
    };
    let mut noise = Noise(5_000_000);
    let mut accepted = 0;
    for round in 0..3_000 {
        let mut change = |bytes: &mut Vec<u8>| {
            for _ in 0..=noise.below(2) {
                let at = noise.below(bytes.len());
                match noise.below(4) {
                    0 => bytes[at] = noise.below(256) as u8,
                    1 => bytes[at] ^= 1 << noise.below(8),
                    2 => drop(bytes.remove(at)),
                    _ => bytes.insert(at, noise.below(256) as u8),
                }
            }
        };
        let who = [&w.mac, &w.vps][round % 2];
        let mut view = ServerView::default();
        let (new_link, new_copy);
        if round % 3 == 0 {
            // Only the copy, so that all devices get that far.
            let mut plain = copy.write();
            change(&mut plain);
            new_copy = lock_copy(&secret, &plain);
            of_copy.copy.clone_from(&new_copy);
            of_copy.fit();
            new_link = of_copy.link.sign(signing, None);
            view.copy = Some(&new_copy);
            view.letter = Some(&of_copy.letters[0]);
        } else {
            let mut content = link[97..].to_vec();
            change(&mut content);
            let label = Label::new("essorun/members/1");
            let signature = signing.sign(label, &content).to_bytes();
            let signer = signing.signer().to_bytes();
            new_link = [&[1][..], &signer, &signature, &content].concat();
        }
        view.links = vec![&new_link];
        if let Ok(followed) = who.list.follow(&who.keys, &view, None) {
            accepted += 1;
            if accepted % 20 == 0 {
                let saved = followed.list.to_secret_bytes();
                let read = DeviceList::from_own_database(&saved).unwrap();
                assert_eq!(read.to_secret_bytes(), saved);
            }
        }
    }
    assert!(accepted > 1_000, "{accepted}");
}

/// The same for somebody who saw the pairing code.
#[test]
fn strange_content_with_a_good_code_is_refused() {
    let t = Try::new();
    let mut noise = Noise(2_000_000);
    let code = code_bytes(&t.code.to_secret_text());
    let lock = |label: &str, plain: &[u8]| lock_shared(&derive(&code, label), label, plain);
    let id = t.w.vps.id().as_str().as_bytes();
    let DeviceId { signer, receiver } = t.w.vps.known.device;
    let person = [id, &signer.to_bytes(), &receiver.to_bytes()].concat();

    // First a good offer, to see that this test really gets that far.
    let good = [&person[..], &[2, 0, 3], b"mac"].concat();
    let read = |plain: &[u8]| reader("offer")(&t, &lock("essorun/offer/1", plain));
    assert_eq!(read(&good), Ok(()));
    for other in [1, 3] {
        let other = [&person[..], &[other, 0, 3], b"mac"].concat();
        assert_eq!(read(&other), Err(Refused::OtherKind));
    }
    for bad in [
        [&person[..], &[0, 0, 3], b"mac"].concat(),
        [&person[..], &[4, 0, 3], b"mac"].concat(),
        [&person[..], &[2, 0, 4], b"mac"].concat(),
        [&person[..], &[2, 0, 3], b"mac!"].concat(),
        [&person[..], &[2, 0, 2], &[0xff, 0xfe]].concat(),
        [id, &[0; 64], &[2, 0, 3], b"mac"].concat(),
    ] {
        assert_eq!(read(&bad), Err(Refused::NotReadable));
    }
    for round in 0..150 {
        let plain = noise.message(200);
        assert!(read(&plain).is_err(), "{round}");
        let after = [&person[..], &plain].concat();
        assert!(read(&after).is_err(), "{round}");
    }

    // The welcome: the hash of the offer, and the name of a link.
    let DeviceId { signer, receiver } = t.new.device;
    let offer = [
        t.new.id.as_str().as_bytes(),
        &signer.to_bytes(),
        &receiver.to_bytes(),
        &[2, 0, 6],
        b"office",
    ];
    let offer = hash("essorun/offer-hash/1", &offer.concat());
    let read = |plain: &[u8]| reader("welcome")(&t, &lock("essorun/welcome/1", plain));
    assert_eq!(read(&[&offer[..], &[7; 32]].concat()), Ok(()));
    for length in [0, 31, 33, 200] {
        let plain = [&offer[..], &noise.bytes(length)].concat();
        assert_eq!(read(&plain), Err(Refused::NotReadable), "{length}");
    }
    let other = read(&noise.bytes(64));
    assert_eq!(other, Err(Refused::OtherOffer));
}

/// The 16 bytes in the text of a code, read here once more in another way.
fn code_bytes(text: &str) -> Vec<u8> {
    let letters = "0123456789abcdefghjkmnpqrstvwxyz";
    let bits = text
        .chars()
        .filter(|letter| *letter != '-')
        .map(|letter| format!("{:05b}", letters.find(letter).unwrap()))
        .collect::<String>();
    (0..16)
        .map(|at| u8::from_str_radix(&bits[at * 8..at * 8 + 8], 2).unwrap())
        .collect()
}

#[test]
fn strange_text_is_refused() {
    let mut noise = Noise(3_000_000);
    for _ in 0..2000 {
        let bytes = noise.message(120);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(PairingCode::from_text(&text).is_err());
        assert!(RecoveryKey::from_words(&text).is_err());
        assert!(Signer::try_from(text.clone()).is_err());
        assert!(Receiver::try_from(text.clone()).is_err());
        assert!(Signature::try_from(text.clone()).is_err());
        // A name may be strange, but it can always be read back.
        if let Ok(name) = Name::new(&text) {
            assert_eq!(Name::new(name.as_str()), Ok(name));
        }
    }
}

#[test]
fn a_secret_is_never_shown() {
    let t = Try::of(World::called(LONG_NAMES));
    let phone = &t.w.phone;
    let secrets = [
        (format!("{:?}", phone.keys.signing), "SigningKey(secret)"),
        (format!("{:?}", phone.keys.lock), "LockKey(secret)"),
        (format!("{:?}", phone.keys), "DeviceKeys(secret)"),
        (format!("{:?}", t.session.key), "SessionKey(secret)"),
        (format!("{:?}", t.w.words), "RecoveryKey(secret)"),
        (format!("{:?}", t.code), "PairingCode(secret)"),
    ];
    for (shown, expected) in secrets {
        assert_eq!(shown, expected);
    }
    let shown = format!("{:?} {:?}", phone.list, t.keys);
    assert!(shown.contains("LockKey(secret)"));
    assert!(shown.contains("SessionKey(secret)"));
    // The names are private too.
    let changes = phone.list.changes_since(0);
    let shown = format!("{shown} {changes:?} {:?} {:?}", phone.known, t.new);
    assert!(shown.contains("Name(private)"));
    for name in LONG_NAMES {
        // With its quotes, because a random id can have the same letters.
        assert!(!shown.contains(&format!("{name:?}")), "{name}");
    }
}

/// The AVX-512 code of curve25519-dalek had a bug (RUSTSEC-2026-0620). Version
/// 4 uses it only with a nightly compiler, and 5.1.0 has the repair. This fails
/// when somebody builds for exactly such a processor, or goes back to 5.0.
#[test]
fn the_code_for_avx_512_is_not_used() {
    const { assert!(!cfg!(target_feature = "avx512ifma")) };
    let lock = include_str!("../../../../Cargo.lock");
    let versions = lock
        .split("[[package]]")
        .filter(|package| package.contains("name = \"curve25519-dalek\""))
        .filter_map(|package| package.split("version = \"").nth(1)?.split('"').next())
        .collect::<Vec<_>>();
    assert!(!versions.is_empty());
    for version in versions {
        let good = version == "4.1.3" || (version.starts_with("5.") && version != "5.0.0");
        assert!(good, "check RUSTSEC-2026-0620 for {version}");
    }
}
