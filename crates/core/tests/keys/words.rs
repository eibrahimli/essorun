//! The 24 words open everything, at any time. And they show who made up a chain.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind},
    id::Id,
    keys::{DeviceKeys, SigningKey},
    members::{LetIn, Role, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Copy, Forged, main_secret, private},
    sessions::Session,
    world::{Person, World, somebody, start},
};

/// A new device after everything was lost: the user types the words, allows a
/// new start on the machine of the server, and pairs the rest again.
fn start_with(old: &DeviceList, words: &RecoveryKey) -> (Person, ServerState) {
    let (keys, known) = somebody("new mac");
    let change = old.start_again(&known, &keys.signing, words).unwrap();
    let server = ServerState::start(&change.to_bytes()).unwrap();
    let view = server.view(known.device.signer, 0);
    let followed = DeviceList::started(&change, Some(old), &keys, &view).unwrap();
    assert!(!followed.refresh);
    let list = followed.list;
    (Person { keys, known, list }, server)
}

/// Old faults 3 and 8. Nobody types the words after the removal.
#[test]
fn the_words_open_what_is_before_and_after_a_removal() {
    let mut w = World::new();
    let before = Session::new(&w.vps, b"before");
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    let after = Session::new(&w.vps, b"after");
    for _ in 0..3 {
        w.mac.change(&mut w.server, Edit::NewMain);
    }
    // The device gets the bytes of the server, and checks them again.
    let server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    let words = RecoveryKey::from_words(&w.words.to_secret_words()).unwrap();
    let old = server.restore(&words).unwrap();
    assert!(old.complete);
    assert_eq!(before.read_with(&old.list), Ok(b"before".to_vec()));
    assert_eq!(after.read_with(&old.list), Ok(b"after".to_vec()));
    let vps = &old.list.members().machines()[0];
    assert_eq!(old.list.name_of(vps).as_str(), "vps");
    // It reads, and changes nothing in this chain.
    let (keys, _) = somebody("thief");
    let refused = old.list.change(&keys.signing, Edit::NewMain);
    assert_eq!(refused, Err(CannotLock::OtherSigner));
    let refused = server.restore(&RecoveryKey::random());
    assert_eq!(refused, Err(Refused::OtherKey));
}

/// The server knows the public half of the words, and nothing else. It makes up
/// a whole chain with it, and waits for somebody who types the words.
#[test]
fn the_server_cannot_make_up_a_chain_for_the_words() {
    let w = World::new();
    // It starts a chain with its own words, and puts the ones of the user in.
    let own = RecoveryKey::random();
    let (server_device, _) = start("mac", &own);
    let signing = &server_device.keys.signing;
    let known = &server_device.known;
    let change = DeviceList::start(known, signing, &own).unwrap();
    let mut forged = Forged::of(&change);
    let secret = [3; 32];
    forged.link.set_words(&w.words, signing);
    forged.set_main(1, &secret);
    for words in [None, Some(&own)] {
        let made_up = forged.sign(signing, words);
        assert!(ServerState::start(&made_up).is_err());
    }
    // Or in a later link.
    let mut server = ServerState::start(&change.to_bytes()).unwrap();
    let view = server.view(known.device.signer, 0);
    let list = DeviceList::started(&change, None, &server_device.keys, &view);
    let next = list.unwrap().list.change(signing, Edit::NewMain).unwrap();
    let mut forged = Forged::of(&next);
    forged.link.set_words(&w.words, signing);
    forged.set_main(2, &secret);
    for words in [None, Some(&own)] {
        assert!(server.apply(&forged.sign(signing, words)).is_err());
    }
    // With the words it would work, so this test gets that far.
    let made_up = forged.sign(signing, Some(&w.words));
    server.apply(&made_up).unwrap();
    let old = server.restore(&w.words).unwrap();
    assert_eq!(main_secret(&old.list), secret);
}

/// Review 3, faults 6 and 7. Nobody else sees what is in the letter for the
/// words. The next change writes it again.
#[test]
fn a_bad_phone_cannot_make_the_words_useless() {
    let garbage = vec![1; 120];
    for spoil in [
        |forged: &mut Forged, garbage: &Vec<u8>| forged.words_letter.clone_from(garbage),
        |forged: &mut Forged, garbage: &Vec<u8>| forged.copy.clone_from(garbage),
    ] {
        let mut w = World::new();
        let session = Session::new(&w.vps, b"hello");
        w.mac.change(&mut w.server, Edit::NewMain);
        w.phone.follow(&w.server).unwrap();
        let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
        spoil(&mut forged, &garbage);
        let change = forged.sign(&w.phone.keys.signing, None);
        w.server.apply(&change).unwrap();
        let read = w.server.restore(&w.words);
        match read {
            // Only the copy is bad. The present main key is there.
            Ok(old) => {
                assert!(!old.complete && old.list.has_main_key());
                assert_eq!(session.read_with(&old.list), Err(Refused::KeyMissing));
            }
            Err(why) => {
                let by = Box::new(w.phone.signer());
                assert_eq!(why, Refused::BadPartFrom(by));
            }
        }
        let phone = w.phone.signer();
        w.tablet.follow(&w.server).unwrap();
        w.tablet.remove(&mut w.server, phone);
        let old = w.server.restore(&w.words).unwrap();
        assert!(old.complete);
        assert_eq!(session.read_with(&old.list), Ok(b"hello".to_vec()));
    }
}

/// Old fault 5 and attack h04.
#[test]
fn new_words_end_the_old_ones() {
    let mut w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let words = RecoveryKey::random();
    let main = w.mac.list.main();
    w.mac.change(&mut w.server, Edit::NewWords(&words));
    assert_eq!(w.mac.list.main().epoch, main.epoch + 1);
    let refused = w.server.restore(&w.words);
    assert_eq!(refused, Err(Refused::OtherKey));
    let old = w.server.restore(&words).unwrap();
    assert_eq!(session.read_with(&old.list), Ok(b"hello".to_vec()));
    // The old words do not open the new letter either.
    let next = Forged::of(&w.mac.make(Edit::Refresh));
    let mut lie = next.clone();
    lie.link.set_words(&w.words, &w.mac.keys.signing);
    let taken = w.server.apply(&lie.sign(&w.mac.keys.signing, None));
    assert_eq!(taken, Err(Refused::BadChange));
}

/// Review 3, fault 14. Each start and each change has the letter for the words.
#[test]
fn a_server_never_starts_without_the_letter_for_the_words() {
    let words = RecoveryKey::random();
    let (keys, known) = somebody("mac");
    let change = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let server = ServerState::start(&change.to_bytes()).unwrap();
    assert!(server.restore(&words).is_ok());
    let mut forged = Forged::of(&change);
    let link = forged.link.sign(&keys.signing, Some(&words.signing()));
    forged.words_letter.clear();
    let refused = ServerState::start(&forged.write(&link));
    assert_eq!(refused, Err(Refused::BadChange));
}

/// Section 9 of the design. The phone was faster than the user: it removed all
/// others and set new words. A good device that was removed starts again.
#[test]
fn a_removed_good_device_starts_again_with_everything() {
    let mut w = World::new();
    let first = Session::new(&w.vps, b"first");
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let second = Session::new(&w.vps, b"second");
    w.phone.follow(&w.server).unwrap();
    let theirs = RecoveryKey::random();
    let gone = [w.mac.signer(), w.tablet.signer()];
    let (signers, words) = (&gone[..], Some(&theirs));
    w.phone
        .change(&mut w.server, Edit::Remove { signers, words });
    let by = Refused::Removed(Box::new(w.phone.signer()));
    let before = w.mac.list.clone();
    assert_eq!(w.mac.follow(&w.server), Err(by.clone()));
    assert_eq!(w.tablet.follow(&w.server), Err(by));
    assert_eq!(w.mac.list, before);

    // With the same keys and the same words as before.
    let (keys, known) = (&w.mac.keys, &w.mac.known);
    let change = w.mac.list.start_again(known, &keys.signing, &w.words);
    let change = change.unwrap();
    let mut server = ServerState::start(&change.to_bytes()).unwrap();
    let view = server.view(w.mac.signer(), 0);
    let list = DeviceList::started(&change, Some(&before), keys, &view);
    w.mac.list = list.unwrap().list;
    assert_eq!(w.mac.list.main().epoch, before.main().epoch + 1);
    let mut tablet = w.mac.pair(&mut server, Kind::Device, "tablet");
    // The VPS keeps its id, and has new keys.
    let (keys, mut known) = somebody("vps");
    known.id = w.vps.id().clone();
    let vps = w.mac.pair_as(&mut server, Kind::Machine, (keys, known));
    let third = Session::new(&vps, b"third");
    tablet.follow(&server).unwrap();
    let words = server.restore(&w.words).unwrap().list;
    for list in [&w.mac.list, &tablet.list, &words] {
        for (session, text) in [(&first, "first"), (&second, "second"), (&third, "third")] {
            assert_eq!(session.read_with(list), Ok(text.into()));
        }
    }
    // The phone is not in it, and cannot come with its old keys.
    assert_eq!(server.role(w.phone.signer()), None);
    let again = w
        .mac
        .list
        .change(&w.mac.keys.signing, Edit::Add(Kind::Device, &w.phone.known));
    assert_eq!(again, Err(CannotLock::AlreadyKnown));
    assert_eq!(w.phone.follow(&server), Err(Refused::OtherMembers));
    // It does not have the new main key.
    let new = main_secret(&w.mac.list);
    let theirs = private(&w.phone.list).keys;
    assert!(theirs.iter().all(|(_, key)| *key != new));
}

/// The same with the words, after all devices were lost. Attacks h02 and h03.
#[test]
fn a_new_start_with_the_words_keeps_everything() {
    let mut w = World::new();
    let first = Session::new(&w.vps, b"first");
    // The VPS was replaced once.
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    let (keys, mut known) = somebody("vps");
    known.id = w.vps.id().clone();
    let vps = w.mac.pair_as(&mut w.server, Kind::Machine, (keys, known));
    let second = Session::new(&vps, b"second");
    let old = w.server.restore(&w.words).unwrap().list;
    let (mut mac, mut server) = start_with(&old, &w.words);
    // And once more, with new words.
    let words = RecoveryKey::random();
    mac.change(&mut server, Edit::NewWords(&words));
    let (mut mac, mut server) = start_with(&server.restore(&words).unwrap().list, &words);
    let watch = mac.pair(&mut server, Kind::Device, "watch");
    for list in [&mac.list, &watch.list] {
        assert_eq!(list.present_signer(w.vps.id()), None);
        for (session, text, machine) in [(&first, "first", &w.vps), (&second, "second", &vps)] {
            assert_eq!(session.read_with(list), Ok(text.into()));
            let keys = session.keys(list, std::slice::from_ref(&session.envelope));
            let keys = keys.unwrap();
            let removed = keys.removed_machine().unwrap();
            assert_eq!(removed.device, machine.known.device);
            assert_eq!(list.name_of(removed).as_str(), "vps");
        }
    }
    // The copy has nothing twice, and nothing that is missing.
    let copy = private(&watch.list);
    let Copy { names, keys } = private(&mac.list);
    assert_eq!(
        (copy.names.len(), copy.keys.len()),
        (names.len(), keys.len())
    );
}

/// Old faults 2 and 15. It names one link and one device, changes nothing, and
/// stands in the way of nobody.
#[test]
fn whoever_has_the_words_may_look_until_the_next_change() {
    let mut w = World::new();
    let (keys, known) = somebody("guest");
    let who = LetIn {
        id: known.id.clone(),
        signer: known.device.signer,
    };
    let change = w.mac.make(Edit::NewMain);
    let before = w.server.head().clone();
    let ask = |words: &RecoveryKey, who: &LetIn| w.server.ask_to_be_let_in(words, who);
    let let_in = ask(&w.words, &who).unwrap();
    assert_eq!(let_in.len(), 145);
    assert_eq!(
        ask(&RecoveryKey::random(), &who),
        Err(CannotLock::OtherWords)
    );
    // Nobody who is or was a member comes in like this.
    for (id, signer) in [
        (&who.id, w.phone.signer()),
        (&who.id, w.vps.signer()),
        (w.phone.id(), who.signer),
    ] {
        let id = id.clone();
        let refused = ask(&w.words, &LetIn { id, signer });
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
    }

    assert_eq!(w.server.role(who.signer), None);
    w.server.let_in(&let_in).unwrap();
    assert_eq!(w.server.role(who.signer), Some(Role::LetIn(&who.id)));
    assert_eq!(w.server.head(), &before);
    // Everybody sees it, also the server after a start.
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    assert_eq!(w.server.role(who.signer), Some(Role::LetIn(&who.id)));
    for person in w.everybody().map(|person| person.signer()) {
        assert!(w.server.role(person).is_some());
    }
    let server = w.server.clone();
    for person in w.everybody() {
        let news = person.follow(&server).unwrap();
        assert_eq!(news.let_in, Some(who.clone()));
        assert!(news.changes.is_empty());
    }
    // It is no member.
    let refused = w.mac.list.change(&keys.signing, Edit::NewMain);
    assert_eq!(refused, Err(CannotLock::OtherSigner));
    // Many of them do not stop a change of a device, which ends all of them.
    for name in ["one", "two"] {
        let (_, known) = somebody(name);
        let who = LetIn {
            id: known.id,
            signer: known.device.signer,
        };
        let more = w.server.ask_to_be_let_in(&w.words, &who).unwrap();
        w.server.let_in(&more).unwrap();
    }
    assert_eq!(w.server.role(who.signer), None);
    w.server.let_in(&let_in).unwrap();
    w.server.apply(&change.to_bytes()).unwrap();
    assert_eq!(w.server.role(who.signer), None);
    assert_eq!(w.server.let_in(&let_in), Err(Refused::OtherMembers));
    assert_eq!(w.mac.follow(&w.server).unwrap().let_in, None);
    // The server cannot show the old one, or one of its own.
    let mut view = w.mac.view(&w.server);
    view.let_in = Some(&let_in);
    let read = w.mac.list.follow(&w.mac.keys, &view);
    assert_eq!(read, Err(Refused::OtherMembers));
    let own = SigningKey::random();
    let mut lie = w.server.ask_to_be_let_in(&w.words, &who).unwrap();
    let label = essorun_core::sign::Label::new("essorun/let-in/1");
    let signature = own.sign(label, &lie[65..]).to_bytes();
    lie[1..65].copy_from_slice(&signature);
    assert_eq!(w.server.let_in(&lie), Err(Refused::BadSignature));
}

/// Somebody who was removed knows the words, and tries it with the old keys.
#[test]
fn a_removed_device_is_not_let_in_under_its_old_name() {
    let mut w = World::new();
    let phone = w.phone.signer();
    let before = w.server.clone();
    w.mac.remove(&mut w.server, phone);
    let old = LetIn {
        id: Id::random(),
        signer: phone,
    };
    let refused = w.server.ask_to_be_let_in(&w.words, &old);
    assert_eq!(refused, Err(CannotLock::AlreadyKnown));
    // With a changed program.
    let label = essorun_core::sign::Label::new("essorun/let-in/1");
    let content = [
        &w.server.head().name().to_bytes()[..],
        old.id.as_str().as_bytes(),
        &phone.to_bytes(),
    ]
    .concat();
    let signature = w.words.signing().sign(label, &content).to_bytes();
    let bytes = [&[1][..], &signature, &content].concat();
    assert_eq!(w.server.let_in(&bytes), Err(Refused::BadChange));
    let other = LetIn {
        signer: DeviceKeys::random().id().signer,
        ..old
    };
    assert!(before.ask_to_be_let_in(&w.words, &other).is_ok());
}
