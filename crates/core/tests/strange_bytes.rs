//! Everything that comes from outside can be anything. It is refused, and
//! nothing ever panics.

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use essorun_core::{
    Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::SessionEnvelope,
    id::Id,
    keys::{DeviceId, DeviceKeys, MainKey, Receiver, SessionKey, Signer},
    members::{Change, Members},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
    sign::{Label, Signature},
};
use sha2::{Digest, Sha256};

/// Bytes that look random but are the same in each run, so that a failed test
/// fails again.
struct Noise(u64);

impl Noise {
    fn bytes(&mut self, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while bytes.len() < length {
            self.0 += 1;
            bytes.extend_from_slice(&Sha256::digest(self.0.to_be_bytes()));
        }
        bytes.truncate(length);
        bytes
    }

    /// Something of any length up to `most`, often with a good first byte.
    fn message(&mut self, most: usize) -> Vec<u8> {
        let choice = self.bytes(4);
        let length = usize::from(u16::from_be_bytes([choice[0], choice[1]])) % (most + 1);
        let mut bytes = self.bytes(length);
        if let (Some(first), true) = (bytes.first_mut(), choice[2] % 4 != 0) {
            *first = 1;
        }
        bytes
    }
}

struct World {
    phone: DeviceKeys,
    tablet: DeviceKeys,
    daemon: DeviceKeys,
    machine: Id,
    words: RecoveryKey,
    /// The list of the phone and the tablet, with number 3.
    list: DeviceList,
    /// The next one, with a new main key.
    newer: DeviceList,
    session: SessionKey,
    command: Id,
    code: PairingCode,
    /// From the one that goes through the pairing.
    offer: Offer,
    new: DeviceKeys,
}

const NOW: Moment = Moment(1_800_000_000_000);

type Reads = fn(&World, &[u8]) -> Result<(), Refused>;

/// Every function that reads something from outside.
const READERS: &[(&str, Reads)] = &[
    ("command", |w, bytes| {
        let (known, seen) = (w.list.signers(), &mut SeenInMemory::default());
        LockedCommand::from_bytes(bytes)?
            .open(&w.daemon.lock, &w.machine, &known, NOW, seen)
            .map(drop)
    }),
    ("answer", |w, bytes| {
        LockedAnswer::from_bytes(bytes)
            .open(&w.phone.lock, &w.daemon.signing.signer(), &w.command)
            .map(drop)
    }),
    ("envelope", |w, bytes| {
        SessionEnvelope::from_bytes(bytes)?
            .open(w.main(), &w.machine, &w.daemon.signing.signer())
            .map(drop)
    }),
    ("entry", |w, bytes| {
        SealedEntry::from_bytes(bytes)?
            .open_entry(&w.session, &w.daemon.signing.signer(), &w.machine, 1)
            .map(drop)
    }),
    ("state of a session", |w, bytes| {
        SealedEntry::from_bytes(bytes)?
            .open_info(&w.session, &w.daemon.signing.signer(), &w.machine, 1)
            .map(drop)
    }),
    ("sealed", |w, bytes| {
        w.phone.lock.open(SEALED, bytes).map(drop)
    }),
    ("offer", |w, bytes| {
        Offer::open(&w.code, w.offer.kind, bytes).map(drop)
    }),
    ("welcome", |w, bytes| {
        Welcome::open(&w.code, &w.offer, &w.new.lock, bytes).map(drop)
    }),
    ("list for a machine", |w, bytes| {
        for_machine(&w.list).open_next(&w.daemon, bytes).map(drop)
    }),
    ("list for a device", |w, bytes| {
        w.list.open_next(&w.tablet, bytes).map(drop)
    }),
    ("confirmation", |w, bytes| {
        w.list.check_confirmation(bytes).map(drop)
    }),
    ("change", |w, bytes| {
        Change::open_next(&w.list.members().unwrap(), bytes).map(drop)
    }),
    ("first change", |_, bytes| {
        Change::open_start(bytes).map(drop)
    }),
    ("members", |w, bytes| w.list.check_members(bytes).map(drop)),
    ("first members", |_, bytes| Members::start(bytes).map(drop)),
    ("accepted members", |_, bytes| {
        Members::read_accepted(bytes).map(drop)
    }),
    ("backup", |w, bytes| {
        MainKey::restore(&w.words, bytes).map(drop)
    }),
    ("copy of the list", |w, bytes| {
        DeviceList::recover(w.newer.main_key().unwrap(), bytes).map(drop)
    }),
    ("older main key", |w, bytes| {
        w.newer.main_key().unwrap().open_older(bytes).map(drop)
    }),
    ("saved list", |_, bytes| {
        DeviceList::from_secret_bytes(bytes).map(drop)
    }),
    ("saved main key", |_, bytes| {
        MainKey::from_secret_bytes(bytes).map(drop)
    }),
    ("saved session key", |_, bytes| {
        SessionKey::from_secret_bytes(bytes).map(drop)
    }),
    ("saved device keys", |_, bytes| {
        DeviceKeys::from_secret_bytes(bytes).map(drop)
    }),
];

const SEALED: Label = Label::new("essorun/test/1");

fn sealed(w: &World, kind: Content) -> Vec<u8> {
    let place = Context {
        session: w.machine.clone(),
        number: 1,
        kind,
    };
    let main = w.list.main();
    SealedEntry::lock(&place, b"hello", &w.session, &main, &w.daemon.signing)
        .unwrap()
        .to_bytes()
}

/// What a machine knows of a list, written by hand.
fn for_machine(list: &DeviceList) -> DeviceList {
    let origin = &list.to_secret_bytes()[1..17];
    let main = list.main();
    let mut bytes = [&[1], origin, &list.number().to_be_bytes(), &[1]].concat();
    bytes.extend(main.epoch.to_be_bytes());
    bytes.extend(main.receiver.to_bytes());
    bytes.extend([0, list.devices().len() as u8]);
    for known in list.devices() {
        bytes.extend(entry_of(known));
    }
    DeviceList::from_secret_bytes(&bytes).unwrap()
}

/// Somebody in a list: id, signer, receiver, and the name with its length.
fn entry_of(known: &Known) -> Vec<u8> {
    let name = known.name.as_str().as_bytes();
    [
        known.id.as_str().as_bytes(),
        &known.device.signer.to_bytes(),
        &known.device.receiver.to_bytes(),
        &[0, name.len() as u8],
        name,
    ]
    .concat()
}

fn known(id: &Id, keys: &DeviceKeys, name: &str) -> Known {
    Known {
        id: id.clone(),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    }
}

/// The function that reads one kind of message.
fn reader(name: &str) -> Reads {
    let found = READERS.iter().find(|(other, _)| *other == name);
    found.expect("there is such a reader").1
}

impl World {
    fn new() -> Self {
        let [phone, tablet, daemon, new] = std::array::from_fn(|_| DeviceKeys::random());
        let (machine, words) = (Id::random(), RecoveryKey::random());
        let mut list = DeviceList::first(known(&Id::random(), &phone, "phone"), &words);
        for (kind, new) in [
            (Kind::Device, known(&Id::random(), &tablet, "tablet")),
            (Kind::Machine, known(&machine, &daemon, "vps")),
        ] {
            list = list.with(kind, new, &list.members().unwrap()).unwrap();
        }
        Self {
            newer: list.with_new_main(&list.members().unwrap()).unwrap(),
            session: SessionKey::random(&list.main()),
            command: Id::random(),
            code: PairingCode::random(),
            offer: Offer {
                id: Id::random(),
                device: new.id(),
                kind: Kind::Device,
                name: Name::new("new").unwrap(),
            },
            phone,
            tablet,
            daemon,
            machine,
            words,
            list,
            new,
        }
    }

    fn main(&self) -> &MainKey {
        self.list.main_key().unwrap()
    }

    fn change(&self) -> Change {
        let (server, words) = (self.list.members().unwrap(), Some(&self.words));
        Change::new(&self.list, &self.newer, &server, &self.phone.signing, words).unwrap()
    }

    /// One good message for each of the [`READERS`].
    fn good(&self) -> Vec<(&'static str, Vec<u8>)> {
        let (phone, daemon) = (&self.phone, &self.daemon);
        let command = Command {
            id: self.command.clone(),
            from: phone.signing.signer(),
            to: self.machine.clone(),
            sent: NOW,
            request: Request::Status,
        };
        let answer = Answer {
            command: self.command.clone(),
            reply: Reply::Done,
        };
        let command = command.lock(&phone.signing, &daemon.lock.receiver());
        let answer = answer.lock(&daemon.signing, &phone.lock.receiver());
        let session = Id::random();
        let envelope =
            SessionEnvelope::lock(&self.session, &session, &self.machine, &daemon.signing);
        let sealed_text = phone.lock.receiver().lock(SEALED, b"hello");
        let server = self.list.members().unwrap();
        let next = self.list.with(self.offer.kind, self.offer.known(), &server);
        let by = phone.signing.signer();
        let welcome = Welcome::lock(&by, &next.unwrap(), &self.code, &self.offer);
        let change = self.change();
        let list_for = |id: &Id| change.list_for(id).unwrap().to_vec();
        let confirmed = for_machine(&self.list).confirm(&self.machine, &daemon.signing);
        let members = change.members().to_vec();
        vec![
            ("command", command.unwrap().to_bytes()),
            ("answer", answer.unwrap().to_bytes()),
            ("envelope", envelope.unwrap().to_bytes()),
            ("entry", sealed(self, Content::Entry)),
            ("state of a session", sealed(self, Content::Info)),
            ("sealed", sealed_text.unwrap()),
            ("offer", self.offer.lock(&self.code).unwrap()),
            ("welcome", welcome.unwrap()),
            ("list for a machine", list_for(&self.machine)),
            ("list for a device", list_for(&self.list.devices()[1].id)),
            ("confirmation", confirmed),
            ("change", change.to_bytes()),
            ("first change", change.to_bytes()),
            ("members", members.clone()),
            ("first members", members.clone()),
            ("accepted members", members),
            ("backup", change.backup().unwrap().to_vec()),
            ("copy of the list", change.copy().to_vec()),
            ("older main key", change.older().unwrap().to_vec()),
            ("saved list", self.list.to_secret_bytes().to_vec()),
            ("saved main key", self.main().to_secret_bytes().to_vec()),
            ("saved session key", self.session.to_secret_bytes().to_vec()),
            ("saved device keys", phone.to_secret_bytes().to_vec()),
        ]
    }
}

#[test]
fn cut_off_and_longer_messages_are_refused() {
    let w = World::new();
    let messages = w.good();
    assert_eq!(messages.len(), READERS.len());
    for (name, good) in messages {
        let read = reader(name);
        assert_eq!(read(&w, &good), Ok(()), "{name}");
        for length in 0..good.len() {
            assert!(read(&w, &good[..length]).is_err(), "{name} {length}");
        }
        for extra in [0, 1, 0xff] {
            let mut longer = good.clone();
            longer.push(extra);
            assert!(read(&w, &longer).is_err(), "{name}");
        }
        let mut newer = good;
        newer[0] = 2;
        assert_eq!(read(&w, &newer), Err(Refused::UnknownVersion), "{name}");
    }
}

#[test]
fn random_bytes_are_refused() {
    let w = World::new();
    let mut noise = Noise(0);
    for &(name, read) in READERS {
        for round in 0..150 {
            let bytes = noise.message(400);
            // Keys are random, so any bytes of the right length are good ones.
            let any_is_good = [
                ("saved device keys", 65),
                ("saved main key", 41),
                ("saved session key", 73),
            ];
            if any_is_good.contains(&(name, bytes.len())) {
                continue;
            }
            assert!(read(&w, &bytes).is_err(), "{name} {round}");
        }
    }
}

/// A known device with a bad program signs anything. This gets past the locks
/// and the signature, up to the code that reads the content.
#[test]
fn strange_content_with_a_good_signature_is_refused() {
    let w = World::new();
    let mut noise = Noise(1_000_000);
    let letter = |label, from: &DeviceKeys, to: &Receiver, content: &[u8]| {
        let signed = [&to.to_bytes()[..], content].concat();
        let signature = from.signing.sign(label, &signed).to_bytes();
        let signer = from.signing.signer().to_bytes();
        let letter = [&signer[..], &signature, content].concat();
        to.lock(label, &letter).unwrap()
    };
    let (daemon, phone) = (w.daemon.lock.receiver(), w.phone.lock.receiver());
    let own_id = w.machine.as_str().as_bytes();
    let time = NOW.0.to_be_bytes();
    for round in 0..150 {
        let mut content = noise.message(200);
        if round % 3 == 0 {
            // Good fields at first, and then strange JSON.
            content = [own_id, own_id, &time, &content].concat();
        }
        let label = Label::new("essorun/command/1");
        let command = letter(label, &w.phone, &daemon, &content);
        let bytes = [&[1], own_id, &command].concat();
        assert!(reader("command")(&w, &bytes).is_err(), "command {round}");

        let label = Label::new("essorun/answer/1");
        let answer = letter(label, &w.daemon, &phone, &content);
        assert!(reader("answer")(&w, &answer).is_err(), "answer {round}");

        // An entry has its signature on the outside.
        let label = Label::new("essorun/entry/1");
        let key = w.session.name().to_bytes();
        let place = [own_id, &key, &[0, 0, 0, 0, 0, 0, 0, 1], &[1]].concat();
        let signed = [&place[..], &content].concat();
        let signature = w.daemon.signing.sign(label, &signed).to_bytes();
        let entry = [&[1][..], &place, &signature, &content].concat();
        assert!(reader("entry")(&w, &entry).is_err(), "entry {round}");

        let label = Label::new("essorun/list-confirmed/1");
        let signature = w.daemon.signing.sign(label, &content).to_bytes();
        let confirmed = [&[1][..], &signature, &content].concat();
        // The machine can say any number, but never by chance that it has the
        // same list.
        let read = w.list.check_confirmation(&confirmed);
        let same = read.is_ok_and(|(_, agreement)| agreement == Agreement::Same);
        assert!(!same, "confirmation {round}");

        // The server gets members with good fields at first.
        let members = w.list.members().unwrap();
        let four = [0, 0, 0, 0, 0, 0, 0, 4];
        let mut own = [four, four].concat();
        own.extend(members.main().to_bytes());
        own.extend(members.recovery().to_bytes());
        own.extend(&content);
        let label = Label::new("essorun/members/1");
        let signature = w.phone.signing.sign(label, &own).to_bytes();
        let signer = w.phone.signing.signer().to_bytes();
        let signed = [&[1][..], &signer, &signature, &own].concat();
        for name in ["members", "first members", "accepted members"] {
            assert!(reader(name)(&w, &signed).is_err(), "{name} {round}");
        }
        // And a change with good members, and then anything.
        let signed = w.change().members().to_vec();
        let length = (signed.len() as u32).to_be_bytes();
        let change = [&[1][..], &length, &signed, &content].concat();
        for name in ["change", "first change"] {
            assert!(reader(name)(&w, &change).is_err(), "{name} {round}");
        }

        if round % 3 == 1 {
            // The next number, for a machine, and then something strange.
            let origin = &w.list.to_secret_bytes()[1..17];
            let start = [&four[..], &[1, 0, 0, 0, 0, 0, 0, 0, 1]].concat();
            content = [origin, &start, &[8; 32], &content].concat();
        }
        let label = Label::new("essorun/device-list/1");
        let list = letter(label, &w.phone, &daemon, &content);
        let refused = reader("list for a machine")(&w, &list);
        assert!(refused.is_err(), "list {round}");
    }
}

/// The same for somebody who saw the pairing code.
#[test]
fn strange_content_with_a_good_code_is_refused() {
    let w = World::new();
    let mut noise = Noise(2_000_000);
    let text = w.code.to_secret_text();
    let code = code_bytes(&text);
    let lock = |label: &str, plain: &[u8]| {
        let mut key = [0; 32];
        hkdf::Hkdf::<Sha256>::new(None, &code)
            .expand(label.as_bytes(), &mut key)
            .unwrap();
        let payload = Payload {
            msg: plain,
            aad: label.as_bytes(),
        };
        let locked = XChaCha20Poly1305::new(&key.into())
            .encrypt(&XNonce::from([5; 24]), payload)
            .unwrap();
        [&[1][..], &[5; 24], &locked].concat()
    };
    let id = w.machine.as_str().as_bytes();
    let DeviceId { signer, receiver } = w.daemon.id();
    let person = [id, &signer.to_bytes(), &receiver.to_bytes()].concat();

    // First a good offer, to see that this test really gets that far.
    let good = [&person[..], &[2, 0, 3], b"mac"].concat();
    let read = |plain: &[u8]| reader("offer")(&w, &lock("essorun/offer/1", plain));
    assert_eq!(read(&good), Ok(()));
    for bad in [
        [&person[..], &[0, 0, 3], b"mac"].concat(),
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

    // The welcome: the hash of the offer, and a second lock.
    let new = entry_of(&w.offer.known());
    let offer = [&new[..80], &[2, 0, 3], b"new"].concat();
    let label = b"essorun/offer-hash/1";
    let hash = Sha256::digest([&[label.len() as u8][..], label, &offer].concat());
    let read = |plain: &[u8]| {
        let label = Label::new("essorun/welcome/1");
        let inner = w.offer.device.receiver.lock(label, plain).unwrap();
        let outer = [&hash[..], &inner].concat();
        reader("welcome")(&w, &lock("essorun/welcome/1", &outer))
    };
    let mac = [&person[..], &[0, 3], b"mac"].concat();
    // Who sent it, any origin, number 2, for a device, epoch 1 and a main key.
    let start = [
        &w.daemon.signing.signer().to_bytes()[..],
        id,
        &[0, 0, 0, 0, 0, 0, 0, 2, 2, 0, 0, 0, 0, 0, 0, 0, 1],
        &[8; 32],
    ]
    .concat();
    // No machines, no former ones, and the signer of the words.
    let end = [&[0, 0, 0, 0][..], &w.words.signer().to_bytes()].concat();
    let good = [&start[..], &[0, 2], &mac, &new, &end].concat();
    assert_eq!(read(&good), Ok(()));
    for bad in [
        // A list that says it is longer than it is, or that is too long.
        [&start[..], &[0, 3], &mac, &new, &end].concat(),
        [&start[..], &[0xff, 0xff], &mac, &new, &end].concat(),
        [&good[..], &[0]].concat(),
        start.clone(),
    ] {
        assert_eq!(read(&bad), Err(Refused::NotReadable));
    }
    for bad in [
        // Nobody at all, somebody twice, and without the new one.
        [&start[..], &[0, 0], &end].concat(),
        [&start[..], &[0, 2], &mac, &new, &[0, 1], &mac, &end[2..]].concat(),
        [&start[..], &[0, 1], &mac, &end].concat(),
    ] {
        assert_eq!(read(&bad), Err(Refused::BadList));
    }
    for round in 0..150 {
        let after = [&start[..], &noise.message(200)].concat();
        assert!(read(&after).is_err(), "{round}");
    }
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
    let w = World::new();
    let secrets = [
        (format!("{:?}", w.phone.signing), "SigningKey(secret)"),
        (format!("{:?}", w.phone.lock), "LockKey(secret)"),
        (format!("{:?}", w.phone), "DeviceKeys(secret)"),
        (format!("{:?}", w.main()), "MainKey(secret)"),
        (format!("{:?}", w.session), "SessionKey(secret)"),
        (format!("{:?}", w.words), "RecoveryKey(secret)"),
        (format!("{:?}", w.code), "PairingCode(secret)"),
    ];
    for (shown, expected) in secrets {
        assert_eq!(shown, expected);
    }
    assert!(format!("{:?}", w.list).contains("main: MainKey(secret)"));
}

/// The AVX-512 code of curve25519-dalek had a bug (RUSTSEC-2026-0620). Version
/// 4 uses it only with a nightly compiler, and 5.1.0 has the repair. This fails
/// when somebody builds for exactly such a processor, or goes back to 5.0.
#[test]
fn the_code_for_avx_512_is_not_used() {
    const { assert!(!cfg!(target_feature = "avx512ifma")) };
    let lock = include_str!("../../../Cargo.lock");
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
