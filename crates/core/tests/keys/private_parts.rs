//! The letter and the copy. A device in the wrong hands can write anything into
//! them, and the server can keep or mix them.

use essorun_core::{
    CannotLock, Refused,
    devices::{Edit, Kind, Parts},
    keys::{DeviceKeys, LockKey, MainPublic},
};

use crate::{
    floods::new_member,
    forge::{Copy, Forged, LETTER, MACHINE, hash, main_secret, private},
    sessions::Session,
    world::{LONG_NAMES, Person, World, somebody},
};

/// Everything the phone signs here is a link with nothing bad in it.
fn send(w: &mut World, mut forged: Forged) {
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
}

/// A copy of the phone, with other content.
fn change_copy(w: &World, change: impl FnOnce(&mut Copy)) -> Forged {
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    let main = main_secret(&w.phone.list);
    let mut copy = Copy::open(&main, &forged.copy);
    change(&mut copy);
    forged.copy = copy.lock(&main);
    forged
}

/// To the end: the removed phone opens no letter.
#[test]
fn a_removed_phone_cannot_open_the_new_main_key() {
    let mut w = World::new();
    let phone = w.phone.signer();
    let change = w.mac.make(Edit::Remove {
        signers: &[phone],
        words: None,
    });
    w.server.apply(&change.to_bytes()).unwrap();
    w.mac.follow(&w.server).unwrap();
    w.office.follow(&w.server).unwrap();
    assert_eq!(change.letter_for(phone), None);
    let new = main_secret(&w.mac.list);
    assert_eq!(main_secret(&w.office.list), new);
    let theirs = private(&w.phone.list).keys;
    assert!(!theirs.iter().any(|(_, key)| *key == new));
    for letter in &Forged::of(&change).letters {
        assert!(w.phone.keys.lock.open(LETTER, letter).is_err());
    }
    let letter = change.letter_for(w.office.signer()).unwrap();
    let opened = w.office.keys.lock.open(LETTER, letter).unwrap();
    assert_eq!(opened.as_slice(), new);
}

/// Somebody would remove the office computer instead of the phone.
#[test]
fn a_bad_phone_cannot_swap_names() {
    let mut w = World::new();
    // The Mac adds two new ones. The office computer did not see them yet.
    let [watch, laptop] = ["watch", "laptop"].map(|name| somebody(Kind::Computer, name));
    for new in [&watch.1, &laptop.1] {
        w.mac.change(&mut w.server, Edit::Add(new));
    }
    w.phone.follow(&w.server).unwrap();
    let mut before = 0;
    let forged = change_copy(&w, |copy| {
        before = copy.names.len();
        for (_, name) in &mut copy.names {
            *name = match name.as_str() {
                "phone" => "office",
                "office" => "phone",
                "watch" => "laptop",
                "laptop" => "watch",
                other => other,
            }
            .to_owned();
        }
    });
    assert_eq!(before, 6);
    send(&mut w, forged);
    let news = w.office.follow(&w.server).unwrap();
    assert!(news.refresh, "the copy lacks the right names");
    let phone = w.phone.signer();
    assert_eq!(w.office.name_of(phone), "phone");
    assert_eq!(w.office.name_of(w.office.signer()), "office");
    // It never heard of these, so it says that it does not know them.
    for new in [&watch.1, &laptop.1] {
        let shown = w.office.name_of(new.device.signer);
        assert_eq!(shown, new.id.short());
    }
    // A device that knows them makes it good again.
    w.mac.follow(&w.server).unwrap();
    w.mac.remove(&mut w.server, phone);
    let news = w.office.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Good, false));
    assert_eq!(news.changes[0].removed[0], w.phone.known);
    assert_eq!(w.office.name_of(watch.1.device.signer), "watch");
}

/// The hash of a name in the chain has a salt. So the server cannot try out
/// names, and sees the same hash for the whole time.
#[test]
fn the_server_learns_no_name() {
    let w = World::called(LONG_NAMES);
    let bytes = w.server.to_bytes();
    for name in LONG_NAMES {
        let shown = bytes
            .windows(name.len())
            .any(|part| part == name.as_bytes());
        assert!(!shown, "{name}");
    }
    let names = private(&w.mac.list).names;
    let mut salts = names.iter().map(|(salt, _)| *salt).collect::<Vec<_>>();
    salts.sort_unstable();
    salts.dedup();
    assert_eq!(salts.len(), 4);
    let link = Forged::of(&w.mac.make(Edit::Refresh)).link;
    let (salt, name) = names
        .iter()
        .find(|(_, name)| name == LONG_NAMES[3])
        .unwrap();
    let content = [&salt[..], name.as_bytes()].concat();
    let expected = hash("essorun/member-name/1", &content);
    assert_eq!(link.machines[0].name, expected);
}

/// The phone sends a copy without older main keys.
#[test]
fn nobody_can_take_older_main_keys_away() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["hello"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.phone.follow(&w.server).unwrap();
    let forged = change_copy(&w, |copy| {
        assert_eq!(copy.keys.len(), 1);
        copy.keys.clear();
        copy.names.clear();
    });
    send(&mut w, forged);
    let before = private(&w.mac.list);
    let news = w.mac.follow(&w.server).unwrap();
    assert!(news.refresh);
    assert_eq!(private(&w.mac.list), before);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["hello"]);
    // Whoever did not have it gets it with the next change.
    w.mac.change(&mut w.server, Edit::Refresh);
    let watch = w.mac.pair(&mut w.server, Kind::Phone, "watch");
    assert_eq!(session.read(&watch.list).unwrap(), ["hello"]);
}

/// The phone leaves the letter for the words out of the copy, or puts another one
/// in. Another phone that has it still makes links, and one that never got it
/// waits. A computer writes it again.
#[test]
fn a_copy_without_the_letter_for_the_words_is_made_good() {
    for letter in [Vec::new(), vec![7; 80]] {
        let mut w = World::new();
        let mut watch = w.phone.pair(&mut w.server, Kind::Phone, "watch");
        let new = somebody(Kind::Phone, "new phone");
        let mut forged = Forged::of(&w.phone.make(Edit::Add(&new.1)));
        let main = main_secret(&w.phone.list);
        let mut copy = Copy::open(&main, &forged.copy);
        assert_eq!(copy.for_words, forged.words_letter);
        copy.for_words = letter;
        forged.copy = copy.lock(&main);
        send(&mut w, forged);
        w.phone.follow(&w.server).unwrap();
        let list = join(&w.phone, &new, &w.server.view(new.1.device.signer, 0));
        let ((keys, known), own) = (new, None);
        let new = Person {
            keys,
            known,
            list,
            own,
        };
        let refused = new.list.change(&new.keys.signing, Edit::Refresh);
        assert_eq!(refused, Err(CannotLock::PartMissing));
        for who in [&mut w.mac, &mut watch] {
            let news = who.follow(&w.server).unwrap();
            assert_eq!((news.parts, news.refresh), (Parts::Good, true));
        }
        for who in [&mut w.mac, &mut watch] {
            let mut server = w.server.clone();
            who.change(&mut server, Edit::Refresh);
            let view = new.view(&server);
            let news = new.list.follow(&new.keys, &view, None).unwrap();
            assert_eq!((news.parts, news.refresh), (Parts::Good, false));
            assert!(news.list.change(&new.keys.signing, Edit::Refresh).is_ok());
        }
    }
}

/// A wrong key under a good name, and things that the chain does not name.
#[test]
fn a_device_takes_only_what_the_chain_names() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["hello"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.phone.follow(&w.server).unwrap();
    let watch = somebody(Kind::Phone, "watch");
    let change = w.phone.make(Edit::Add(&watch.1));
    let mut forged = Forged::of(&change);
    let main = main_secret(&w.phone.list);
    let mut copy = Copy::open(&main, &forged.copy);
    copy.keys[0].1 = [7; 32];
    copy.keys.extend((1..100).map(|n| ([n; 24], [n; 32])));
    // A real main key with its right name, but from nowhere.
    let own = MainPublic {
        epoch: 1,
        receiver: LockKey::from_secret_bytes(&[8; 32]).receiver(),
    };
    copy.keys.push((own.name().to_bytes(), [8; 32]));
    copy.names
        .extend((1..100).map(|n| ([n; 16], "x".to_owned())));
    forged.copy = copy.lock(&main);
    send(&mut w, forged);

    let before = private(&w.mac.list);
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Good, true));
    let after = private(&w.mac.list);
    assert_eq!(after.keys, before.keys);
    assert_eq!(after.names.len(), before.names.len() + 1);
    // The office computer has the older main key. Somebody new does not take the wrong
    // one, and gets the right one later.
    let head = w.mac.list.members().name();
    let view = w.server.view(watch.1.device.signer, 0);
    let list = join(&w.mac, &watch, &view);
    assert_eq!(list.members().name(), head);
    let ((keys, known), own) = (watch, None);
    let mut watch = Person {
        keys,
        known,
        list,
        own,
    };
    assert_eq!(session.read(&watch.list), Err(Refused::KeyMissing));
    assert_eq!(private(&watch.list).keys.len(), 1);
    w.mac.change(&mut w.server, Edit::Refresh);
    watch.follow(&w.server).unwrap();
    assert_eq!(session.read(&watch.list).unwrap(), ["hello"]);
}

fn join(
    mac: &Person,
    (keys, known): &(DeviceKeys, essorun_core::devices::Known),
    view: &essorun_core::members::ServerView<'_>,
) -> essorun_core::devices::DeviceList {
    use essorun_core::pairing::{PairingCode, Welcome};
    let code = PairingCode::random();
    let locked = Welcome::lock(&mac.list, &code, known).unwrap();
    let welcome = Welcome::open(&code, known, &locked).unwrap().user_agreed();
    welcome.join(keys, view, None).unwrap().list
}

/// Everybody is honest, but the Mac did not get its letter.
/// The office computer had it.
#[test]
fn a_device_goes_on_without_its_letter_and_nobody_loses_a_key() {
    let mut w = World::new();
    w.office.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["hello"]);
    let mut view = w.mac.view(&w.server);
    view.letter = None;
    let news = w.mac.follow_view(&view).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Missing, false));
    assert_eq!(w.mac.list.members(), w.office.list.members());
    assert!(!w.mac.list.has_main_key());
    assert_eq!(session.read(&w.mac.list), Err(Refused::KeyMissing));
    // It still says so when there is no newer link.
    let mut view = w.mac.view(&w.server);
    (view.letter, view.copy) = (None, None);
    let news = w.mac.follow_view(&view).unwrap();
    assert_eq!((news.parts, news.changes.len()), (Parts::Missing, 0));

    // It can make every change, and takes a new main key for it.
    let old = w.mac.list.main();
    let watch = somebody(Kind::Phone, "watch").1;
    w.mac.change(&mut w.server, Edit::Add(&watch));
    assert!(w.mac.list.has_main_key() && w.mac.list.main() != old);
    // The office computer still has the key, and knows that the copy lacks it now.
    let news = w.office.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Good, true));
    assert_eq!(session.read(&w.office.list).unwrap(), ["hello"]);
    w.office.change(&mut w.server, Edit::Refresh);
    let news = w.mac.follow(&w.server).unwrap();
    assert!(!news.refresh);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["hello"]);
    let old = w.server.restore(&w.words).unwrap();
    assert_eq!(session.read(&old).unwrap(), ["hello"]);
}

/// It asks again, and gets both parts for the list that it has already.
#[test]
fn a_part_that_was_missing_can_come_later() {
    let mut w = World::new();
    w.office.change(&mut w.server, Edit::NewMain);
    let mut view = w.mac.view(&w.server);
    view.copy = None;
    let news = w.mac.follow_view(&view).unwrap();
    assert_eq!((news.parts, news.changes.len()), (Parts::Missing, 1));
    assert!(w.mac.list.has_main_key(), "the letter was there");
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.changes.len()), (Parts::Good, 0));
    assert_eq!(w.mac.list, w.office.list);
}

/// The server mixes two changes. That is not the fault of the one who signed.
#[test]
fn a_mixed_part_comes_from_the_server_and_a_bad_one_from_the_device() {
    let mut w = World::new();
    let [good, other] = [(); 2].map(|()| w.office.make(Edit::NewMain));
    // The server does not take a mixed change either.
    let mut mixed = Forged::of(&good);
    let link = mixed.link.sign(&w.office.keys.signing, None);
    let whole = mixed.write(&link);
    assert!(w.server.clone().apply(&whole).is_ok());
    let parts = Forged::of(&other);
    for change in [
        |mixed: &mut Forged, other: &Forged| mixed.letters[0] = other.letters[0].clone(),
        |mixed: &mut Forged, other: &Forged| mixed.letters[2] = other.letters[2].clone(),
        |mixed: &mut Forged, other: &Forged| mixed.copy = other.copy.clone(),
        |mixed: &mut Forged, other: &Forged| mixed.words_letter = other.words_letter.clone(),
    ] {
        let mut mixed = mixed.clone();
        change(&mut mixed, &parts);
        let taken = w.server.clone().apply(&mixed.write(&link));
        assert_eq!(taken, Err(Refused::BadChange));
    }
    mixed.letters.pop();
    let taken = w.server.clone().apply(&mixed.write(&link));
    assert_eq!(taken, Err(Refused::NotReadable));

    w.server.apply(&good.to_bytes()).unwrap();
    let mac = w.mac.signer();
    let (own, phone) = (good.letter_for(mac), good.letter_for(w.phone.signer()));
    let (letter, copy) = (other.letter_for(mac), Some(other.copy()));
    for (letter, copy) in [
        (letter, Some(good.copy())),
        (phone, Some(good.copy())),
        (own, copy),
        (None, None),
    ] {
        let mut view = w.mac.view(&w.server);
        (view.letter, view.copy) = (letter, copy);
        let followed = w.mac.list.follow(&w.mac.keys, &view, None).unwrap();
        assert_eq!(followed.parts, Parts::Missing);
        assert_eq!(followed.list.members().name(), good.link().name());
        assert_eq!(followed.list.has_main_key(), letter == own);
    }
}

type Spoil<'a> = dyn Fn(&World, &mut Forged) + 'a;

/// The office computer signs parts that nobody can open. Everybody knows who it was, and
/// can remove it.
#[test]
fn a_bad_part_names_the_device_that_signed_it() {
    let good = || World::new();
    let garbage = vec![1; 200];
    let (secret, other) = ([3; 32], [4; 32]);
    let cases: [&Spoil<'_>; 7] = [
        &|_, forged| forged.letters[0].clone_from(&garbage),
        &|_, forged| forged.copy.clone_from(&garbage),
        &|_, forged| forged.copy.clear(),
        // Another main key than the one in the link.
        &|w, forged| {
            forged.letters[0] = w.mac.known.device.receiver.lock(LETTER, &other).unwrap();
        },
        &|w, forged| {
            forged.letters[0] = w.mac.known.device.receiver.lock(LETTER, &[3; 33]).unwrap();
        },
        &|_, forged| forged.copy = Copy::default().lock(&other),
        // More keys than there can be.
        &|_, forged| {
            let keys = vec![([1; 24], [1; 32]); 2_201];
            let copy = Copy {
                keys,
                ..Copy::default()
            };
            forged.copy = copy.lock(&secret);
        },
    ];
    for (number, make_bad) in cases.into_iter().enumerate() {
        let mut w = good();
        let session = Session::new(&w.vps, &["hello"]);
        let mut forged = Forged::of(&w.office.make(Edit::NewMain));
        forged.set_main(2, &secret);
        make_bad(&w, &mut forged);
        let change = forged.sign(&w.office.keys.signing, None);
        w.server.apply(&change).unwrap();
        let news = w.mac.follow(&w.server).unwrap();
        let bad = Parts::BadFrom(w.office.signer());
        assert_eq!((news.parts, news.refresh), (bad, true), "{number}");

        let office = w.office.signer();
        w.mac.remove(&mut w.server, office);
        assert!(w.mac.list.has_main_key());
        for who in [&mut w.phone, &mut w.vps] {
            let news = who.follow(&w.server).unwrap();
            assert_eq!(news.parts, Parts::Good, "{number}");
        }
        assert_eq!(w.phone.list.members(), w.mac.list.members());
        assert_eq!(w.phone.list.has_main_key(), w.mac.list.has_main_key());
        for who in [&w.mac, &w.phone] {
            assert_eq!(session.read(&who.list).unwrap(), ["hello"]);
        }
        let old = w.server.restore(&w.words).unwrap();
        assert_eq!(session.read(&old).unwrap(), ["hello"]);
    }
}

#[test]
fn a_machine_never_gets_anything_private() {
    let mut w = World::called(LONG_NAMES);
    // The server gives it everything.
    let mut view = w.mac.view(&w.server);
    view.links = w.server.view(w.vps.signer(), 0).links;
    w.vps.follow_view(&view).unwrap();
    assert_eq!(private(&w.vps.list), Copy::default());
    assert!(!w.vps.list.has_main_key());
    let view = w.vps.view(&w.server);
    assert_eq!((view.letter, view.copy), (None, None));
    // What a machine that somebody took over has.
    let saved = w.vps.list.to_secret_bytes();
    let main = main_secret(&w.mac.list);
    assert!(!saved.windows(32).any(|part| part == main));
    for name in LONG_NAMES[..3].iter() {
        assert!(
            !saved
                .windows(name.len())
                .any(|part| part == name.as_bytes())
        );
    }
    let refused = w.vps.list.change(&w.vps.keys.signing, Edit::Refresh);
    assert_eq!(refused.map(drop), Err(CannotLock::OtherKind));
    assert_eq!(w.vps.name_of(w.phone.signer()), w.phone.id().short());
    // A member that has a made-up hash for its name.
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    forged
        .link
        .machines
        .push(new_member(MACHINE, &w.phone.keys.signing));
    send(&mut w, forged);
    let news = w.mac.follow(&w.server).unwrap();
    let added = &news.changes[0].added[0];
    assert_eq!(added.name.as_str(), added.id.short());
}

/// Each device lacks another key, and all of them are
/// honest. After some rounds everybody has everything.
#[test]
fn keys_that_are_spread_over_devices_come_together() {
    let mut w = World::new();
    let mut laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    let server = w.server.clone();
    for who in w.everybody() {
        who.follow(&server).unwrap();
    }
    let mut sessions = vec![Session::new(&w.vps, &["0"])];
    // Each of the three makes a key that the other two never get a letter for.
    for turn in 0..3 {
        let who = [&mut w.mac, &mut laptop, &mut w.office];
        let who = who.into_iter().nth(turn).unwrap();
        let mut view = who.view(&w.server);
        (view.letter, view.copy) = (None, None);
        who.follow_view(&view).unwrap();
        who.change(&mut w.server, Edit::NewMain);
        w.vps.follow(&w.server).unwrap();
        sessions.push(Session::new(&w.vps, &["x"]));
    }
    for (who, at) in [(&w.mac, 1), (&laptop, 2), (&w.office, 3)] {
        let opens = sessions.iter().map(|s| s.read(&who.list).is_ok());
        let opens = opens.collect::<Vec<_>>();
        assert_eq!(opens, (0..4).map(|n| n == 0 || n == at).collect::<Vec<_>>());
        // The Mac did not hear of the later ones yet.
        assert_eq!(who.list.is_complete(), at == 1);
    }
    for _ in 0..4 {
        for who in [&mut w.mac, &mut laptop, &mut w.office] {
            if who.follow(&w.server).unwrap().refresh {
                who.change(&mut w.server, Edit::Refresh);
            }
        }
    }
    let old = w.server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &laptop.list, &w.office.list, &old] {
        assert!(list.is_complete());
        assert!(sessions.iter().all(|session| session.read(list).is_ok()));
    }
}

/// A laptop was removed long ago and knows an older main
/// key. The office computer makes this key the present one again. It goes with
/// the office computer.
#[test]
fn an_older_main_key_that_comes_back_goes_with_the_computer() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    let old = main_secret(&laptop.list);
    w.mac.remove(&mut w.server, laptop.signer());
    w.office.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.office.make(Edit::NewMain));
    forged.set_main(forged.link.epoch, &old);
    let change = forged.sign(&w.office.keys.signing, None);
    w.server.apply(&change).unwrap();
    assert_eq!(w.mac.follow(&w.server).unwrap().parts, Parts::Good);
    assert_eq!(main_secret(&w.mac.list), old);
    // Two main keys with the same secret have two names.
    let names = private(&w.mac.list).keys;
    let same = names.iter().filter(|(_, key)| *key == old);
    assert_eq!(same.count(), 2);

    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["new"]);
    assert_ne!(main_secret(&w.mac.list), old);
    assert_eq!(session.read(&laptop.list), Err(Refused::KeyMissing));
    assert_eq!(session.read(&w.mac.list).unwrap(), ["new"]);
}
