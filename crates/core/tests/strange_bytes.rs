//! Untrusted formats reject incomplete and malformed input.

use essorun_core::{
    Refused,
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{DeviceList, Edit, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::{KeyFor, SessionEnvelope, SessionKeys},
    id::Id,
    keys::{DeviceKeys, MainKey, SessionKey, Signer},
    members::{Change, Members, ServerState, ServerView},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
    sign::Label,
};

struct Noise(u64);
impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self) -> Vec<u8> {
        let count = self.next() % 600;
        (0..count).map(|_| self.next() as u8).collect()
    }
}

fn known(keys: &DeviceKeys, name: &str) -> Known {
    Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    }
}

#[test]
fn cut_off_longer_and_random_messages_are_refused() {
    let [phone, daemon] = std::array::from_fn(|_| DeviceKeys::random());
    let words = RecoveryKey::random();
    let first = Change::start(known(&phone, "phone"), &phone.signing, &words).unwrap();
    let mut server = ServerState::start(&first.to_bytes()).unwrap();
    let old = first.accepted(server.head().name()).unwrap();
    let vps = known(&daemon, "vps");
    let machine = vps.id.clone();
    let edit = Change::new(&old, &phone.signing, Edit::Add(Kind::Machine, vps.clone())).unwrap();
    let head = server.apply(&edit.to_bytes()).unwrap();
    let packet = edit.to_bytes();
    let link = edit.members().to_bytes().to_vec();
    let list = edit.accepted(head).unwrap();
    let machine_view = list.for_machine();
    let session = Id::random();
    let (key, envelope) = SessionEnvelope::new_key(
        &machine_view,
        &session,
        &machine,
        &daemon.signing,
        KeyFor::New,
    )
    .unwrap();
    let keys =
        SessionKeys::new(&list, &machine, &session, std::slice::from_ref(&envelope)).unwrap();
    let entry = |kind| {
        SealedEntry::lock(
            &Context {
                session: session.clone(),
                number: 0,
                kind,
            },
            b"text",
            &key,
            &list.main(),
            &daemon.signing,
        )
        .unwrap()
        .to_bytes()
    };
    let code = PairingCode::random();
    let offer = Offer {
        id: machine.clone(),
        device: daemon.id(),
        kind: Kind::Machine,
        name: vps.name,
    };
    let command = Command {
        id: Id::random(),
        from: phone.id().signer,
        to: machine.clone(),
        sent: Moment(1_800_000_000_000),
        request: Request::Status,
    };
    let answer = Answer {
        command: command.id.clone(),
        reply: Reply::Done,
    };
    let sealed_label = Label::new("essorun/test/1");
    type Read<'a> = Box<dyn Fn(&[u8]) -> Result<(), Refused> + 'a>;
    let formats: Vec<(&str, Vec<u8>, Read<'_>)> = vec![
        (
            "command",
            command.lock(&phone.signing, &list).unwrap().to_bytes(),
            Box::new(|bytes| {
                LockedCommand::from_bytes(bytes)?
                    .open(
                        &daemon,
                        &machine,
                        &machine_view,
                        command.sent,
                        &mut SeenInMemory::default(),
                    )
                    .map(drop)
            }),
        ),
        (
            "answer",
            answer
                .lock(&daemon.signing, &machine_view, phone.id().signer)
                .unwrap()
                .to_bytes(),
            Box::new(|bytes| {
                LockedAnswer::from_bytes(bytes)
                    .open(&phone.lock, &list, &machine, &command.id)
                    .map(drop)
            }),
        ),
        (
            "envelope",
            envelope.to_bytes(),
            Box::new(|bytes| SessionEnvelope::from_bytes(bytes).map(drop)),
        ),
        (
            "entry",
            entry(Content::Entry),
            Box::new(|bytes| {
                keys.open_entry(&SealedEntry::from_bytes(bytes)?, 0, &mut None)
                    .map(drop)
            }),
        ),
        (
            "info",
            entry(Content::Info),
            Box::new(|bytes| {
                keys.open_info(&SealedEntry::from_bytes(bytes)?, 0, &mut None)
                    .map(drop)
            }),
        ),
        (
            "offer",
            offer.lock(&code).unwrap(),
            Box::new(|bytes| Offer::open(&code, Kind::Machine, bytes).map(drop)),
        ),
        (
            "welcome",
            Welcome::lock(&phone.id().signer, &list, &code, &offer).unwrap(),
            Box::new(|bytes| Welcome::open(&code, &offer, &daemon.lock, bytes).map(drop)),
        ),
        (
            "sealed",
            phone.id().receiver.lock(sealed_label, b"hello").unwrap(),
            Box::new(|bytes| phone.lock.open(sealed_label, bytes).map(drop)),
        ),
        (
            "confirmation",
            machine_view.confirm(&machine, &daemon.signing),
            Box::new(|bytes| list.check_confirmation(bytes).map(drop)),
        ),
        (
            "members",
            link.clone(),
            Box::new(|bytes| {
                old.check_members(ServerView::new(&[], bytes, None))
                    .map(drop)
            }),
        ),
        (
            "change",
            packet,
            Box::new(|bytes| {
                let start =
                    Change::start(known(&phone, "unrelated"), &phone.signing, &words).unwrap();
                let mut unrelated = ServerState::start(&start.to_bytes()).unwrap();
                unrelated.apply(bytes).map(drop)
            }),
        ),
        (
            "server",
            server.to_bytes(),
            Box::new(|bytes| ServerState::from_own_database(bytes).map(drop)),
        ),
        (
            "list",
            list.to_secret_bytes().to_vec(),
            Box::new(|bytes| DeviceList::from_own_database(bytes).map(drop)),
        ),
        (
            "main key",
            list.main_key().unwrap().to_secret_bytes().to_vec(),
            Box::new(|bytes| MainKey::from_secret_bytes(bytes).map(drop)),
        ),
        (
            "session key",
            key.to_secret_bytes().to_vec(),
            Box::new(|bytes| SessionKey::from_secret_bytes(bytes).map(drop)),
        ),
        (
            "device keys",
            phone.to_secret_bytes().to_vec(),
            Box::new(|bytes| DeviceKeys::from_secret_bytes(bytes).map(drop)),
        ),
    ];
    let mut noise = Noise(9);
    for (name, sample, read) in formats {
        if name != "change" {
            assert!(read(&sample).is_ok(), "{name}");
        }
        let lengths = [0, 1, sample.len() / 4, sample.len() / 2, sample.len() - 1];
        for length in lengths {
            assert!(read(&sample[..length]).is_err(), "{name} {length}");
        }
        for extra in [0, 1, 0xff] {
            let longer = [&sample[..], &[extra]].concat();
            assert!(read(&longer).is_err(), "{name}");
        }
        let mut newer = sample;
        newer[0] = 2;
        assert!(read(&newer).is_err(), "{name}");
        for _ in 0..150 {
            assert!(read(&noise.bytes()).is_err(), "{name}");
        }
    }
}

#[test]
fn signed_but_malformed_links_are_refused() {
    let key = DeviceKeys::random();
    let label = Label::new("essorun/members/2");
    let mut noise = Noise(101);
    for _ in 0..500 {
        let body = noise.bytes();
        let signature = key.signing.sign(label, &body).to_bytes();
        let bytes = [&[1][..], &key.id().signer.to_bytes(), &signature, &body].concat();
        assert!(Members::from_bytes(&bytes).is_err());
    }
}

#[test]
fn strange_text_is_refused_and_secrets_stay_out_of_debug() {
    for text in ["", "ééé", "abc", "\u{202e}", "abab-0", "xyzX"] {
        assert!(Id::try_from(text.to_owned()).is_err());
        assert!(PairingCode::from_text(text).is_err());
        assert!(RecoveryKey::from_words(text).is_err());
        assert!(Signer::try_from(text.to_owned()).is_err());
    }
    let keys = DeviceKeys::random();
    assert_eq!(format!("{keys:?}"), "DeviceKeys(secret)");
    assert_eq!(
        format!("{:?}", RecoveryKey::random()),
        "RecoveryKey(secret)"
    );
    assert_eq!(
        format!("{:?}", PairingCode::random()),
        "PairingCode(secret)"
    );
}

#[test]
fn the_code_for_avx_512_is_not_used() {
    assert!(!cfg!(target_feature = "avx512f"));
}
