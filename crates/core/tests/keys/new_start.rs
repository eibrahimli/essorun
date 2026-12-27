//! The ways out: a new chain, and a device that is paired again. Whoever comes
//! back this way has everything that it had before.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind, Known, Parts},
    members::{Role, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    commands::{obeys, runs},
    forge::{Copy, Forged, M, MACHINE, main_secret, private},
    sessions::Session,
    world::{Person, World, somebody, start},
};

/// A new device after everything was lost: the user types the words, allows a
/// new start on the machine of the server, and pairs the rest again.
pub fn start_with(kind: Kind, old: &DeviceList, words: &RecoveryKey) -> (Person, ServerState) {
    let (keys, known) = somebody(kind, "new one");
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

/// Section 9 of the third design. The office computer was faster than the user: it removed
/// all others and set new words. A good device that was removed starts again.
#[test]
fn a_removed_good_device_starts_again_with_everything() {
    let mut w = World::new();
    let first = Session::new(&w.vps, &["first"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let second = Session::new(&w.vps, &["second"]);
    w.office.follow(&w.server).unwrap();
    let theirs = RecoveryKey::random();
    let gone = [w.mac.signer(), w.phone.signer()];
    let (signers, words) = (&gone[..], Some(&theirs));
    w.office
        .change(&mut w.server, Edit::Remove { signers, words });
    // It goes on alone. The others do not hear of this any more.
    let removed = w.server.head().number();
    w.office.change(&mut w.server, Edit::NewMain);
    let had = private(&w.mac.list);
    for who in [&mut w.mac, &mut w.phone] {
        for _ in 0..2 {
            let news = who.follow(&w.server).unwrap();
            assert_eq!(news.removed_by, Some(w.office.signer()));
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
    let mut phone = w.mac.pair_again(&mut server, &w.phone);
    let vps = w.mac.pair_again(&mut server, &w.vps);
    let third = Session::new(&vps, &["third"]);
    phone.follow(&server).unwrap();
    let words = server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &phone.list, &words] {
        for (session, text) in [(&first, "first"), (&second, "second"), (&third, "third")] {
            assert_eq!(session.read(list).unwrap(), [text]);
        }
    }
    // The office computer is not in it, and cannot come with its old keys.
    assert_eq!(server.role(w.office.signer()), Some(Role::Removed));
    let again = Edit::Add(&w.office.known);
    let again = w.mac.list.change(&w.mac.keys.signing, again);
    assert_eq!(again, Err(CannotLock::AlreadyKnown));
    assert_eq!(w.office.follow(&server), Err(Refused::OtherMembers));
    // It does not have the new main key.
    let new = main_secret(&w.mac.list);
    let theirs = private(&w.office.list).keys;
    assert!(theirs.iter().all(|(_, key)| *key != new));
}

/// The same with the words, after all devices were lost.
#[test]
fn a_new_start_with_the_words_keeps_everything() {
    let mut w = World::new();
    let first = Session::new(&w.vps, &["first"]);
    let vps = w.mac.pair_again(&mut w.server, &w.vps);
    let second = Session::new(&vps, &["second"]);
    let old = w.server.restore(&w.words).unwrap();
    let new = [(); 2].map(|()| RecoveryKey::random());
    let (_, server) = start_with(Kind::Computer, &old, &new[0]);
    // And once more.
    let old = server.restore(&new[0]).unwrap();
    let (mut mac, mut server) = start_with(Kind::Computer, &old, &new[1]);
    let watch = mac.pair(&mut server, Kind::Phone, "watch");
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
    let own = private(&mac.list);
    assert_eq!(
        (copy.names.len(), copy.keys.len(), copy.for_words),
        (own.names.len(), own.keys.len(), own.for_words)
    );
}

/// The office computer was the first device of the user, so its program
/// made the words. It is not in the new chain, but the words open everything.
#[test]
fn a_new_start_does_not_take_words_that_somebody_outside_knows() {
    let words = RecoveryKey::random();
    let (mut office, mut server) = start(Kind::Computer, "office", &words);
    let mut mac = office.pair(&mut server, Kind::Computer, "mac");
    let mut phone = office.pair(&mut server, Kind::Phone, "phone");
    let refused = Err(CannotLock::WordsNeeded);
    assert_eq!(mac.start_again(&words).map(drop), refused);
    // The Mac takes new ones. Then the phone cannot start with them, and
    // nobody else with the first ones.
    let second = RecoveryKey::random();
    mac.follow(&server).unwrap();
    mac.change(&mut server, Edit::NewWords(&second));
    office.follow(&server).unwrap();
    office.remove(&mut server, phone.signer());
    phone.follow(&server).unwrap();
    for words in [&words, &second] {
        assert_eq!(phone.start_again(words).map(drop), refused);
    }
    assert_eq!(mac.start_again(&words).map(drop), refused);
    // Whoever typed the words is another device than the one that set them.
    let mut thief = Person {
        list: server.restore(&second).unwrap(),
        ..office
    };
    (thief.keys, thief.known) = somebody(Kind::Computer, "new mac");
    assert_eq!(thief.start_again(&second).map(drop), refused);
    assert!(thief.start_again(&RecoveryKey::random()).is_ok());
    assert!(mac.start_again(&second).is_ok());
}

/// The user began with a phone, or has only the phone left, and buys a Mac. The
/// phone cannot add it. So the Mac takes the words and starts again, and nothing is
/// lost.
#[test]
fn a_user_with_only_a_phone_gets_a_computer_with_the_words() {
    let words = RecoveryKey::random();
    let (mut phone, mut server) = start(Kind::Phone, "phone", &words);
    let vps = phone.pair(&mut server, Kind::Machine, "vps");
    let session = Session::new(&vps, &["one"]);
    let new = somebody(Kind::Computer, "mac").1;
    let refused = phone.list.change(&phone.keys.signing, Edit::Add(&new));
    assert_eq!(refused, Err(CannotLock::NeedsComputer));

    let (old, new) = (server.restore(&words).unwrap(), RecoveryKey::random());
    let (mut mac, mut server) = start_with(Kind::Computer, &old, &new);
    let mut phone = mac.pair_again(&mut server, &phone);
    let vps = mac.pair_again(&mut server, &vps);
    phone.follow(&server).unwrap();
    for who in [&mac, &phone] {
        assert!(who.list.is_complete() && runs(who, &vps).is_ok());
        assert_eq!(session.read(&who.list).unwrap(), ["one"]);
    }
    mac.remove(&mut server, phone.signer());
}

/// All devices are gone, and the user types the words on a new phone. Later this
/// phone wants other words, or somebody to leave. It starts again for that. And a
/// computer can come at any time.
#[test]
fn a_phone_that_started_again_is_not_stuck() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["one"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    let words = [(); 3].map(|()| RecoveryKey::random());
    let old = w.server.restore(&w.words).unwrap();
    let (mut phone, mut server) = start_with(Kind::Phone, &old, &words[0]);
    phone.pair(&mut server, Kind::Phone, "watch");
    let vps = phone.pair_again(&mut server, &w.vps);
    assert!(runs(&phone, &vps).is_ok());

    let mut server = phone.start_again(&words[1]).unwrap();
    assert_eq!(server.restore(&words[0]), Err(Refused::OtherKey));
    assert_eq!(server.head().devices().len(), 1);
    let vps = phone.pair_again(&mut server, &vps);
    assert!(runs(&phone, &vps).is_ok());

    let old = server.restore(&words[1]).unwrap();
    let (mac, _) = start_with(Kind::Computer, &old, &words[2]);
    for list in [&phone.list, &mac.list] {
        assert!(list.is_complete());
        assert_eq!(session.read(list).unwrap(), ["one"]);
    }
}

/// Everybody is honest. The Mac was off when the office computer set
/// the VPS up again and removed the Mac. Then the office computer breaks. The Mac could
/// read the session, and starts again with everything that it had.
#[test]
fn a_new_start_keeps_a_session_that_a_later_machine_has_too() {
    let mut w = World::new();
    let old = Session::new(&w.vps, &["one", "two"]);
    let vps = w.office.pair_again(&mut w.server, &w.vps);
    let later = Session::with_id(&vps, &old.id, &["one", "two", "three"]);
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.office
        .change(&mut w.server, Edit::Remove { signers, words });
    // The Mac learns of the new VPS, but it never got its main key.
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.office.signer()));
    assert_eq!(old.read(&w.mac.list).unwrap(), ["one", "two"]);

    let mut server = w.mac.start_again(&RecoveryKey::random()).unwrap();
    // The server shows the envelopes of both in one heap.
    let mut heap = Session::with_id(&w.vps, &old.id, &[]);
    heap.envelopes = [&later.envelopes[..], &old.envelopes].concat();
    heap.entries = old.entries.clone();
    assert_eq!(heap.read(&w.mac.list).unwrap(), ["one", "two"]);
    let again = w.mac.pair_again(&mut server, &vps);
    let session = Session::with_id(&again, &old.id, &["one", "two", "three"]);
    let watch = w.mac.pair(&mut server, Kind::Phone, "watch");
    assert_eq!(session.read(&watch.list).unwrap().len(), 3);
    assert_eq!(old.read(&watch.list).unwrap(), ["one", "two"]);
}

/// The same with an office computer in the wrong hands and an honest server: in one
/// link it puts a machine of its own there, and removes all others.
#[test]
fn a_new_start_after_a_bad_computer_opens_the_old_sessions() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one", "two"]);
    let theirs = RecoveryKey::random();
    let signers = &[w.mac.signer(), w.phone.signer(), w.vps.signer()][..];
    let words = Some(&theirs);
    let mut forged = Forged::of(&w.office.make(Edit::Remove { signers, words }));
    let (keys, known) = somebody(Kind::Machine, "vps");
    let new = M::new(
        MACHINE,
        known.id.as_str(),
        keys.id(),
        &w.office.keys.signing,
    );
    forged.link.machines.push(new);
    let change = forged.sign(&w.office.keys.signing, words);
    w.server.apply(&change).unwrap();
    w.office.follow(&w.server).unwrap();
    let (list, own) = (w.office.list.clone(), None);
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
    assert_eq!(gone.added_by, w.office.signer());
    assert_eq!(lie.read(&w.mac.list), Err(Refused::KeyMissing));
    assert_eq!(server.role(fake.signer()), Some(Role::Removed));
}

/// Everybody is honest. The server comes back from a backup,
/// and the office computer, which was off, makes a change first. The Mac must pair again.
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
    w.office.change(&mut w.server, Edit::NewMain);
    assert_eq!(w.mac.follow(&w.server), Err(Refused::OtherMembers));
    let new = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer()][..], Some(&new));
    w.office
        .change(&mut w.server, Edit::Remove { signers, words });
    let mut mac = w.office.pair_again(&mut w.server, &w.mac);
    assert_eq!(session.read(&mac.list).unwrap(), ["one", "two"]);
    // The chain does not name this key. So it stays on the Mac, and nobody hears
    // that something is missing.
    mac.change(&mut w.server, Edit::Refresh);
    w.office.follow(&w.server).unwrap();
    let has = |list: &DeviceList| private(list).keys.iter().any(|(_, key)| *key == lost);
    let old = w.server.restore(&new).unwrap();
    assert!(has(&mac.list) && !has(&w.office.list) && !has(&old));
    assert!(old.is_complete() && mac.list.is_complete());
    // The VPS saw the lost link too. It is paired again, and sends its session
    // to everybody.
    assert_eq!(w.vps.follow(&w.server), Err(Refused::OtherMembers));
    let vps = mac.pair_again(&mut w.server, &w.vps);
    let again = Session::with_id(&vps, &session.id, &["one", "two"]);
    w.office.follow(&w.server).unwrap();
    assert_eq!(again.read(&w.office.list).unwrap(), ["one", "two"]);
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
    let (keys, known) = somebody(Kind::Computer, "office");
    let (list, own) = (like.list.clone(), None);
    Person {
        keys,
        known,
        list,
        own,
    }
}

/// The Mac makes a new main key, and the answer of the server
/// gets lost. The VPS uses the key at once. The office computer makes the next
/// link, and
/// leaves this key out.
#[test]
fn whoever_made_a_main_key_does_not_lose_it() {
    let mut w = World::new();
    let change = w.mac.make(Edit::NewMain);
    w.server.apply(&change.to_bytes()).unwrap();
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["one", "two"]);
    w.office.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.office.make(Edit::NewMain));
    forged.set_main(forged.link.epoch, &[3; 32]);
    let theirs = forged.sign(&w.office.keys.signing, None);
    w.server.apply(&theirs).unwrap();
    // Without the change that it saved, the key would be lost.
    let view = w.mac.view(&w.server);
    let without = w.mac.list.follow(&w.mac.keys, &view, None).unwrap();
    assert_eq!(session.read(&without.list), Err(Refused::KeyMissing));
    // A change that the chain does not have gives nothing.
    let other = w.mac.make(Edit::NewMain);
    let without = w.mac.list.follow(&w.mac.keys, &view, Some(&other));
    assert_eq!(private(&without.unwrap().list).keys.len(), 2);

    w.mac.own = Some(change);
    let news = w.mac.follow(&w.server).unwrap();
    assert!(news.refresh, "the others lack this key");
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.phone.follow(&w.server).unwrap();
    for list in [&w.phone.list, &w.server.restore(&w.words).unwrap()] {
        assert_eq!(session.read(list).unwrap(), ["one", "two"]);
    }
}

/// The office computer was faster. When the user starts again with the phone, the
/// Mac stays out. So the documents say to take the Mac. It also helps afterwards.
#[test]
fn a_phone_that_starts_again_cannot_add_the_good_computers() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["hello"]);
    let theirs = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer(), w.phone.signer()][..], Some(&theirs));
    w.office
        .change(&mut w.server, Edit::Remove { signers, words });
    for who in [&mut w.phone, &mut w.mac] {
        assert!(who.follow(&w.server).unwrap().removed_by.is_some());
    }
    w.phone.start_again(&RecoveryKey::random()).unwrap();
    let mac = somebody(Kind::Computer, "mac").1;
    let add = |who: &Person| who.list.change(&who.keys.signing, Edit::Add(&mac));
    assert_eq!(add(&w.phone).map(drop), Err(CannotLock::NeedsComputer));

    let mut server = w.mac.start_again(&w.words).unwrap();
    let phone = w.mac.pair_again(&mut server, &w.phone);
    for list in [&w.mac.list, &phone.list] {
        assert_eq!(session.read(list).unwrap(), ["hello"]);
    }
    assert!(add(&w.mac).is_ok());
}

/// The server comes back from a backup, and a phone is first, stolen or not. Then
/// everybody who came after the backup is out, also a computer. The Mac that was
/// used last does not fit either, and the phone cannot pair it again. The Mac starts
/// again, and nothing is lost.
#[test]
fn a_phone_that_is_first_after_a_backup_forces_a_new_start_with_the_computer() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    let mut laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["after the backup"]);
    w.server = ServerState::from_bytes(&backup).unwrap();
    w.phone.change(&mut w.server, Edit::Refresh);
    assert_eq!(w.server.role(laptop.signer()), None);
    let repaired = w.server.clone().catch_up(&w.mac.list.links(4));
    assert_eq!(repaired, Err(Refused::OtherMembers));
    for who in [&mut w.mac, &mut laptop, &mut w.vps] {
        assert_eq!(who.follow(&w.server), Err(Refused::OtherMembers));
    }
    let again = somebody(Kind::Computer, "mac").1;
    let signing = &w.phone.keys.signing;
    let paired = w.phone.list.change(signing, Edit::Add(&again));
    assert_eq!(paired.map(drop), Err(CannotLock::NeedsComputer));

    let mut server = w.mac.start_again(&w.words).unwrap();
    assert!(w.mac.list.is_complete());
    let laptop = w.mac.pair_again(&mut server, &laptop);
    let phone = w.mac.pair_again(&mut server, &w.phone);
    let old = server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &laptop.list, &phone.list, &old] {
        assert_eq!(session.read(list).unwrap(), ["after the backup"]);
    }
}

/// A kind stays the same in one chain. A new start is another chain, and it is
/// made by hand on the machine of the server.
#[test]
fn a_new_start_can_give_the_same_keys_another_kind() {
    let mut w = World::new();
    let signer = w.phone.signer();
    let kind = |server: &ServerState| server.head().devices()[0].kind;
    w.phone.known.kind = Kind::Computer;
    let server = w.phone.start_again(&RecoveryKey::random()).unwrap();
    assert_eq!(server.head().devices()[0].device.signer, signer);
    assert_eq!(kind(&server), Kind::Computer);
}

/// Somebody with the words is let in, and the phone sees the id and the signer. It
/// adds them as a phone. The new start with the words still works.
#[test]
fn a_phone_cannot_use_up_the_id_of_somebody_who_was_let_in() {
    let mut w = World::new();
    let (keys, known) = somebody(Kind::Computer, "new mac");
    let signer = known.device.signer;
    let let_in = w.server.ask_to_be_let_in(&w.words, &known.id, signer);
    w.server.let_in(&let_in.unwrap()).unwrap();
    let as_a_phone = Known {
        kind: Kind::Phone,
        ..known.clone()
    };
    w.phone.change(&mut w.server, Edit::Add(&as_a_phone));
    let old = w.server.restore(&w.words).unwrap();
    let words = RecoveryKey::random();
    let start = old.start_again(&known, &keys.signing, &words).unwrap();
    let server = ServerState::start(&start.to_bytes()).unwrap();
    assert_eq!(server.head().devices()[0].kind, Kind::Computer);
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
    w.phone.change(&mut w.server, Edit::Refresh);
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
