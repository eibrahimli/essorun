//! Values that never change.
//!
//! The first part comes from the standards, and checks that the libraries do
//! what everybody else does. The second part holds one example of each format
//! of Essorun. When such a test fails, a new version can no longer open what an
//! older one saved. Then the format needs a new version byte and label, and the
//! old example stays.

use essorun_core::{
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedAnswer, LockedCommand, SeenInMemory},
    devices::{Agreement, DeviceList, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::SessionEnvelope,
    id::Id,
    keys::{DeviceId, DeviceKeys, LockKey, MainKey, SessionKey, Signer, SigningKey},
    members::{Change, Member, Members, Role},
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

/// Everything below is made from these simple keys, which are used nowhere else.
fn id(text: &str) -> Id {
    Id::try_from(text.to_owned()).unwrap()
}

fn device(number: u8) -> DeviceKeys {
    DeviceKeys {
        signing: SigningKey::from_secret_bytes(&[number; 32]),
        lock: LockKey::from_secret_bytes(&[number + 100; 32]),
    }
}

const PHONE: u8 = 1;
const DAEMON: u8 = 2;
const MAC: u8 = 3;

fn main_key(epoch: u8) -> MainKey {
    let saved = [&[1, 0, 0, 0, 0, 0, 0, 0, epoch][..], &[50 + epoch; 32]].concat();
    MainKey::from_secret_bytes(&saved).unwrap()
}

fn session_key() -> SessionKey {
    let main = main_key(1).public().receiver.to_bytes();
    let saved = [&[1, 0, 0, 0, 0, 0, 0, 0, 1][..], &main, &[9; 32]].concat();
    SessionKey::from_secret_bytes(&saved).unwrap()
}

fn sealed(number: u64, kind: Content, text: &str) -> SealedEntry {
    let place = Context {
        session: id("sess000000000001"),
        number,
        kind,
    };
    let (key, main) = (session_key(), main_key(1).public());
    SealedEntry::lock(
        &place,
        text.as_bytes(),
        &key,
        &main,
        &device(DAEMON).signing,
    )
    .unwrap()
}

fn command() -> Command {
    Command {
        id: id("cmd0000000000001"),
        from: device(PHONE).signing.signer(),
        to: id("vps0000000000001"),
        sent: Moment(1_800_000_000_000),
        request: Request::Say {
            id: id("say0000000000001"),
            session: id("sess000000000001"),
            text: "Fix the login bug".to_owned(),
        },
    }
}

fn answer() -> Answer {
    Answer {
        command: id("cmd0000000000001"),
        reply: Reply::Done,
    }
}

fn envelope() -> SessionEnvelope {
    let (session, machine) = (id("sess000000000001"), id("vps0000000000001"));
    let signing = &device(DAEMON).signing;
    SessionEnvelope::lock(&session_key(), &session, &machine, signing).unwrap()
}

fn words() -> RecoveryKey {
    RecoveryKey::from_secret_bytes(&[7; 32])
}

/// 16 times the byte 5. Computed with a second program, from the description.
const CODE: &str = "0m2g-a185-0m2g-a185-0m2g-a185-0mem";
const SLOT: &str = "q0krswq5xwtweq5s";

fn code() -> PairingCode {
    PairingCode::from_text(CODE).unwrap()
}

fn known(number: u8, name: &str) -> Known {
    Known {
        id: id(&format!("kept000000000{number:03}")),
        device: device(number).id(),
        name: Name::new(name).unwrap(),
    }
}

fn offer(kind: Kind) -> Offer {
    let Known { id, device, name } = known(PHONE, "Büro");
    Offer {
        id,
        device,
        kind,
        name,
    }
}

const TABLET: u8 = 9;

/// A list of people as it is written: how many, and then id, signer, receiver
/// and the name with its length.
fn people(list: &[Known]) -> Vec<u8> {
    let mut bytes = vec![0, list.len() as u8];
    for known in list {
        let name = known.name.as_str().as_bytes();
        bytes.extend(known.id.as_str().as_bytes());
        bytes.extend(known.device.signer.to_bytes());
        bytes.extend(known.device.receiver.to_bytes());
        bytes.extend([0, name.len() as u8]);
        bytes.extend(name);
    }
    bytes
}

/// List 6, written by hand, as a device or a machine saves it. The devices are
/// the Mac and the tablet, and there is one machine and one former one.
fn list_before(kind: Kind) -> DeviceList {
    let start = [&[1][..], b"f1rst00000000001", &[0, 0, 0, 0, 0, 0, 0, 6]].concat();
    let epoch = [0, 0, 0, 0, 0, 0, 0, 2];
    let devices = people(&[known(MAC, "MacBook"), known(TABLET, "tablet")]);
    let saved = match kind {
        Kind::Machine => {
            let main = main_key(2).public().receiver.to_bytes();
            [&start[..], &[1], &epoch, &main, &devices].concat()
        }
        Kind::Device => {
            let old = device(8).signing.signer().to_bytes();
            let words = words().signer().to_bytes();
            let machines = people(&[known(DAEMON, "vps")]);
            let former = [&[0, 1], &b"kept000000000008"[..], &old, &[0, 3], b"old"].concat();
            let own = [&machines[..], &former, &words].concat();
            [&start[..], &[2], &epoch, &[52; 32], &devices, &own].concat()
        }
    };
    let list = DeviceList::from_secret_bytes(&saved).unwrap();
    assert_eq!(hex(&list.to_secret_bytes()), hex(&saved));
    list
}

/// The Mac adds the phone, as a device or as a machine.
fn list(kind: Kind) -> DeviceList {
    let before = list_before(Kind::Device);
    let server = before.members().unwrap();
    before.with(kind, offer(kind).known(), &server).unwrap()
}

/// Lets a new phone in with the 24 words.
fn let_in() -> Vec<u8> {
    let new = Member {
        id: id("gvest00000000001"),
        signer: device(7).signing.signer(),
    };
    let server = list_before(Kind::Device).members().unwrap();
    server.with_words(&words(), new).unwrap()
}

/// Makes new examples, for a new version of a format:
/// `cargo test -p essorun-core --test known_values -- --ignored --nocapture`
#[test]
#[ignore = "only prints"]
fn print_new_examples() {
    let print = |name: &str, bytes: &[u8]| println!("const {name}: &str = \"{}\";", hex(bytes));
    let (phone, daemon, mac) = (device(PHONE), device(DAEMON), device(MAC));
    print("ENTRY", &sealed(41, Content::Entry, "hello").to_bytes());
    print("INFO", &sealed(7, Content::Info, "ready").to_bytes());
    let locked = command().lock(&phone.signing, &daemon.lock.receiver());
    print("COMMAND", &locked.unwrap().to_bytes());
    let locked = answer().lock(&daemon.signing, &phone.lock.receiver());
    print("ANSWER", &locked.unwrap().to_bytes());
    print("ENVELOPE", &envelope().to_bytes());
    for (name, kind) in [("MACHINE", Kind::Machine), ("DEVICE", Kind::Device)] {
        let offer = offer(kind);
        print(&format!("OFFER_{name}"), &offer.lock(&code()).unwrap());
        let by = mac.signing.signer();
        let locked = Welcome::lock(&by, &list(kind), &code(), &offer).unwrap();
        print(&format!("WELCOME_{name}"), &locked);
        if kind == Kind::Machine {
            let words = Welcome::words(&offer, &locked);
            println!("const WELCOME_WORDS: &str = \"{words}\";");
        }
    }
    // The Mac takes the tablet out of the list. The new main key is random, so
    // the new list is a part of the example.
    let before = list_before(Kind::Device);
    let server = before.members().unwrap();
    let gone = device(TABLET).signing.signer();
    let next = before.without(&gone, &server).unwrap();
    print("NEXT_LIST", &next.to_secret_bytes());
    let change = Change::new(&before, &next, &server, &mac.signing, Some(&words()));
    print("CHANGE", &change.unwrap().to_bytes());
    print("LET_IN", &let_in());
    let machine = list_before(Kind::Machine);
    let confirmed = machine.confirm(&id("kept000000000002"), &daemon.signing);
    print("CONFIRMED", &confirmed);
    let signature = phone.signing.sign(Label::new("essorun/test/1"), b"hello");
    print("SIGNATURE", &signature.to_bytes());
    let DeviceId { signer, receiver } = phone.id();
    println!("const SIGNER: &str = \"{signer}\";");
    println!("const RECEIVER: &str = \"{receiver}\";");
    let main = serde_json::to_string(&main_key(2).public()).unwrap();
    println!("const MAIN_PUBLIC: &str = r#\"{main}\"#;");
    let text = |name: &str, text: String| println!("const {name}: &str = \"{text}\";");
    text("MAIN_NAME", main_key(2).public().name().to_string());
    text("SESSION_NAME", session_key().name().to_string());
    text("WORDS_SIGNER", words().signer().to_string());
    text("OFFER_WORDS", offer(Kind::Machine).words());
}

const ENTRY: &str = "
    01736573733030303030303030303030310000000000000001c5e15333b5ac24bc00000000000000
    290159a8a17279cf40626ec2a31ff9fe8d30e7732b563adc022c9d2e6f8781252cacfb865458e93f
    44a56ac9f42e5a2a6a2a66010f76569a40a62b56e82bfa250505017933baceaf689aed1d40ec9dc2
    35eb4573ca011949a7d4cc9f20ab783cf3704309a765e8ba50c6f7e2386d8256";
const INFO: &str = "
    01736573733030303030303030303030310000000000000001c5e15333b5ac24bc00000000000000
    07026cc5f9fc1c36eb1f57370c89a446bd086f3eac35338bd467a17cc663a64aacf748866fe8d7d6
    d8d411782fdf980d11e885155df6655b46a5c7e00c1db7cb760101b04cc15af590a3414319cf5245
    b82edfd9cab3bb2ce0f7b15c93681d304e988cafacafd5636b480d98562fbe2e";
const COMMAND: &str = "
    017670733030303030303030303030303101a2eecc26c208b7d424df1119ca4efaf893ec9f7201af
    e9225931a262e3a99b00706c798ca02b46ed3bb46b7a56b6ad0cf3ba31eb96fb0aa3e024818b05e9
    d19b5abe911cb4fabb73597b7cbe891e282e28aaa2de26fcd01006b685931f5b211ed8e5d512e094
    1ed9f77acadc7ada8994303d87f35ce0c23851ead1f5b0dbc94945db418ce724ac358a3f5bec73ae
    1424387564db3f9abd36ef6652a197271b915729d8b556c4eb87361e44a371fff3a196594c24ae70
    88a8f6cc68d5a48a9a84c47cdfcab0b7e9521d4a51d0c87129e3fb03a46280885a87b4d1d446dc97
    61fd8672364469f1f18f4fe1d028f0f18fc0d122c05f34c76133460c3a63487f59341173d60efbf5
    7f70a4886c";
const ANSWER: &str = "
    0104741dbd751ab02ba6fd20cf52897039a1823228d830d633f0097d0c6c44904d41213dd8cd60aa
    8e3df44d351c31eac4d8be0a57bb3148747321bc796d1a688efa2e89cfd7f0bf6bcd826f174940f9
    509dfcca8b1c534af072d19e5ca8cb4681ff776ae811122ff12181840c4a74b9ef85568e57141e1c
    3ad20eff9428e7f7b3969d65d879801959b8b9af1ad0ba79ef38b0cb0e89fcd59ec1736961367163
    0c37f19aad2c8a7dd7099e3fba3aed96e163689214154ead";
const ENVELOPE: &str = "
    01736573733030303030303030303030317670733030303030303030303030303100000000000000
    01be4bcd3e0713e06c0000000000000001c5e15333b5ac24bcfb9b7c3ab9d3db3cc1ac6b803ae6cf
    b473631e62ab86bc4f0145a7b4e10c146abf23e74de8ced3ba288ffae53ab010df51da1dd7540b61
    43d7b0034be93b040001d6816b28c9944f6d984e2d4be87d1a954f33cb0ab1c6988bb873fe0f45db
    760f428beb5bb616e510b961422bf7a2f9086f13eca756042a35cd64dced9b6600191d267678c56a
    4593e7319fbb80b13aa47c3016ca32f19a793629aeef6567b7df0a475897631559c9951bd945cf65
    59edd3e9be79dc91b8ef2f285d9f7d8430e5838fc395379e2b287466b180ff743f8e475f5850980c
    6cf2cd139dcf2ca08ae743fe63";
const OFFER_MACHINE: &str = "
    01d3d05cbb4524e695397c9145673092b6d5f06407fc0375d6fa3c5133e1d7cb9206b1f9e02ad48e
    676c99d2cb100c01cd95e92798b320b6e64e4449bbc42480d23d3d855279d7fffe702569114e60ff
    8e50c163b9b4108bdf4b450ada08f0105c357832d5587522ec83d90feceebcff8e208f190ef6ac35
    06604db75ad61b7e6e";
const WELCOME_MACHINE: &str = "
    01c6748a0fb0ce863dbc6b5bf61dfcfe77f9510eebb1c609a2d08d570609da44ef201ec003f5c2e6
    21510c272eb9a0c1737a2bf1e7157fd8686d75bce4a7a895394c3a5ea8a5a41f3e29ee078adeb7db
    c0deb10ca4b3dedc7952b21ad7d50367a72add29f1c42c22481426554576c36e25186e6c8736d36a
    48cf356b85aec9acb3be99184630446cc30480f97f5178e7c5044ef47255a4fe04cc87f318fff8ea
    72381bfa9eb4d908a146f44fe38fb56d72e0f3b21c3ace78371ed8dae74d86a3bef5f530589c9333
    479591d494974393137e5343b97f10b2c49f6dca57c70657402aec14628dc348ebd2814e1ff8c205
    0f2e27a03e0c5f90cd684eea3b9b1ab405a1950cbae400e66c1ccfc5a85f4e5d4a775615bce58456
    f69a98164fe9f01a94a11c07cdfb9038af176f5800213eef777d3a463141d5ed1072e89e33dc7e10
    e9d48e525ce246d99aa606b7fe9a1760e2b50fb306e72d474614ab50bffd7909e55ddbb682379f81
    1c523999c3f6d33d6d8cbc1784e28c6118787fb5d5dcef6f695f3f1413008370b34f08253a9dd655
    ccbc0c33d1f3cd0b3a2678cd2dbd03c7";
const OFFER_DEVICE: &str = "
    014c07b84053e7da28eacbb216d89a085263087f050a05fb6850450ed6c4d7bc09eb2eb13b83ec53
    8b59216d33912ab1367f13bd2ccb7fe4280452310691d64c5ec91e6d54e0556935374b786ef4b6a7
    9234b03e4de7d9348556e62eba62f38ed50c198dff4d18a760a082ad0c52225ffc5f3d7e8526b066
    26608738aa75c03ba3";
const WELCOME_DEVICE: &str = "
    0151fd79e2523e6d69904140fa619a31db3e10a259452f74d9cfba1ed469cae6d99f8b439d9d7c4d
    c6b6e7eed08ae3475924d7a532e89037a4df94fa4277fc3c4e6eed92d4c9fc179fbbe73174431701
    d10d531f3b842f7ee73c2dd23cf219e8ba79fe98bae123e35ec4dc1097f483f046525b3129756fc6
    2f3a8c97e80eebf7c478757c1de156a2fd87a0f890239cf242d5ed1b7c2e0e82741561acc7c40ee7
    336b057b539416397f0e01413efaf8827abe6043733ac0c8905422fca560dc197bdc71d4215a34c9
    b8cbf5225598efce029f31870f8faefb1d95517a4e4a3721a1bc8a3768819c3c5e853d65494309e2
    f94c9ac7fead21f98fda3a6d7fa50ef9438218ff25c8b9a7e90e75b22ef4590803c666ab5a066516
    515f0d186ac9331abae483e7040259a622e7b5875dbad604a4ae07f3d73f66850865d677c3b09770
    1b0ccd5b26e8397d9199df93a3ff4f78d14829b1becf97b22483f7868ff5d4b8a9fdf1121be3ed6c
    9841a433a30ddfb7b682508edf7bbf2a435087a0b58b8c106f439205130e37465fc880c0de8df618
    cb9fc9b40e301a4e70970aee1394e58d053c8d43706489775135dfa3045b28de7278accbb55333cb
    5d462e5ca64de492e3bc332b2d8c63e00c308a6bb13fda0cdbdf23ce448802208c25bfe3f9edd571
    777202c2c4118d4832ac3d838eca43380903ef6f8684118fe021853d1fcf61b4156ae99f301591d2
    06c30ba56af990ae692393104528c90733a74ad1537e78aae9825886db8c90596df88420eb81c405
    718bc8c0e515762c323710da98632df7018d11e7339409c67335f0bed83512e6d8890b139cb4cf4c
    88fe6f02801c9c2bf214fd373987929ef3b73e6cf9dc766a70a61b26d31da18e2262e9ff2925726c
    1e51c7361a986404ee16dce6951ad7405af0bdcaa1af49671c3fc9ea61f7a9f2db8609aefc";
const NEXT_LIST: &str = "
    0166317273743030303030303030303031000000000000000702000000000000000386b40d725bf4
    16dd580f39f0c602bdf1ba1958bd33d78503d892a9bd5374bae700016b6570743030303030303030
    30303033ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d16ca3bf39
    d976ab36a808531bd7ec2e4b4f8aae3a90134534d50f411d377a2c0500074d6163426f6f6b00016b
    6570743030303030303030303030328139770ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25d
    f60f5b8fc9b394219e4d800da968d2a5fcb009c784f4746c7138edb9ee4844b739e830b05cf42400
    0376707300016b6570743030303030303030303030381398f62c6d1a457c51ba6a4b5f3dbd2f69fc
    a93216218dc8997e416bd17d93ca00036f6c646b76c188d46712ef5ff2e2561326a495a48b0cf27a
    eb028b3b7e42535f7a9e29";
const CHANGE: &str = "
    010000010601ed4928c628d1c2c6eae90338905995612959273a5c63f93636c14614ac8737d18476
    cb95569625b72b47ced9becb5c1b496f6a2eada93ef1ced9f821a76693469bc83b85d0ef4b8aad49
    4341adc6c57eab7d809b60f1275bec0bc9222443860f000000000000000700000000000000070000
    000000000003f1a7c976004fbef46b76c188d46712ef5ff2e2561326a495a48b0cf27aeb028b3b7e
    42535f7a9e2900016b657074303030303030303030303033ed4928c628d1c2c6eae9033890599561
    2959273a5c63f93636c14614ac8737d100016b6570743030303030303030303030328139770ea87d
    175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b3940000000185010000000000000003
    f1a7c976004fbef401e3f73e7ca35a20ea8ccb847e7534b64adaad454a42bf63e62348bdc01d1cae
    3c7caafd8a72ca59711f7aae321c492b80acb6d078602a92a47976fd1ed6d8019afb30d1b826f3c1
    d8377e91fe399455bb63798f544135675a6b6fbc6e53f1bafb08cb30a837e07afaf38fb43544bd53
    d4b20f3b5c4e8242674179ebc61268f1908b8bde9163add594ef58b87fe35d8feb387f1317b037df
    cf3f091780c72337d80c29510ede0c8edf75d2561bf44c2d5a28f51b0e052b90b99e91e87b77fe9a
    66b71d4e6c7454b82a102c73a6363b798ed977d8da64ae11530bdb52ab9069a3ff436b8e7dfe130b
    756840b07b9e27a9cf60d86a313a450bb970f25b07337ca86f857a08ed673e178c1dbdee50761b22
    7859d0a3f89f86c815615c5f3f44dc33002086780aa5ae4912aa4e879165bbfc17c60c74ffdf6047
    bc02aabca2b83be291108e82357210397e57d35bae74d8c81c2c597e876650d461203912bdb0a59e
    6c0b22fc02f4ed21350eae4128a7d63878eb5b0d00000072010000000000000003f1a7c976004fbe
    f4000000000000000282a0b1ab88bb21a30144e0d78d2c2b9eb2804e0be44fc01e0614f5e0c15141
    2893db4a5fbec4b442502b16bc23d92616383ea7705c93232a4d991e59b507a40f1619c1ef0b9ba8
    2c93a88d7eae94813c84db5575951abd125800000062010000000000000003f1a7c976004fbef401
    3704166618ddd115106b3a0769c69542a19b1c5e71f33870c2dec8b9092ff87e6f8f51c4e1e0b1ec
    a4553a31e358c26b4fef79cc8c02eefde22aa67374fa0ded61b0e0dd0a5e3795d5ef3569b5066d6a
    00026b657074303030303030303030303033000001f1019c858b0ce9ea47d338eb261d9315031b4f
    ac4f0cafffe7440f0c93027edadc4876b2785403523148969296a9a17ed1a5072da1ba150aa14125
    4482a9254fa5ed69c9be097cd36789296b80c3e080862fee08d3dad51aee074576f7634ffa3549a6
    5f34ba7fcd495ee776679f358a54e4be93dc66e1a7de22b1e36e1d1edf156f09aaeb7abbf80f55ec
    e9317a6cf711f097bc602c26dd1d9c40c00058646442890c763aa9fcbdfa3ff2a93d6f5e4db3a4c1
    5cd979d2d2c650427c22740f55d1f125150d5afb9441e8b45a88c03da77f6753d7ade89be5055483
    17cc9a714a1a01d71e6da750807725e35f38f732b63c7f2a43a040c4aa70468262296d106fd11f19
    bc10e46d65b861ad647919d907fe70c14496bb9ba298346d53262e2649cf098ba77a26b7497cad69
    8fd068d320669e651a92b7fe35eed46565938284a1a53ca252f1d1d366bfca907107d832ee846804
    cf743cc20e31a13ceec4f6c6d6ef32d8bf6540aa37bf7333df67abe6daa339d701fd047025ba95a5
    48ab03b0dd9bd125ffee6db5f9b4c3cc4fe149b739c9eda84d69d86cada237b11c84da11d4ae81ee
    8d8519a55e04b534226e5a0172c4e89629156909dc1b6d6641869aa3a013feb18cfeb5c235b3bb78
    afd75c9990c91acaa990e6b569464f34240f0c33c997fffa238c51886f65e67a7031b53415d5196b
    6570743030303030303030303030320000014301950831167cc9ad52cbae7e5f6553b1c70eed8f83
    5ef17670e27c594e3a53a946ba5e4067fde2d307501e886d7a5fc87f0d5f28e531a3cf03ce8b1872
    184ef4054e4628f5e626264134bd21ed8bb2e2576b3dca8ae6f37f925431fd2e28fed713cc68042c
    c666e9823dc2f946f4e04e1a55ea32b40211a4a285c8c3a9579d643525fbc1afc3c3d41b46398094
    4ce7f7cd71b8a2abac6eb45dfa2725c08eee813f415f2958160d461635b82723f725d7519d9f5556
    951490b9185a65449708273d58eedff675890d07dcae8318d92096246805042359dfbc6c957e4d99
    87de82b267e27bfe544054acb19a6a0b71cc889d72147e54d11ee214a948fa17a2add2ba03dcf4b1
    f71d3eb10743ce8542b0bc3c3688427a1bd2622f3c86b701a953447384ff29fed21a33cf3baae527
    eba638ab164b4b8821ad10f42c7f2d83b7194875ca96";
const LET_IN: &str = "
    016b76c188d46712ef5ff2e2561326a495a48b0cf27aeb028b3b7e42535f7a9e29cb572807ee47e3
    081ee2c6375e414177cc5ddfd1f48aab5b554f96f1f73294cfc8723285b1f4005811943ab384b05d
    1077fda414dd33f83e410663fe0c4d690a0000000000000007000000000000000600000000000000
    0282a0b1ab88bb21a36b76c188d46712ef5ff2e2561326a495a48b0cf27aeb028b3b7e42535f7a9e
    2900026b657074303030303030303030303033ed4928c628d1c2c6eae90338905995612959273a5c
    63f93636c14614ac8737d16b657074303030303030303030303039fd1724385aa0c75b64fb78cd60
    2fa1d991fdebf76b13c58ed702eac835e9f61800016b657074303030303030303030303032813977
    0ea87d175f56a35466c34c7ecccb8d8a91b4ee37a25df60f5b8fc9b3940167766573743030303030
    303030303031ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c";
const CONFIRMED: &str = "
    01c789b5a5298012714441a8638d2969adb2ef7e054ed7ffb55a4915d8c05c8d05311e001eda7783
    2cd3907c5fd9698e28998a8fdd3c9bd08b4e0abbc9f6a321096b6570743030303030303030303030
    3200000000000000068476ee9f8ab19493fbdd891a85ce3d17ed87a9c0a00e3bc388eb0151da4082
    d2";
const SIGNATURE: &str = "
    ac7db504d3706b7821cd553bcf641c0c7285785bdf637585351c2620fb73b02afa7ac390437e5ea3
    306d1bd625ac420609e52b4cc04d95c7bb5d5aaf12f60202";
const SIGNER: &str = "ha4e7qbm17rsbzajvcpksejxeb56e2dz3pa146zkej403d0fdxe0";
const RECEIVER: &str = "zd0v3z7qbg92fyg8gxg5d9fd0yp49zgc25qc5qm0q3jj75cxf0j0";
const MAIN_NAME: &str = "2-gagb3aw8qcgt6";
const SESSION_NAME: &str = "1-rqgn6cxnngjbr";
const WORDS_SIGNER: &str = "ddvc326mcw9eyqzjw9b169n4jpj8p37jfbng52svfs156qvtkrmg";
const OFFER_WORDS: &str = "test ocean ankle element cup matter";
const WELCOME_WORDS: &str = "fish debate harbor forest exit quiz";
const MAIN_PUBLIC: &str =
    r#"{"epoch":2,"receiver":"zz4n3akf5yg315pht6tqjwtv5xqr80czwbv1fak5zwypgw2z4mkg"}"#;

#[test]
fn a_command_from_version_1_opens() {
    let (daemon, known) = (device(DAEMON), [device(PHONE).signing.signer()]);
    let now = Moment(1_800_000_000_000);
    let locked = LockedCommand::from_bytes(&bytes(COMMAND)).unwrap();
    let seen = &mut SeenInMemory::default();
    let opened = locked.open(&daemon.lock, &command().to, &known, now, seen);
    assert_eq!(opened, Ok(command()));
}

#[test]
fn an_answer_from_version_1_opens() {
    let (phone, daemon) = (device(PHONE), device(DAEMON).signing.signer());
    let locked = LockedAnswer::from_bytes(&bytes(ANSWER));
    let opened = locked.open(&phone.lock, &daemon, &answer().command);
    assert_eq!(opened, Ok(answer()));
}

#[test]
fn a_session_from_version_1_opens() {
    let read = SessionEnvelope::from_bytes(&bytes(ENVELOPE)).unwrap();
    assert_eq!(read.session, id("sess000000000001"));
    let daemon = device(DAEMON).signing.signer();
    let key = read
        .open(&main_key(1), &id("vps0000000000001"), &daemon)
        .unwrap();
    assert_eq!(key, session_key());
    let entry = SealedEntry::from_bytes(&bytes(ENTRY)).unwrap();
    let opened = entry.open_entry(&key, &daemon, &read.session, 41);
    assert_eq!(opened, Ok(b"hello".to_vec()));
    let info = SealedEntry::from_bytes(&bytes(INFO)).unwrap();
    let opened = info.open_info(&key, &daemon, &read.session, 6);
    assert_eq!(opened, Ok(b"ready".to_vec()));
}

#[test]
fn a_pairing_from_version_1_opens() {
    assert_eq!(code().to_secret_text().as_str(), CODE);
    assert_eq!(code().slot().as_str(), SLOT);
    for (kind, locked_offer, locked_welcome) in [
        (Kind::Machine, OFFER_MACHINE, WELCOME_MACHINE),
        (Kind::Device, OFFER_DEVICE, WELCOME_DEVICE),
    ] {
        let read = Offer::open(&code(), kind, &bytes(locked_offer)).unwrap();
        assert_eq!(read, offer(kind));
        let key = device(PHONE).lock;
        let read = Welcome::open(&code(), &read, &key, &bytes(locked_welcome)).unwrap();
        assert_eq!(read.by, device(MAC).signing.signer());
        assert_eq!(read.list.devices(), list(kind).devices());
        assert_eq!(read.list.main(), main_key(2).public());
        if kind == Kind::Device {
            assert_eq!(read.list, list(kind));
        }
    }
}

/// The words, the main keys, the lists and the members, all in one change.
#[test]
fn a_change_from_version_1_opens() {
    let before = list_before(Kind::Device);
    let next = DeviceList::from_secret_bytes(&bytes(NEXT_LIST)).unwrap();
    assert_eq!((next.number(), next.devices().len()), (7, 1));
    assert_eq!(next.former()[0].name.as_str(), "old");

    let server = before.members().unwrap();
    let (change, members) = Change::open_next(&server, &bytes(CHANGE)).unwrap();
    assert_eq!(hex(&change.to_bytes()), hex(&bytes(CHANGE)));
    assert_eq!(members, next.members().unwrap());
    assert_eq!(Members::read_accepted(change.members()), Ok(members));

    let mac = device(MAC).signing.signer();
    let list = change.list_for(&id("kept000000000003")).unwrap();
    let (read, by) = before.open_next(&device(MAC), list).unwrap();
    assert_eq!((&read, by), (&next, mac));
    let list = change.list_for(&id("kept000000000002")).unwrap();
    let machine = list_before(Kind::Machine);
    let (read, by) = machine.open_next(&device(DAEMON), list).unwrap();
    assert_eq!((read.devices(), by), (next.devices(), mac));
    assert_eq!(read.main(), next.main());

    let main = MainKey::restore(&words(), change.backup().unwrap()).unwrap();
    assert_eq!(Ok(&main), next.main_key());
    let older = main.open_older(change.older().unwrap());
    assert_eq!(older, Ok(main_key(2)));
    let copy = DeviceList::recover(&main, change.copy());
    assert_eq!(copy, Ok(next));
}

/// These have no random part, so they look the same forever.
#[test]
fn members_and_confirmations_look_the_same_forever() {
    assert_eq!(hex(&let_in()), hex(&bytes(LET_IN)));
    let server = list_before(Kind::Device).members().unwrap();
    let next = server.open_next(&bytes(LET_IN)).unwrap();
    let role = next.role(&device(7).signing.signer());
    assert_eq!(role, Some(Role::Recovered(&id("gvest00000000001"))));

    let vps = id("kept000000000002");
    let confirmed = list_before(Kind::Machine).confirm(&vps, &device(DAEMON).signing);
    assert_eq!(hex(&confirmed), hex(&bytes(CONFIRMED)));
    let read = list_before(Kind::Device).check_confirmation(&confirmed);
    assert_eq!(read, Ok((vps, Agreement::Same)));
}

#[test]
fn names_of_keys_and_words_to_compare_stay_the_same() {
    assert_eq!(main_key(2).public().name().to_string(), MAIN_NAME);
    assert_eq!(session_key().name().to_string(), SESSION_NAME);
    assert_eq!(words().signer().to_string(), WORDS_SIGNER);
    let offer = offer(Kind::Machine);
    assert_eq!(offer.words(), OFFER_WORDS);
    let words = Welcome::words(&offer, &bytes(WELCOME_MACHINE));
    assert_eq!(words, WELCOME_WORDS);
}

/// Saved keys, public keys and signatures have only one possible form.
#[test]
fn keys_and_signatures_look_the_same_forever() {
    let phone = device(PHONE);
    let saved = format!("01{}{}", "01".repeat(32), "65".repeat(32));
    assert_eq!(hex(&phone.to_secret_bytes()), saved);
    let saved = format!("010000000000000002{}", "34".repeat(32));
    assert_eq!(hex(&main_key(2).to_secret_bytes()), saved);

    let DeviceId { signer, receiver } = phone.id();
    assert_eq!(signer.to_string(), SIGNER);
    assert_eq!(receiver.to_string(), RECEIVER);
    let label = Label::new("essorun/test/1");
    let signature = phone.signing.sign(label, b"hello");
    assert_eq!(hex(&signature.to_bytes()), hex(&bytes(SIGNATURE)));
    let json = serde_json::to_string(&main_key(2).public()).unwrap();
    assert_eq!(json, MAIN_PUBLIC);
}
