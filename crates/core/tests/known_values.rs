//! Known results: from the standards of the libraries, and of our own formats.
//!
//! What is saved with one version must open with every later one. So the fixed
//! examples in `known_values.txt` change only when a format changes on purpose.
//! They tell one story: a Mac, a phone and a machine. The machine is replaced,
//! and its session goes on.

use essorun_core::{
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Edit, Kind, Known, Parts},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::{KeyFor, Numbers, SessionEnvelope, SessionKeys},
    id::Id,
    keys::{DeviceId, DeviceKeys, LockKey, SessionKey, Signer, SigningKey},
    members::{LetIn, Role, ServerState},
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

fn mac() -> DeviceKeys {
    device(1)
}
fn old_vps() -> DeviceKeys {
    device(2)
}
fn phone() -> DeviceKeys {
    device(3)
}
fn vps() -> DeviceKeys {
    device(4)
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

fn known(text: &str, keys: &DeviceKeys, name: &str) -> Known {
    Known {
        id: id(text),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    }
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

fn offer() -> Offer {
    Offer {
        id: machine(),
        device: vps().id(),
        kind: Kind::Machine,
        name: Name::new("Büro").unwrap(),
    }
}

fn guest() -> LetIn {
    LetIn {
        id: id("gvest00000000001"),
        signer: device(9).id().signer,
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

fn list(name: &str) -> DeviceList {
    let bytes = saved(name);
    let list = DeviceList::from_own_database(&bytes).unwrap();
    assert_eq!(list.to_secret_bytes().as_slice(), bytes);
    list
}

fn server() -> ServerState {
    let bytes = saved("SERVER");
    let server = ServerState::from_bytes(&bytes).unwrap();
    assert_eq!(server.to_bytes(), bytes);
    server
}

fn vps_list() -> DeviceList {
    let offer = offer();
    let read = Offer::open(&code(), Kind::Machine, &saved("OFFER")).unwrap();
    assert_eq!(read.user_agreed(), offer);
    let welcome = Welcome::open(&code(), &offer, &saved("WELCOME"));
    let welcome = welcome.unwrap().user_agreed();
    let view = server();
    let joined = welcome.join(&vps(), &view.view(vps().id().signer, 0));
    joined.unwrap().list
}

/// `cargo test -p essorun-core --test known_values -- --ignored --nocapture`
#[test]
#[ignore = "only prints new examples"]
fn print_new_examples() {
    let print = |name: &str, data: &[u8]| println!("{name} {}", hex(data));
    let mac = mac();
    let owner = known("mac0000000000001", &mac, "Mac");
    let start = DeviceList::start(&owner, &mac.signing, &words()).unwrap();
    let mut server = ServerState::start(&start.to_bytes()).unwrap();
    let view = server.view(mac.id().signer, 0);
    let list = DeviceList::started(&start, None, &mac, &view);
    let mut list = list.unwrap().list;
    let install = |list: &mut DeviceList, server: &mut ServerState, edit: Edit<'_>| {
        let change = list.change(&mac.signing, edit).unwrap();
        server.apply(&change.to_bytes()).unwrap();
        let view = server.view(mac.id().signer, list.number());
        *list = list.follow(&mac, &view).unwrap().list;
        change
    };
    let entry = |list: &DeviceList, by: &DeviceKeys, key: &SessionKey, number, kind, text| {
        let place = Context {
            session: session(),
            number,
            kind,
        };
        let entry = SealedEntry::lock(&place, text, key, list, &by.signing);
        entry.unwrap().to_bytes()
    };

    let new = known("phne000000000001", &phone(), "Phone");
    install(&mut list, &mut server, Edit::Add(Kind::Device, &new));
    let old = known("vps0000000000001", &old_vps(), "Old VPS");
    install(&mut list, &mut server, Edit::Add(Kind::Machine, &old));
    let (by, new) = (old_vps(), KeyFor::NewSession);
    let (key, first) =
        SessionEnvelope::new_key(&list, &session(), &machine(), &by.signing, new).unwrap();
    print("FIRST", &first.to_bytes());
    print("FIRST_KEY", &key.to_secret_bytes());
    println!("SESSION_NAME {}", key.name());
    let hello = entry(&list, &by, &key, 0, Content::Entry, b"hello");
    print("ENTRY", &hello);

    let edit = Edit::Remove {
        signers: &[old_vps().id().signer],
        words: None,
    };
    install(&mut list, &mut server, edit);
    install(&mut list, &mut server, Edit::NewMain);
    install(&mut list, &mut server, Edit::Replace(&offer().known()));
    let by = vps();
    let numbers = Numbers { entry: 1, info: 3 };
    let purpose = KeyFor::Continue {
        last: &first,
        first: numbers,
    };
    let (key, second) =
        SessionEnvelope::new_key(&list, &session(), &machine(), &by.signing, purpose).unwrap();
    print("SECOND", &second.to_bytes());
    let again = entry(&list, &by, &key, 1, Content::Entry, b"again");
    print("LATER_ENTRY", &again);
    let ready = entry(&list, &by, &key, 7, Content::Info, b"ready");
    print("INFO", &ready);

    print("OFFER", &offer().lock(&code()).unwrap());
    let welcome = Welcome::lock(&list, &code(), &offer()).unwrap();
    print("WELCOME", &welcome);
    println!("OFFER_WORDS {}", offer().words());
    println!("WELCOME_WORDS {}", Welcome::words(&offer(), &welcome));
    println!("CODE {}", *code().to_secret_text());
    println!("SLOT {}", code().slot().as_str());

    let let_in = server.ask_to_be_let_in(&words(), &guest()).unwrap();
    print("LET_IN", &let_in);
    server.let_in(&let_in).unwrap();
    print("SERVER", &server.to_bytes());
    print("LIST", &list.to_secret_bytes());
    let view = server.view(phone().id().signer, 0);
    let welcome = Offer {
        id: id("phne000000000001"),
        device: phone().id(),
        kind: Kind::Device,
        name: Name::new("Phone").unwrap(),
    };
    let locked = Welcome::lock(&list, &code(), &welcome).unwrap();
    let opened = Welcome::open(&code(), &welcome, &locked).unwrap();
    let theirs = opened.user_agreed().join(&phone(), &view).unwrap().list;
    print("PHONE_LIST", &theirs.to_secret_bytes());
    println!("MAIN_NAME {}", list.main().name());
    let json = serde_json::to_string(&list.main()).unwrap();
    println!("MAIN_PUBLIC {json}");

    let locked = command().lock(&phone().signing, &theirs).unwrap();
    print("COMMAND", &locked.to_bytes());
    let to = phone().id().signer;
    let locked = answer().lock(&vps().signing, &list, to).unwrap();
    print("ANSWER", &locked.to_bytes());
    let confirmed = list.confirm(&machine(), &vps().signing);
    print("CONFIRMED", &confirmed);
    let change = install(&mut list, &mut server, Edit::NewMain);
    print("CHANGE", &change.to_bytes());

    let signature = mac.signing.sign(Label::new("essorun/test/1"), b"hello");
    print("SIGNATURE", &signature.to_bytes());
    let DeviceId { signer, receiver } = mac.id();
    println!("SIGNER {signer}");
    println!("RECEIVER {receiver}");
    let DeviceId { signer, receiver } = words().public();
    println!("WORDS_SIGNER {signer}");
    println!("WORDS_RECEIVER {receiver}");
}

/// Two session keys, from a machine and the one that took its place. Everybody
/// who may read it opens it, also the 24 words.
#[test]
fn a_session_from_version_1_opens() {
    let [first, second] = ["FIRST", "SECOND"].map(|name| {
        let envelope = SessionEnvelope::from_bytes(&saved(name)).unwrap();
        assert_eq!(envelope.to_bytes(), saved(name));
        envelope
    });
    assert_eq!((first.before, first.first), (None, Numbers::default()));
    let numbers = Numbers { entry: 1, info: 3 };
    assert_eq!((second.before, second.first), (Some(first.key), numbers));
    let key = SessionKey::from_secret_bytes(&saved("FIRST_KEY")).unwrap();
    assert_eq!(key.name(), first.key);
    assert_eq!(key.name().to_string(), text("SESSION_NAME"));

    let old = server().restore(&words()).unwrap();
    assert!(old.complete);
    let envelopes = [first, second];
    for list in [list("LIST"), list("PHONE_LIST"), old.list] {
        let keys = SessionKeys::new(&list, &machine(), &session(), &envelopes).unwrap();
        assert_eq!(keys.removed_machine(), None);
        for (number, name, text) in [(0, "ENTRY", "hello"), (1, "LATER_ENTRY", "again")] {
            let entry = SealedEntry::from_bytes(&saved(name)).unwrap();
            let read = keys.open_entry(&entry, number, &mut None);
            assert_eq!(read, Ok(text.into()));
        }
        let info = SealedEntry::from_bytes(&saved("INFO")).unwrap();
        assert_eq!(keys.open_info(&info, &mut None), Ok(b"ready".to_vec()));
        // Before the machine was replaced.
        let keys = SessionKeys::new(&list, &machine(), &session(), &envelopes[..1]);
        let keys = keys.unwrap();
        let removed = keys.removed_machine().unwrap();
        assert_eq!(removed.device, old_vps().id());
        assert_eq!(list.name_of(removed).as_str(), "Old VPS");
    }
}

#[test]
fn a_pairing_from_version_1_opens() {
    let offer = offer();
    assert_eq!(offer.words(), text("OFFER_WORDS"));
    let words = Welcome::words(&offer, &saved("WELCOME"));
    assert_eq!(words, text("WELCOME_WORDS"));
    assert_eq!(code().slot().as_str(), text("SLOT"));
    assert_eq!(code().to_secret_text().as_str(), text("CODE"));
    assert_eq!(vps_list().members(), list("LIST").members());
}

#[test]
fn a_command_and_an_answer_from_version_1_open() {
    let locked = LockedCommand::from_bytes(&saved("COMMAND")).unwrap();
    let (vps_list, seen) = (vps_list(), &mut SeenInMemory::default());
    let read = locked.open(&vps(), &machine(), &vps_list, command().sent, seen);
    assert_eq!(read, Ok(command()));
    let locked = LockedAnswer::from_bytes(&saved("ANSWER"));
    let phone_list = list("PHONE_LIST");
    let read = locked.open(&phone().lock, &phone_list, &machine(), &answer().command);
    assert_eq!(read, Ok(answer()));
}

#[test]
fn a_change_from_version_1_opens() {
    let (mut server, before) = (server(), list("PHONE_LIST"));
    server.apply(&saved("CHANGE")).unwrap();
    let view = server.view(phone().id().signer, before.number());
    let followed = before.follow(&phone(), &view).unwrap();
    assert_eq!((followed.parts, followed.refresh), (Parts::Good, false));
    let [change] = &followed.changes[..] else {
        panic!("one link")
    };
    assert_eq!(change.by, known("mac0000000000001", &mac(), "Mac"));
    assert!(change.new_main && followed.list.has_main_key());
    let vps_list = vps_list();
    let view = server.view(vps().id().signer, vps_list.number());
    let theirs = vps_list.follow(&vps(), &view).unwrap().list;
    assert_eq!(theirs.members(), followed.list.members());
    let old = server.restore(&words()).unwrap();
    assert!(old.complete && old.list == followed.list);
}

#[test]
fn whoever_was_let_in_with_version_1_may_read() {
    let server = server();
    let guest = guest();
    assert_eq!(server.role(guest.signer), Some(Role::LetIn(&guest.id)));
    assert_eq!(server.role(words().public().signer), Some(Role::Words));
    // A signature is always the same, so these bytes are too.
    let again = server.ask_to_be_let_in(&words(), &guest).unwrap();
    assert_eq!(again, saved("LET_IN"));
    let view = server.view(mac().id().signer, 0);
    let followed = list("LIST").follow(&mac(), &view).unwrap();
    assert_eq!(followed.let_in, Some(guest));
}

#[test]
fn keys_names_and_signatures_look_the_same_forever() {
    let mac = mac();
    let secret = format!("01{}{}", "01".repeat(32), "65".repeat(32));
    assert_eq!(hex(&mac.to_secret_bytes()), secret);
    let DeviceId { signer, receiver } = mac.id();
    assert_eq!(signer.to_string(), text("SIGNER"));
    assert_eq!(receiver.to_string(), text("RECEIVER"));
    let DeviceId { signer, receiver } = words().public();
    assert_eq!(signer.to_string(), text("WORDS_SIGNER"));
    assert_eq!(receiver.to_string(), text("WORDS_RECEIVER"));
    let signature = mac.signing.sign(Label::new("essorun/test/1"), b"hello");
    assert_eq!(signature.to_bytes().as_slice(), saved("SIGNATURE"));

    let list = list("LIST");
    assert_eq!(list.main().name().to_string(), text("MAIN_NAME"));
    let json = serde_json::to_string(&list.main()).unwrap();
    assert_eq!(json, text("MAIN_PUBLIC"));
    let confirmed = vps_list().confirm(&machine(), &vps().signing);
    assert_eq!(confirmed, saved("CONFIRMED"));
    let read = list.check_confirmation(&confirmed);
    assert_eq!(read, Ok((machine(), Agreement::Same)));
}
