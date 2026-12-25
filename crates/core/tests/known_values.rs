//! Standard test vectors and fixed examples of the Essorun formats.

use essorun_core::{
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::SessionEnvelope,
    id::Id,
    keys::{DeviceId, DeviceKeys, LockKey, SessionKey, Signer, SigningKey},
    members::{Change, Role, ServerState, ServerView},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
    recovery::RecoveryKey,
    sign::Label,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bytes(hex: &str) -> Vec<u8> {
    let digits = hex.split_whitespace().collect::<String>();
    (0..digits.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap())
        .collect()
}

mod standards {
    use super::*;

    /// RFC 8032, section 7.1, tests 1 to 3.
    #[test]
    fn ed25519() {
        use ed25519_dalek::Signer as _;
        for (secret, public, message, signature) in [
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155
                 5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            (
                "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
                "72",
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da
                 085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
            ),
            (
                "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "af82",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac
                 18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ] {
            let secret: [u8; 32] = bytes(secret).try_into().unwrap();
            let public: [u8; 32] = bytes(public).try_into().unwrap();
            let key = ed25519_dalek::SigningKey::from_bytes(&secret);
            let signed = key.sign(&bytes(message));
            assert_eq!(signed.to_bytes()[..], bytes(signature));
            let checked = key.verifying_key().verify_strict(&bytes(message), &signed);
            assert!(checked.is_ok());
            // Our own type is the same key.
            let own = SigningKey::from_secret_bytes(&secret).signer();
            assert_eq!(own.to_bytes(), public);
            assert_eq!(Signer::from_bytes(public), Ok(own));
        }
    }

    /// draft-irtf-cfrg-xchacha, appendix A.1.
    #[test]
    fn xchacha20_poly1305() {
        use chacha20poly1305::{
            KeyInit, XChaCha20Poly1305, XNonce,
            aead::{Aead, Payload},
        };
        let key: [u8; 32] = std::array::from_fn(|at| 0x80 + at as u8);
        let nonce: [u8; 24] = std::array::from_fn(|at| 0x40 + at as u8);
        let text = b"Ladies and Gentlemen of the class of '99: If I could offer you \
            only one tip for the future, sunscreen would be it.";
        let payload = Payload {
            msg: text,
            aad: &bytes("50515253c0c1c2c3c4c5c6c7"),
        };
        let locked = XChaCha20Poly1305::new(&key.into())
            .encrypt(&XNonce::from(nonce), payload)
            .unwrap();
        let expected = "
            bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb
            731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452
            2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9
            21f9664c97637da9768812f615c68b13b52e
            c0875924c1c7987947deafd8780acf49";
        assert_eq!(hex(&locked), hex(&bytes(expected)));
    }

    /// RFC 5869, appendix A.1 and A.3.
    #[test]
    fn hkdf_sha256() {
        for (salt, info, expected) in [
            (
                "000102030405060708090a0b0c",
                "f0f1f2f3f4f5f6f7f8f9",
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf
                 34007208d5b887185865",
            ),
            (
                "",
                "",
                "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d
                 9d201395faa4b61a96c8",
            ),
        ] {
            let salt = bytes(salt);
            let mut out = [0; 42];
            hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), &[0x0b; 22])
                .expand(&bytes(info), &mut out)
                .unwrap();
            assert_eq!(hex(&out), hex(&bytes(expected)));
        }
    }

    /// The example of `crypto_box`, which was made with libsodium.
    #[test]
    fn sealed_box() {
        let secret = "15b36cb00213373fb3fb03958fb0cc0012ecaca112fd249d3cf0961e311caac9";
        let public = "fb4cb34f74a928b79123333c1e63d991060244cda98affee14c3398c6d315574";
        let sealed = "
            95eb5bf05ada25ee51f4158201c261a00bfb1955a9176c8c7f1a62f299a32e54
            f6ebccc8ab9d2ce1b1d3710ba37d8db17aeeec0b78fc3d32b39b79ed96f18948
            c5a574b8e3f8eccc2f132408c21646f3aedae4a67fde4f77153b5458b8a6bd71
            2dd8365534c567ec";
        let secret: [u8; 32] = bytes(secret).try_into().unwrap();
        let opened = crypto_box::SecretKey::from(secret).unseal(&bytes(sealed));
        let expected = b"Lorem ipsum dolor sit amet, consectetur adipiscing elit.";
        assert_eq!(opened.unwrap(), expected);
        let receiver = LockKey::from_secret_bytes(&secret).receiver();
        assert_eq!(hex(&receiver.to_bytes()), public);
    }

    /// The public list of examples for BIP-39 with 32 bytes.
    #[test]
    fn bip39_words() {
        for (secret, words) in [
            (
                "0000000000000000000000000000000000000000000000000000000000000000",
                "abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                 abandon abandon abandon abandon abandon abandon abandon abandon abandon \
                 abandon abandon abandon abandon abandon art",
            ),
            (
                "8080808080808080808080808080808080808080808080808080808080808080",
                "letter advice cage absurd amount doctor acoustic avoid letter advice cage \
                 absurd amount doctor acoustic avoid letter advice cage absurd amount doctor \
                 acoustic bless",
            ),
            (
                "f585c11aec520db57dd353c69554b21a89b20fb0650966fa0a9d6f74fd989d8f",
                "void come effort suffer camp survey warrior heavy shoot primary clutch crush \
                 open amazing screen patrol group space point ten exist slush involve unfold",
            ),
        ] {
            let secret: [u8; 32] = bytes(secret).try_into().unwrap();
            let key = RecoveryKey::from_secret_bytes(&secret);
            assert_eq!(key.to_secret_words().as_str(), words);
            assert_eq!(RecoveryKey::from_words(words), Ok(key));
        }
    }
}

fn id(text: &str) -> Id {
    Id::try_from(text.to_owned()).unwrap()
}

fn device(number: u8) -> DeviceKeys {
    DeviceKeys {
        signing: SigningKey::from_secret_bytes(&[number; 32]),
        lock: LockKey::from_secret_bytes(&[number + 100; 32]),
    }
}

fn phone() -> DeviceKeys {
    device(1)
}
fn daemon() -> DeviceKeys {
    device(2)
}
fn mac() -> DeviceKeys {
    device(3)
}
fn machine() -> Id {
    id("vps0000000000001")
}
fn session() -> Id {
    id("sess000000000001")
}
fn mac_id() -> Id {
    id("mac0000000000001")
}
fn words() -> RecoveryKey {
    RecoveryKey::from_secret_bytes(&[7; 32])
}
fn code() -> PairingCode {
    PairingCode::from_text("0m2g-a185-0m2g-a185-0m2g-a185-0mem").unwrap()
}

fn command() -> Command {
    Command {
        id: id("cmd0000000000001"),
        from: phone().id().signer,
        to: machine(),
        sent: Moment(1_800_000_000_000),
        request: Request::Say {
            id: id("say0000000000001"),
            session: session(),
            text: "Fix the login bug".to_owned(),
        },
    }
}

fn answer() -> Answer {
    Answer {
        command: command().id,
        reply: Reply::Done,
    }
}

fn offer(kind: Kind) -> Offer {
    let (id, keys, name) = match kind {
        Kind::Device => (id("phne000000000001"), phone(), "Phone"),
        Kind::Machine => (machine(), daemon(), "Machine"),
    };
    Offer {
        id,
        device: keys.id(),
        kind,
        name: Name::new(name).unwrap(),
    }
}

fn guest() -> Known {
    Known {
        id: id("gvest00000000001"),
        device: device(7).id(),
        name: Name::new("Guest").unwrap(),
    }
}

fn text(name: &str) -> &'static str {
    include_str!("known_values.txt")
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(' ')?;
            (key == name).then_some(value)
        })
        .expect("the printed value is saved")
}

fn saved(name: &str) -> Vec<u8> {
    bytes(text(name))
}

fn base() -> DeviceList {
    DeviceList::from_own_database(&saved("BASE")).unwrap()
}

/// Regenerate after an intentional wire format change.
#[test]
#[ignore = "only prints"]
fn print_new_examples() {
    let print = |name: &str, data: &[u8]| println!("{name} {}", hex(data));
    let by = mac();
    let me = Known {
        id: mac_id(),
        device: by.id(),
        name: Name::new("Mac").unwrap(),
    };
    let words = words();
    let mut list = DeviceList::first(me, &words);
    Change::start(&mut list, &by.signing, &words).unwrap();
    let mut latest = None;
    for kind in [Kind::Device, Kind::Machine] {
        let state = list.check_members(ServerView::new(&[], None)).unwrap();
        list = list.with(kind, offer(kind).known(), &state).unwrap();
        latest = Some(Change::new(&mut list, &state, &by.signing, Some(&words)).unwrap());
    }
    let latest = latest.unwrap();
    let server = ServerState::start(&latest.to_bytes()).unwrap();
    let key = SessionKey::random(&list.main());
    print("BASE", &list.to_secret_bytes());
    print("CHECKPOINT", &latest.to_bytes());
    print(
        "COMMAND",
        &command().lock(&phone().signing, &list).unwrap().to_bytes(),
    );
    print(
        "ANSWER",
        &answer()
            .lock(&daemon().signing, &phone().lock.receiver())
            .unwrap()
            .to_bytes(),
    );
    let envelope = SessionEnvelope::lock(&key, &session(), &machine(), &daemon().signing).unwrap();
    print("ENVELOPE", &envelope.to_bytes());
    print("SESSION_KEY", &key.to_secret_bytes());
    for (name, kind, number, text) in [
        ("ENTRY", Content::Entry, 41, "hello"),
        ("INFO", Content::Info, 7, "ready"),
    ] {
        let place = Context {
            session: session(),
            number,
            kind,
        };
        print(
            name,
            &SealedEntry::lock(
                &place,
                text.as_bytes(),
                &key,
                &list.main(),
                &daemon().signing,
            )
            .unwrap()
            .to_bytes(),
        );
    }
    let code = code();
    for (name, kind) in [("MACHINE", Kind::Machine), ("DEVICE", Kind::Device)] {
        let offer = offer(kind);
        print(&format!("OFFER_{name}"), &offer.lock(&code).unwrap());
        let locked = Welcome::lock(&by.id().signer, &list, &code, &offer).unwrap();
        print(&format!("WELCOME_{name}"), &locked);
        if kind == Kind::Machine {
            let welcome = Welcome::open(&code, &offer, &daemon().lock, &locked)
                .unwrap()
                .user_agreed();
            print(
                "CONFIRMED",
                &welcome.list.confirm(&machine(), &daemon().signing),
            );
            println!("WELCOME_WORDS {}", Welcome::words(&offer, &locked));
        }
    }
    let checked = list.check_members(server.view(&[])).unwrap();
    print(
        "LET_IN",
        &checked.with_words(&words, guest().member()).unwrap(),
    );
    let mut next = list.without(&phone().id().signer, &checked).unwrap();
    let change = Change::new(&mut next, &checked, &by.signing, Some(&words)).unwrap();
    print("CHANGE", &change.to_bytes());
    print("NEXT_LIST", &next.to_secret_bytes());
    print(
        "SIGNATURE",
        &phone()
            .signing
            .sign(Label::new("essorun/test/1"), b"hello")
            .to_bytes(),
    );
    println!("MAIN_NAME {}", list.main().name());
    println!("SESSION_NAME {}", key.name());
    println!(
        "MAIN_PUBLIC {}",
        serde_json::to_string(&list.main()).unwrap()
    );
    println!("WORDS_SIGNER {}", words.signer());
    println!("CODE {}", *code.to_secret_text());
    println!("SLOT {}", code.slot().as_str());
    println!("OFFER_WORDS {}", offer(Kind::Machine).words());
    let DeviceId { signer, receiver } = phone().id();
    println!("SIGNER {signer}");
    println!("RECEIVER {receiver}");
}

fn paired(kind: Kind, name: &str) -> DeviceList {
    let keys = if kind == Kind::Machine {
        daemon()
    } else {
        phone()
    };
    let offer = offer(kind);
    let received = Offer::open(&code(), kind, &saved(&format!("OFFER_{name}"))).unwrap();
    assert_eq!(received, offer);
    let welcome = Welcome::open(
        &code(),
        &offer,
        &keys.lock,
        &saved(&format!("WELCOME_{name}")),
    )
    .unwrap()
    .user_agreed();
    assert_eq!(welcome.by, mac().id().signer);
    welcome.list
}

#[test]
fn a_command_from_version_1_opens() {
    let list = paired(Kind::Machine, "MACHINE");
    let locked = LockedCommand::from_bytes(&saved("COMMAND")).unwrap();
    let seen = &mut SeenInMemory::default();
    assert_eq!(
        locked.open(&daemon(), &machine(), &list, command().sent, seen),
        Ok(command())
    );
}

#[test]
fn an_answer_from_version_1_opens() {
    let locked = LockedAnswer::from_bytes(&saved("ANSWER"));
    assert_eq!(
        locked.open(&phone().lock, &base(), &machine(), &answer().command),
        Ok(answer())
    );
}

#[test]
fn a_session_from_version_1_opens() {
    let read = SessionEnvelope::from_bytes(&saved("ENVELOPE")).unwrap();
    assert_eq!(
        (read.session.clone(), read.first_entry, read.before),
        (session(), 0, None)
    );
    let signer = daemon().id().signer;
    let key = read
        .open(base().main_key().unwrap(), &machine(), &signer)
        .unwrap();
    assert_eq!(key.to_secret_bytes().as_slice(), saved("SESSION_KEY"));
    let entry = SealedEntry::from_bytes(&saved("ENTRY")).unwrap();
    assert_eq!(
        entry.open_entry(&key, &signer, &session(), 41),
        Ok(b"hello".to_vec())
    );
    let info = SealedEntry::from_bytes(&saved("INFO")).unwrap();
    let mut seen = 6;
    assert_eq!(
        info.open_info(&key, &signer, &session(), &mut seen),
        Ok(b"ready".to_vec())
    );
    assert_eq!(seen, 7);
}

#[test]
fn a_pairing_from_version_1_opens() {
    let base = base();
    for (kind, name) in [(Kind::Device, "DEVICE"), (Kind::Machine, "MACHINE")] {
        let read = paired(kind, name);
        assert_eq!(read.members(), base.members());
        assert_eq!(read.devices(), base.devices());
        assert_eq!(read.main(), base.main());
        assert_eq!(read.main_key().is_ok(), kind == Kind::Device);
    }
}

#[test]
fn a_change_from_version_1_opens() {
    let mut server = ServerState::start(&saved("CHECKPOINT")).unwrap();
    let base = base();
    let machine = paired(Kind::Machine, "MACHINE");
    let change = server.apply(&saved("CHANGE")).unwrap();
    let checked = base.check_members(server.view(&[])).unwrap();
    let (read, diff) = base
        .open_next(&mac(), &checked, change.list_for(&mac_id()).unwrap())
        .unwrap();
    assert_eq!(diff.by, mac().id().signer);
    assert_eq!(diff.removed, [offer(Kind::Device).known().member()]);
    assert_eq!(read.to_secret_bytes().as_slice(), saved("NEXT_LIST"));
    let checked = machine.check_members(server.view(&[])).unwrap();
    let (machine, _) = machine
        .open_next(
            &daemon(),
            &checked,
            change.list_for(&offer(Kind::Machine).id).unwrap(),
        )
        .unwrap();
    assert_eq!(machine.main(), read.main());
    let old = server.recovery().unwrap().restore(&words()).unwrap();
    assert_eq!(old.main_for(base.main().name()), base.main_key().ok());
}

#[test]
fn members_and_confirmations_look_the_same_forever() {
    let base = base();
    let mut server = ServerState::start(&saved("CHECKPOINT")).unwrap();
    let checked = base.check_members(server.view(&[])).unwrap();
    assert_eq!(
        checked.with_words(&words(), guest().member()).unwrap(),
        saved("LET_IN")
    );
    server.let_in(&saved("LET_IN")).unwrap();
    assert_eq!(
        server.role(&guest().device.signer),
        Some(Role::Recovered(&guest().id))
    );
    let confirmed = paired(Kind::Machine, "MACHINE").confirm(&machine(), &daemon().signing);
    assert_eq!(confirmed, saved("CONFIRMED"));
    assert_eq!(
        base.check_confirmation(&confirmed),
        Ok((machine(), Agreement::Same))
    );
}

#[test]
fn names_of_keys_and_words_to_compare_stay_the_same() {
    assert_eq!(base().main().name().to_string(), text("MAIN_NAME"));
    let key = SessionKey::from_secret_bytes(&saved("SESSION_KEY")).unwrap();
    assert_eq!(key.name().to_string(), text("SESSION_NAME"));
    assert_eq!(words().signer().to_string(), text("WORDS_SIGNER"));
    let offer = offer(Kind::Machine);
    assert_eq!(offer.words(), text("OFFER_WORDS"));
    assert_eq!(
        Welcome::words(&offer, &saved("WELCOME_MACHINE")),
        text("WELCOME_WORDS")
    );
    assert_eq!(code().slot().as_str(), text("SLOT"));
    assert_eq!(code().to_secret_text().as_str(), text("CODE"));
}

#[test]
fn keys_and_signatures_look_the_same_forever() {
    let phone = phone();
    let saved_keys = format!("01{}{}", "01".repeat(32), "65".repeat(32));
    assert_eq!(hex(&phone.to_secret_bytes()), saved_keys);
    let DeviceId { signer, receiver } = phone.id();
    assert_eq!(signer.to_string(), text("SIGNER"));
    assert_eq!(receiver.to_string(), text("RECEIVER"));
    let signature = phone.signing.sign(Label::new("essorun/test/1"), b"hello");
    assert_eq!(signature.to_bytes().as_slice(), saved("SIGNATURE"));
    assert_eq!(
        serde_json::to_string(&base().main()).unwrap(),
        text("MAIN_PUBLIC")
    );
}
