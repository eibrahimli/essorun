//! Standard test vectors and fixed examples of the Essorun formats.

use essorun_core::{
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Edit, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::{KeyFor, SessionEnvelope, SessionKeys},
    id::Id,
    keys::{DeviceId, DeviceKeys, LockKey, SessionKey, Signer, SigningKey},
    members::{Change, Role, ServerState},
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

fn known(text: &str, number: u8, name: &str) -> Known {
    Known {
        id: id(text),
        device: device(number).id(),
        name: Name::new(name).unwrap(),
    }
}

fn machine() -> Id {
    id("vps0000000000001")
}
fn session() -> Id {
    id("sess000000000001")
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
        from: device(1).id().signer,
        to: machine(),
        sent: Moment(1_800_000_000_000),
        request: Request::Say {
            id: id("say0000000000001"),
            session: session(),
            text: "Fix the login bug".into(),
        },
    }
}

fn offer() -> Offer {
    Offer {
        id: machine(),
        device: device(4).id(),
        kind: Kind::Machine,
        name: Name::new("Machine").unwrap(),
    }
}

fn fixed(name: &str) -> &'static str {
    include_str!("known_values.txt")
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(' ')?;
            (key == name).then_some(value)
        })
        .unwrap()
}

fn saved(name: &str) -> Vec<u8> {
    bytes(fixed(name))
}

#[test]
#[ignore = "prints fixed examples"]
fn print_new_examples() {
    fn emit(name: &str, bytes: &[u8]) {
        println!("{name} {}", hex(bytes));
    }
    let mac = device(1);
    let daemon = device(2);
    let new_daemon = device(4);
    let first = Change::start(known("mac0000000000001", 1, "Mac"), &mac.signing, &words()).unwrap();
    let mut server = ServerState::start(&first.to_bytes()).unwrap();
    let mut list = first.accepted(server.head().name()).unwrap();
    let install = |before: &DeviceList, edit, server: &mut ServerState| {
        let change = Change::new(before, &mac.signing, edit).unwrap();
        let head = server.apply(&change.to_bytes()).unwrap();
        change.accepted(head).unwrap()
    };
    list = install(
        &list,
        Edit::Add(Kind::Machine, known("vps0000000000001", 2, "Old machine")),
        &mut server,
    );
    let (key, first) = SessionEnvelope::new_key(
        &list.for_machine(),
        &session(),
        &machine(),
        &daemon.signing,
        KeyFor::New,
    )
    .unwrap();
    let entry = |key, list: &DeviceList, signing, number, kind, text: &[u8]| {
        SealedEntry::lock(
            &Context {
                session: session(),
                number,
                kind,
            },
            text,
            key,
            &list.main(),
            signing,
        )
        .unwrap()
        .to_bytes()
    };
    emit("FIRST", &first.to_bytes());
    emit(
        "ENTRY",
        &entry(&key, &list, &daemon.signing, 0, Content::Entry, b"hello"),
    );
    list = install(
        &list,
        Edit::Remove {
            signers: &[daemon.id().signer],
            words: None,
        },
        &mut server,
    );
    list = install(&list, Edit::Rotate, &mut server);
    list = install(
        &list,
        Edit::Add(Kind::Machine, known("vps0000000000001", 4, "Machine")),
        &mut server,
    );
    let (key, second) = SessionEnvelope::new_key(
        &list.for_machine(),
        &session(),
        &machine(),
        &new_daemon.signing,
        KeyFor::Continue {
            last: &first,
            first_entry: 1,
        },
    )
    .unwrap();
    emit("SECOND", &second.to_bytes());
    emit(
        "LATER_ENTRY",
        &entry(
            &key,
            &list,
            &new_daemon.signing,
            1,
            Content::Entry,
            b"again",
        ),
    );
    emit(
        "INFO",
        &entry(&key, &list, &new_daemon.signing, 7, Content::Info, b"ready"),
    );
    let offer = offer();
    emit("OFFER", &offer.lock(&code()).unwrap());
    let welcome = Welcome::lock(&mac.id().signer, &list, &code(), &offer).unwrap();
    emit("WELCOME", &welcome);
    println!("WELCOME_WORDS {}", Welcome::words(&offer, &welcome));
    println!("OFFER_WORDS {}", offer.words());
    let checked = list.check_members(server.view(list.number())).unwrap();
    let grant = checked
        .with_words(&words(), &id("gvest00000000001"), device(7).id().signer)
        .unwrap();
    server.let_in(&grant).unwrap();
    emit("LET_IN", &grant);
    emit("SERVER", &server.to_bytes());
    emit("LIST", &list.to_secret_bytes());
    emit(
        "COMMAND",
        &command().lock(&mac.signing, &list).unwrap().to_bytes(),
    );
    let answer = Answer {
        command: command().id,
        reply: Reply::Done,
    };
    emit(
        "ANSWER",
        &answer
            .lock(&new_daemon.signing, &list.for_machine(), mac.id().signer)
            .unwrap()
            .to_bytes(),
    );
    emit(
        "CONFIRMED",
        &list.for_machine().confirm(&machine(), &new_daemon.signing),
    );
    emit(
        "SIGNATURE",
        &mac.signing
            .sign(Label::new("essorun/test/1"), b"hello")
            .to_bytes(),
    );
    let DeviceId { signer, receiver } = mac.id();
    println!("SIGNER {signer}");
    println!("RECEIVER {receiver}");
    println!("WORDS_SIGNER {}", words().signer());
    println!("WORDS_RECEIVER {}", words().public().receiver);
    println!("PAIRING_SLOT {}", code().slot());
}

#[test]
fn fixed_history_reads_both_keys_and_the_words() {
    let list = DeviceList::from_own_database(&saved("LIST")).unwrap();
    let server = ServerState::from_own_database(&saved("SERVER")).unwrap();
    assert_eq!(list.to_secret_bytes().as_slice(), saved("LIST"));
    assert_eq!(server.to_bytes(), saved("SERVER"));
    assert_eq!(
        server.role(&device(7).id().signer),
        Some(Role::Recovered(&id("gvest00000000001")))
    );
    assert_eq!(
        list.history_signers(&machine()).collect::<Vec<_>>(),
        [device(2).id().signer, device(4).id().signer]
    );
    let first = SessionEnvelope::from_bytes(&saved("FIRST")).unwrap();
    let second = SessionEnvelope::from_bytes(&saved("SECOND")).unwrap();
    let envelopes = [first, second];
    assert_eq!(envelopes[0].to_bytes(), saved("FIRST"));
    assert_eq!(envelopes[1].to_bytes(), saved("SECOND"));
    let restored = server.restore(&words()).unwrap();
    for keys in [
        SessionKeys::new(&list, &machine(), &session(), &envelopes).unwrap(),
        restored
            .session_keys(&machine(), &session(), &envelopes)
            .unwrap(),
    ] {
        assert!(keys.from_removed_machine());
        for (number, name, text) in [(0, "ENTRY", b"hello"), (1, "LATER_ENTRY", b"again")] {
            let entry = SealedEntry::from_bytes(&saved(name)).unwrap();
            assert_eq!(
                keys.open_entry(&entry, number, &mut None),
                Ok(text.to_vec())
            );
        }
        let info = SealedEntry::from_bytes(&saved("INFO")).unwrap();
        assert_eq!(keys.open_info(&info, 7, &mut None), Ok(b"ready".to_vec()));
    }
}

#[test]
fn fixed_commands_answers_pairing_and_confirmations_open() {
    let list = DeviceList::from_own_database(&saved("LIST")).unwrap();
    let daemon = device(4);
    let lock = LockedCommand::from_bytes(&saved("COMMAND")).unwrap();
    assert_eq!(
        lock.open(
            &daemon,
            &machine(),
            &list.for_machine(),
            command().sent,
            &mut SeenInMemory::default()
        ),
        Ok(command())
    );
    let answer = LockedAnswer::from_bytes(&saved("ANSWER"));
    assert_eq!(
        answer
            .open(&device(1).lock, &list, &machine(), &command().id)
            .unwrap()
            .reply,
        Reply::Done
    );
    assert_eq!(
        list.check_confirmation(&saved("CONFIRMED")),
        Ok((machine(), Agreement::Same))
    );
    let offer = Offer::open(&code(), Kind::Machine, &saved("OFFER")).unwrap();
    assert_eq!(offer.words(), fixed("OFFER_WORDS"));
    let offer = offer.user_agreed();
    assert_eq!(
        Welcome::words(&offer, &saved("WELCOME")),
        fixed("WELCOME_WORDS")
    );
    let welcome = Welcome::open(&code(), &offer, &daemon.lock, &saved("WELCOME"))
        .unwrap()
        .user_agreed();
    assert_eq!(welcome.list, list.for_machine());
    let signer = SigningKey::from_secret_bytes(&[1; 32]).signer();
    assert_eq!(signer.to_string(), fixed("SIGNER"));
    assert_eq!(device(1).id().receiver.to_string(), fixed("RECEIVER"));
    assert_eq!(words().signer().to_string(), fixed("WORDS_SIGNER"));
    assert_eq!(
        words().public().receiver.to_string(),
        fixed("WORDS_RECEIVER")
    );
    assert_eq!(code().slot().as_str(), fixed("PAIRING_SLOT"));
    let signature = device(1)
        .signing
        .sign(Label::new("essorun/test/1"), b"hello");
    assert_eq!(signature.to_bytes().as_slice(), saved("SIGNATURE"));
}
