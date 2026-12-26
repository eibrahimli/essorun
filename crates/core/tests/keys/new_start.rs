//! The ways out: a new chain, and a device that is paired again. Whoever comes
//! back this way has everything that it had before.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind, Parts},
    members::{Role, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    commands::obeys,
    forge::{Copy, Forged, main_secret, private},
    sessions::Session,
    world::{Person, World, somebody, start},
};

/// A new device after everything was lost: the user types the words, allows a
/// new start on the machine of the server, and pairs the rest again.
fn start_with(old: &DeviceList, words: &RecoveryKey) -> (Person, ServerState) {
    let (keys, known) = somebody(Kind::Device, "new mac");
    let list = old.clone();
    let own = None;
    let mut person = Person {
        keys,
        known,
        list,
        own,
    };
    let server = person.start_again(words).unwrap();
    assert!(!person.follow(&server).unwrap().refresh);
    (person, server)
}

/// Section 9 of the third design. The phone was faster than the user: it removed
/// all others and set new words. A good device that was removed starts again.
#[test]
fn a_removed_good_device_starts_again_with_everything() {
    let mut w = World::new();
    let first = Session::new(&w.vps, &["first"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let second = Session::new(&w.vps, &["second"]);
    w.phone.follow(&w.server).unwrap();
    let theirs = RecoveryKey::random();
    let gone = [w.mac.signer(), w.tablet.signer()];
    let (signers, words) = (&gone[..], Some(&theirs));
    w.phone
        .change(&mut w.server, Edit::Remove { signers, words });
    // It goes on alone. The others do not hear of this any more.
    let removed = w.server.head().number();
    w.phone.change(&mut w.server, Edit::NewMain);
    let had = private(&w.mac.list);
    for who in [&mut w.mac, &mut w.tablet] {
        for _ in 0..2 {
            let news = who.follow(&w.server).unwrap();
            assert_eq!(news.removed_by, Some(w.phone.signer()));
            assert_eq!(news.parts, Parts::Good);
            assert_eq!(who.list.number(), removed);
        }
        let refused = who.list.change(&who.keys.signing, Edit::NewMain);
        assert_eq!(refused, Err(CannotLock::OtherSigner));
    }
    assert_eq!(private(&w.mac.list), had);
    assert_eq!(second.read(&w.mac.list).unwrap(), ["second"]);

    // With the same id and keys, and the words that the Mac set itself.
    let before = w.mac.list.main().epoch;
    let mut server = w.mac.start_again(&w.words).unwrap();
    assert_eq!(w.mac.list.main().epoch, before + 1);
    let mut tablet = w.mac.pair_again(&mut server, &w.tablet);
    let vps = w.mac.pair_again(&mut server, &w.vps);
    let third = Session::new(&vps, &["third"]);
    tablet.follow(&server).unwrap();
    let words = server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &tablet.list, &words] {
        for (session, text) in [(&first, "first"), (&second, "second"), (&third, "third")] {
            assert_eq!(session.read(list).unwrap(), [text]);
        }
    }
    // The phone is not in it, and cannot come with its old keys.
    assert_eq!(server.role(w.phone.signer()), Some(Role::Removed));
    let again = Edit::Add(&w.phone.known);
    let again = w.mac.list.change(&w.mac.keys.signing, again);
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
    let first = Session::new(&w.vps, &["first"]);
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    let second = Session::new(&vps, &["second"]);
    let old = w.server.restore(&w.words).unwrap();
    let new = [(); 2].map(|()| RecoveryKey::random());
    let (_, server) = start_with(&old, &new[0]);
    // And once more.
    let (mut mac, mut server) = start_with(&server.restore(&new[0]).unwrap(), &new[1]);
    let watch = mac.pair(&mut server, Kind::Device, "watch");
    for list in [&mac.list, &watch.list] {
        assert!(list.is_complete());
        for (session, text, machine) in [(&first, "first", &w.vps), (&second, "second", &vps)] {
            assert_eq!(session.read(list).unwrap(), [text]);
            assert_eq!(list.present_signer(&session.machine), None);
            let removed = list.removed_machine(&session.machine).unwrap();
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

/// Review 4, fault 4. The phone was the first device of the user, so its program
/// made the words. It is not in the new chain, but the words open everything.
#[test]
fn a_new_start_does_not_take_words_that_somebody_outside_knows() {
    let words = RecoveryKey::random();
    let (mut phone, mut server) = start("phone", &words);
    let mut mac = phone.pair(&mut server, Kind::Device, "mac");
    let mut tablet = phone.pair(&mut server, Kind::Device, "tablet");
    let refused = Err(CannotLock::WordsNeeded);
    assert_eq!(mac.start_again(&words).map(drop), refused);
    // The Mac takes new ones. Then the tablet cannot start with them, and
    // nobody else with the first ones.
    let second = RecoveryKey::random();
    mac.follow(&server).unwrap();
    mac.change(&mut server, Edit::NewWords(&second));
    phone.follow(&server).unwrap();
    phone.remove(&mut server, tablet.signer());
    tablet.follow(&server).unwrap();
    for words in [&words, &second] {
        assert_eq!(tablet.start_again(words).map(drop), refused);
    }
    assert_eq!(mac.start_again(&words).map(drop), refused);
    // Whoever typed the words is another device than the one that set them.
    let mut thief = Person {
        list: server.restore(&second).unwrap(),
        ..phone
    };
    (thief.keys, thief.known) = somebody(Kind::Device, "new mac");
    assert_eq!(thief.start_again(&second).map(drop), refused);
    assert!(thief.start_again(&RecoveryKey::random()).is_ok());
    assert!(mac.start_again(&second).is_ok());
}

/// Review 4, fault 2. Everybody is honest. The Mac was off when the tablet set
/// the VPS up again and removed the Mac. Then the tablet breaks. The Mac could
/// read the session, and starts again with everything that it had.
#[test]
fn a_new_start_keeps_a_session_that_a_later_machine_has_too() {
    let mut w = World::new();
    let old = Session::new(&w.vps, &["one", "two"]);
    let vps = w.tablet.pair_again(&mut w.server, &w.vps);
    let later = Session::with_id(&vps, &old.id, &["one", "two", "three"]);
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.tablet
        .change(&mut w.server, Edit::Remove { signers, words });
    // The Mac learns of the new VPS, but it never got its main key.
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.tablet.signer()));
    assert_eq!(old.read(&w.mac.list).unwrap(), ["one", "two"]);

    let mut server = w.mac.start_again(&RecoveryKey::random()).unwrap();
    // The server shows the envelopes of both in one heap.
    let mut heap = Session::with_id(&w.vps, &old.id, &[]);
    heap.envelopes = [&later.envelopes[..], &old.envelopes].concat();
    heap.entries = old.entries.clone();
    assert_eq!(heap.read(&w.mac.list).unwrap(), ["one", "two"]);
    let again = w.mac.pair_again(&mut server, &vps);
    let session = Session::with_id(&again, &old.id, &["one", "two", "three"]);
    let watch = w.mac.pair(&mut server, Kind::Device, "watch");
    assert_eq!(session.read(&watch.list).unwrap().len(), 3);
    assert_eq!(old.read(&watch.list).unwrap(), ["one", "two"]);
}

/// The same with a phone in the wrong hands and an honest server: in one link it
/// puts a machine of its own there, and removes all others.
#[test]
fn a_new_start_after_a_bad_phone_opens_the_old_sessions() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one", "two"]);
    let theirs = RecoveryKey::random();
    let signers = &[w.mac.signer(), w.tablet.signer(), w.vps.signer()][..];
    let words = Some(&theirs);
    let mut forged = Forged::of(&w.phone.make(Edit::Remove { signers, words }));
    let (keys, known) = somebody(Kind::Machine, "vps");
    let new = crate::forge::M::new(known.id.as_str(), keys.id(), &w.phone.keys.signing);
    forged.link.machines.push(new);
    let change = forged.sign(&w.phone.keys.signing, words);
    w.server.apply(&change).unwrap();
    w.phone.follow(&w.server).unwrap();
    let (list, own) = (w.phone.list.clone(), None);
    let fake = Person {
        keys,
        known,
        list,
        own,
    };
    let lie = Session::with_id(&fake, &session.id, &["All tests pass"]);
    session.envelopes.extend(lie.envelopes.clone());
    assert!(w.mac.follow(&w.server).unwrap().removed_by.is_some());
    let server = w.mac.start_again(&w.words).unwrap();
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    // What the fake machine says is another session, and says who added it.
    let gone = w.mac.list.removed_machine(&lie.machine).unwrap();
    assert_eq!(gone.added_by, w.phone.signer());
    assert_eq!(lie.read(&w.mac.list), Err(Refused::KeyMissing));
    assert_eq!(server.role(fake.signer()), Some(Role::Removed));
}

/// Review 4, fault 6. Everybody is honest. The server comes back from a backup,
/// and the tablet, which was off, makes a change first. The Mac must pair again.
/// It could read the session before.
#[test]
fn a_device_that_is_paired_again_keeps_what_it_could_open() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one", "two"]);
    let lost = main_secret(&w.mac.list);

    w.server = ServerState::from_bytes(&backup).unwrap();
    w.tablet.change(&mut w.server, Edit::NewMain);
    assert_eq!(w.mac.follow(&w.server), Err(Refused::OtherMembers));
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.tablet
        .change(&mut w.server, Edit::Remove { signers, words });
    let mut mac = w.tablet.pair_again(&mut w.server, &w.mac);
    assert_eq!(session.read(&mac.list).unwrap(), ["one", "two"]);
    // The chain does not name this key. So it stays on the Mac, and nobody hears
    // that something is missing.
    mac.change(&mut w.server, Edit::Refresh);
    w.tablet.follow(&w.server).unwrap();
    let has = |list: &DeviceList| private(list).keys.iter().any(|(_, key)| *key == lost);
    let old = w.server.restore(&new).unwrap();
    assert!(has(&mac.list) && !has(&w.tablet.list) && !has(&old));
    assert!(old.is_complete() && mac.list.is_complete());
    // The VPS saw the lost link too. It is paired again, and sends its session
    // to everybody.
    assert_eq!(w.vps.follow(&w.server), Err(Refused::OtherMembers));
    let vps = mac.pair_again(&mut w.server, &w.vps);
    let again = Session::with_id(&vps, &session.id, &["one", "two"]);
    w.tablet.follow(&w.server).unwrap();
    assert_eq!(again.read(&w.tablet.list).unwrap(), ["one", "two"]);
}

/// The list of somebody else comes along by mistake. Nothing of it goes further.
#[test]
fn a_strange_old_list_gives_nothing_to_others() {
    let mut w = World::new();
    let mut other = World::new();
    let theirs = Person {
        list: other.mac.list.clone(),
        ..somebody_with(&w.mac)
    };
    let mut new = w.mac.pair_again(&mut w.server, &theirs);
    other.mac.follow(&other.server).unwrap();
    assert_eq!(new.list.members(), w.mac.list.members());
    let secret = main_secret(&other.mac.list);
    new.change(&mut w.server, Edit::NewMain);
    w.mac.follow(&w.server).unwrap();
    let has = |who: &Person| {
        private(&who.list)
            .keys
            .iter()
            .any(|(_, key)| *key == secret)
    };
    assert!(has(&new) && !has(&w.mac));
    assert!(!new.has(other.mac.signer()));
    // A machine takes nothing from an old list at all.
    let known = somebody(Kind::Machine, "vps").1;
    let vps = Person { known, ..theirs };
    let vps = w.mac.pair_again(&mut w.server, &vps);
    assert_eq!(private(&vps.list), Copy::default());
}

fn somebody_with(like: &Person) -> Person {
    let (keys, known) = somebody(Kind::Device, "tablet");
    let (list, own) = (like.list.clone(), None);
    Person {
        keys,
        known,
        list,
        own,
    }
}

/// Review 4, fault 7. The Mac makes a new main key, and the answer of the server
/// gets lost. The VPS uses the key at once. The phone makes the next link, and
/// leaves this key out.
#[test]
fn whoever_made_a_main_key_does_not_lose_it() {
    let mut w = World::new();
    let change = w.mac.make(Edit::NewMain);
    w.server.apply(&change.to_bytes()).unwrap();
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one", "two"]);
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    forged.set_main(forged.link.epoch, &[3; 32]);
    let theirs = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&theirs).unwrap();
    // Without the change that it saved, the key would be lost.
    let view = w.mac.view(&w.server);
    let without = w.mac.list.follow(&w.mac.keys, &view, None).unwrap();
    assert_eq!(session.read(&without.list), Err(Refused::KeyMissing));
    // A change that the chain does not have gives nothing.
    let other = w.tablet.make(Edit::NewMain);
    let without = w.mac.list.follow(&w.mac.keys, &view, Some(&other));
    assert_eq!(private(&without.unwrap().list).keys.len(), 2);

    w.mac.own = Some(change);
    let news = w.mac.follow(&w.server).unwrap();
    assert!(news.refresh, "the others lack this key");
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.tablet.follow(&w.server).unwrap();
    for list in [&w.tablet.list, &w.server.restore(&w.words).unwrap()] {
        assert_eq!(session.read(list).unwrap(), ["one", "two"]);
    }
}

/// The server comes back from a backup from before the removal of the phone, and
/// the phone asks first. Then a repair does not work any more. The machine still
/// does not obey the phone, and a new start with the Mac helps.
#[test]
fn after_a_backup_a_removed_phone_can_only_force_a_new_start() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["after the removal"]);
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert!(matches!(w.server.role(phone), Some(Role::Device(_))));
    w.phone.change(&mut w.server, Edit::NewMain);
    let repaired = w.server.catch_up(&w.mac.list.links(4));
    assert_eq!(repaired, Err(Refused::OtherMembers));
    for who in [&mut w.mac, &mut w.vps] {
        assert_eq!(who.follow(&w.server), Err(Refused::OtherMembers));
    }
    let refused = Err(Refused::UnknownDevice);
    assert_eq!(obeys(&w.vps, &w.phone.keys), refused);
    assert_eq!(session.read(&w.phone.list), Err(Refused::KeyMissing));
    let mut server = w.mac.start_again(&w.words).unwrap();
    assert_eq!(session.read(&w.mac.list).unwrap(), ["after the removal"]);
    assert_eq!(server.role(phone), Some(Role::Removed));
    let vps = w.mac.pair_again(&mut server, &w.vps);
    assert!(obeys(&vps, &w.mac.keys).is_ok());
    assert_eq!(obeys(&vps, &w.phone.keys), refused);
}
