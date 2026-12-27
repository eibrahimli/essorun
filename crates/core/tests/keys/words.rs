//! The 24 words open everything, at any time. And they show who made up a chain.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind},
    id::Id,
    keys::{DeviceKeys, Signer, SigningKey},
    members::{LetIn, Role, ServerState},
    recovery::RecoveryKey,
    sign::Label,
};

use crate::{
    forge::{Copy, Forged, main_secret},
    sessions::Session,
    world::{World, somebody, start},
};

/// Nobody types the words after the removal.
#[test]
fn the_words_open_what_is_before_and_after_a_removal() {
    let mut w = World::new();
    let before = Session::new(&w.vps, &["before"]);
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    let after = Session::new(&w.vps, &["after"]);
    for _ in 0..3 {
        w.mac.change(&mut w.server, Edit::NewMain);
    }
    // The device gets the bytes of the server, and checks them again.
    let server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    let words = RecoveryKey::from_words(&w.words.to_secret_words()).unwrap();
    let old = server.restore(&words).unwrap();
    assert!(old.is_complete());
    assert_eq!(before.read(&old).unwrap(), ["before"]);
    assert_eq!(after.read(&old).unwrap(), ["after"]);
    let vps = &old.members().machines()[0];
    assert_eq!(old.name_of(vps).as_str(), "vps");
    // It reads, and changes nothing in this chain.
    let refused = old.change(&SigningKey::random(), Edit::NewMain);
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
    let (server_device, _) = start(Kind::Computer, "mac", &own);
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
    assert_eq!(main_secret(&old), secret);
}

/// Nobody else sees what is in the letter for the words. A computer in the wrong
/// hands can spoil it, and a phone only the copy. The next change of a good
/// device writes both again.
#[test]
fn a_bad_device_cannot_make_the_words_useless() {
    let garbage = vec![1; 120];
    for by_phone in [false, true] {
        let mut w = World::new();
        let session = Session::new(&w.vps, &["hello"]);
        w.mac.change(&mut w.server, Edit::NewMain);
        let (bad, good) = match by_phone {
            true => (&mut w.phone, &mut w.office),
            false => (&mut w.office, &mut w.mac),
        };
        bad.follow(&w.server).unwrap();
        let mut forged = Forged::of(&bad.make(Edit::Refresh));
        match by_phone {
            true => forged.copy.clone_from(&garbage),
            false => forged.words_letter.clone_from(&garbage),
        }
        let change = forged.sign(&bad.keys.signing, None);
        w.server.apply(&change).unwrap();
        match w.server.restore(&w.words) {
            // Only the copy is bad. The present main key is there.
            Ok(old) => {
                assert!(by_phone && !old.is_complete() && old.has_main_key());
                assert_eq!(session.read(&old), Err(Refused::KeyMissing));
            }
            Err(why) => {
                assert!(!by_phone);
                assert_eq!(why, Refused::BadPartFrom(Box::new(bad.signer())));
            }
        }
        good.follow(&w.server).unwrap();
        good.remove(&mut w.server, bad.signer());
        let old = w.server.restore(&w.words).unwrap();
        assert!(old.is_complete());
        assert_eq!(session.read(&old).unwrap(), ["hello"]);
        assert_eq!(old, good.list);
    }
}

/// The office computer spoils the letter for the words, and hides it from the phone.
/// The phone must keep it, and is not the one to blame. A computer writes it again.
#[test]
fn a_phone_is_not_blamed_for_the_letter_that_it_keeps() {
    let mut w = World::new();
    let mut forged = Forged::of(&w.office.make(Edit::Refresh));
    let main = main_secret(&w.office.list);
    let mut copy = Copy::open(&main, &forged.copy);
    forged.words_letter = vec![1; 80];
    copy.for_words.clone_from(&forged.words_letter);
    forged.copy = copy.lock(&main);
    let change = forged.sign(&w.office.keys.signing, None);
    w.server.apply(&change).unwrap();
    let bad = Err(Refused::BadPartFrom(Box::new(w.office.signer())));
    assert_eq!(w.server.restore(&w.words), bad);
    w.phone.follow(&w.server).unwrap();
    for _ in 0..2 {
        w.phone.change(&mut w.server, Edit::Refresh);
        assert_eq!(w.server.restore(&w.words), bad);
    }
    w.mac.follow(&w.server).unwrap();
    w.mac.change(&mut w.server, Edit::Refresh);
    assert_eq!(w.server.restore(&w.words).unwrap(), w.mac.list);
}

#[test]
fn new_words_end_the_old_ones() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["hello"]);
    let words = RecoveryKey::random();
    let main = w.mac.list.main();
    w.mac.change(&mut w.server, Edit::NewWords(&words));
    assert_eq!(w.mac.list.main().epoch, main.epoch + 1);
    let refused = w.server.restore(&w.words);
    assert_eq!(refused, Err(Refused::OtherKey));
    let old = w.server.restore(&words).unwrap();
    assert_eq!(session.read(&old).unwrap(), ["hello"]);
    // The old words do not open the new letter either.
    let next = Forged::of(&w.mac.make(Edit::Refresh));
    let mut lie = next.clone();
    lie.link.set_words(&w.words, &w.mac.keys.signing);
    let taken = w.server.apply(&lie.sign(&w.mac.keys.signing, None));
    assert_eq!(taken, Err(Refused::BadChange));
}

/// Each start and each change has the letter for the words.
#[test]
fn a_server_never_starts_without_the_letter_for_the_words() {
    let words = RecoveryKey::random();
    let (keys, known) = somebody(Kind::Computer, "mac");
    let change = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let server = ServerState::start(&change.to_bytes()).unwrap();
    assert!(server.restore(&words).is_ok());
    let mut forged = Forged::of(&change);
    let link = forged.link.sign(&keys.signing, Some(&words.signing()));
    forged.words_letter.clear();
    let refused = ServerState::start(&forged.write(&link));
    assert_eq!(refused, Err(Refused::BadChange));
}

fn guest() -> (Id, Signer) {
    (Id::random(), DeviceKeys::random().id().signer)
}

/// It names one link and one device, changes nothing, and
/// stands in the way of nobody.
#[test]
fn whoever_has_the_words_may_look_until_the_next_change() {
    let mut w = World::new();
    let (id, signer) = guest();
    let who = LetIn {
        id: id.clone(),
        signer,
        number: 4,
    };
    let change = w.mac.make(Edit::NewMain);
    let before = w.server.head().clone();
    let ask = |words: &RecoveryKey, id: &Id, signer| w.server.ask_to_be_let_in(words, id, signer);
    let let_in = ask(&w.words, &id, signer).unwrap();
    assert_eq!(let_in.len(), 145);
    let refused = ask(&RecoveryKey::random(), &id, signer);
    assert_eq!(refused, Err(CannotLock::OtherWords));
    // Nobody who is or was a member comes in like this.
    for (id, signer) in [
        (&id, w.phone.signer()),
        (&id, w.vps.signer()),
        (w.phone.id(), signer),
    ] {
        let refused = ask(&w.words, id, signer);
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
    }

    assert_eq!(w.server.role(signer), None);
    w.server.let_in(&let_in).unwrap();
    assert_eq!(w.server.role(signer), Some(Role::LetIn(&id)));
    assert_eq!(w.server.head(), &before);
    // The server still knows it after a start, and changes nothing for others.
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    assert_eq!(w.server.role(signer), Some(Role::LetIn(&id)));
    assert!(matches!(
        w.server.role(w.mac.signer()),
        Some(Role::Device(_))
    ));
    assert!(matches!(
        w.server.role(w.vps.signer()),
        Some(Role::Machine(_))
    ));
    let words = w.words.signing().signer();
    assert_eq!(w.server.role(words), Some(Role::Words));
    // It is no member.
    let refused = w.mac.list.change(&SigningKey::random(), Edit::NewMain);
    assert_eq!(refused, Err(CannotLock::OtherSigner));
    // There is only one at a time. The same one can be sent again.
    let (other, stranger) = guest();
    let more = w.server.ask_to_be_let_in(&w.words, &other, stranger);
    w.server.let_in(&more.unwrap()).unwrap();
    assert_eq!(w.server.role(signer), None);
    assert_eq!(w.server.role(stranger), Some(Role::LetIn(&other)));
    w.server.let_in(&let_in).unwrap();
    assert_eq!(w.server.role(signer), Some(Role::LetIn(&id)));
    assert_eq!(w.mac.follow(&w.server).unwrap().let_ins.len(), 2);
    // They do not stop a change of a device, which ends all of them.
    w.server.apply(&change.to_bytes()).unwrap();
    assert_eq!(w.server.role(signer), None);
    let late = w.server.let_in(&let_in).unwrap_err();
    assert_eq!(late, Refused::ListChanged);
    assert!(late.to_string().contains("changed in the meantime"));
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.let_ins[1], who);
}

/// Everybody hears of it, also when a change came before they
/// asked, and also after new words. The server keeps the last 10.
#[test]
fn everybody_hears_that_somebody_used_the_words() {
    let mut w = World::new();
    let use_words = |w: &mut World| {
        let (id, signer) = guest();
        let let_in = w.server.ask_to_be_let_in(&w.words, &id, signer).unwrap();
        w.server.let_in(&let_in).unwrap();
        let number = w.server.head().number();
        LetIn { id, signer, number }
    };
    let first = use_words(&mut w);
    let words = RecoveryKey::random();
    w.office.change(&mut w.server, Edit::NewWords(&words));
    w.words = words;
    let second = use_words(&mut w);
    w.office.change(&mut w.server, Edit::NewMain);
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    let server = w.server.clone();
    for person in w.everybody() {
        let news = person.follow(&server).unwrap();
        assert_eq!(news.let_ins, [first.clone(), second.clone()]);
    }
    let many = (0..10).map(|_| use_words(&mut w)).collect::<Vec<_>>();
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.let_ins, many);
    assert_eq!(w.server.role(many[0].signer), None);
    let saved = w.server.to_bytes();
    assert_eq!(ServerState::from_bytes(&saved).unwrap(), w.server);
}

/// The server cannot make one up, and what it changes is left out. Also somebody
/// with old words cannot do it.
#[test]
fn only_the_words_of_that_time_let_somebody_in() {
    let mut w = World::new();
    let label = Label::new("essorun/let-in/1");
    let (id, signer) = guest();
    let forge = |head: &[u8; 32], by: &SigningKey| {
        let content = [&head[..], id.as_str().as_bytes(), &signer.to_bytes()].concat();
        let signature = by.sign(label, &content).to_bytes();
        [&[1][..], &signature, &content].concat()
    };
    let before = w.server.head().name().to_bytes();
    let good = w.server.ask_to_be_let_in(&w.words, &id, signer).unwrap();
    assert_eq!(forge(&before, &w.words.signing()), good);
    let words = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&words));
    let now = w.server.head().name().to_bytes();
    let bad = Refused::BadSignature;
    for (lie, why) in [
        (forge(&now, &SigningKey::random()), bad.clone()),
        (forge(&now, &w.words.signing()), bad.clone()),
        (forge(&before, &words.signing()), bad),
        (forge(&[5; 32], &words.signing()), Refused::OtherMembers),
        (good.clone(), Refused::ListChanged),
    ] {
        assert_eq!(w.server.let_in(&lie), Err(why.clone()));
        let mut view = w.mac.view(&w.server);
        view.let_ins = vec![&lie, &good];
        let read = w.mac.list.follow(&w.mac.keys, &view, None).unwrap();
        // The good one is old, and everybody may see it.
        let expected = 1 + usize::from(why == Refused::ListChanged);
        assert_eq!(read.let_ins.len(), expected);
        // A saved server with a lie is not good.
        let mut saved = w.server.to_bytes();
        let count = saved.len() - 4;
        assert_eq!(saved[count..], [0; 4]);
        saved[count..].copy_from_slice(&1u32.to_be_bytes());
        saved.extend(crate::forge::part(&lie));
        let read = ServerState::from_bytes(&saved);
        assert_eq!(read.is_ok(), why == Refused::ListChanged);
    }
}

/// Somebody who was removed knows the words, and tries it with the old keys.
#[test]
fn a_removed_device_is_not_let_in_under_its_old_name() {
    let mut w = World::new();
    let phone = w.phone.signer();
    let before = w.server.clone();
    w.mac.remove(&mut w.server, phone);
    let (id, new) = guest();
    let label = Label::new("essorun/let-in/1");
    for (id, signer) in [(&id, phone), (w.phone.id(), new)] {
        let refused = w.server.ask_to_be_let_in(&w.words, id, signer);
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
        // With a changed program.
        let content = [
            &w.server.head().name().to_bytes()[..],
            id.as_str().as_bytes(),
            &signer.to_bytes(),
        ];
        let content = content.concat();
        let signature = w.words.signing().sign(label, &content).to_bytes();
        let bytes = [&[1][..], &signature, &content].concat();
        assert_eq!(w.server.let_in(&bytes), Err(Refused::BadChange));
    }
    assert!(before.ask_to_be_let_in(&w.words, &id, new).is_ok());
}

/// A let-in that was saved with an old server state counts
/// there again, and ends with the repair.
#[test]
fn an_old_guest_does_not_survive_a_repaired_server() {
    let mut w = World::new();
    let (id, signer) = guest();
    let let_in = w.server.ask_to_be_let_in(&w.words, &id, signer).unwrap();
    w.server.let_in(&let_in).unwrap();
    let backup = w.server.to_bytes();
    w.mac
        .change(&mut w.server, Edit::NewWords(&RecoveryKey::random()));
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert!(w.server.role(signer).is_some());
    w.server.catch_up(&w.mac.list.links(4)).unwrap();
    assert_eq!(w.server.role(signer), None);
    assert_eq!(w.server.let_in(&let_in), Err(Refused::ListChanged));
}

/// The server tells a removed device that it was removed, and
/// a stranger nothing.
#[test]
fn a_server_can_tell_somebody_who_was_removed_from_a_stranger() {
    let mut w = World::new();
    let gone = [w.phone.signer(), w.vps.signer()];
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let new_words = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&new_words));
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    for signer in gone {
        assert_eq!(w.server.role(signer), Some(Role::Removed));
        let view = w.server.view(signer, 4);
        assert_eq!((view.letter, view.copy), (None, None));
    }
    // Old words are nobody.
    for stranger in [guest().1, w.words.signing().signer()] {
        assert_eq!(w.server.role(stranger), None);
    }
}
