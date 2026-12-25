//! The 20 faults of the third review once more, where the tests of the builder
//! look only at one way to do it.

use essorun_core::{
    Refused,
    api::Moment,
    command::SeenInMemory,
    devices::{DeviceList, Edit, Kind as Who, Parts},
    entry::Kind,
    envelope::{KeyFor, SessionEnvelope},
    keys::DeviceKeys,
    members::ServerState,
    recovery::RecoveryKey,
};

use crate::{
    forge::{Copy, Forged, LETTER, main_secret},
    tools::{NOW, Session, command, lock, obeys, pair_again},
    world::{World, somebody},
};

fn send(w: &mut World, mut forged: Forged) {
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
}

/// Fault 1, from the other end: whatever the phone does to the receivers in one
/// link, the server takes it or not, and after the removal no key of the phone
/// opens any letter.
#[test]
fn f01_no_key_of_the_phone_opens_a_letter_after_its_removal() {
    for way in 0..5 {
        let mut w = World::new();
        let own = DeviceKeys::random();
        let receiver = own.id().receiver.to_bytes();
        let by = w.phone.signer().to_bytes();
        let (mac, tablet) = (w.mac.id().as_str(), w.tablet.id().as_str());
        let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
        match way {
            0 => forged.link.device(tablet).receiver = receiver,
            1 => {
                let tablet = forged.link.device(tablet);
                (tablet.receiver, tablet.added_by) = (receiver, by);
            }
            2 => forged.link.device(mac).receiver = receiver,
            // Nobody checks the receiver of the words against anything.
            3 => forged.link.words_receiver = receiver,
            _ => {
                let tablet = forged.link.device(tablet);
                (tablet.receiver, tablet.id) = (receiver, *b"0123456789abcdef");
            }
        }
        let change = forged.sign(&w.phone.keys.signing, None);
        let taken = w.server.apply(&change);
        assert_eq!(taken, Err(Refused::BadChange), "way {way}");
        let phone = w.phone.signer();
        let gone = w.mac.make(Edit::Remove {
            signers: &[phone],
            words: None,
        });
        w.server.apply(&gone.to_bytes()).unwrap();
        let gone = Forged::of(&gone);
        for letter in gone.letters.iter().chain([&gone.words_letter]) {
            for keys in [&own, &w.phone.keys] {
                assert!(keys.lock.open(LETTER, letter).is_err(), "way {way}");
            }
        }
    }
}

/// Faults 4 and 5: each device lacks another key, and all of them are honest.
/// After two rounds everybody has everything.
#[test]
fn f04_f05_keys_that_are_spread_over_devices_come_together() {
    let mut w = World::new();
    let mut sessions = vec![Session::new(&w.vps, &["0"])];
    // Each of the three makes a key that the other two never get a letter for.
    for turn in 0..3 {
        let who = [&mut w.mac, &mut w.phone, &mut w.tablet];
        let who = who.into_iter().nth(turn).unwrap();
        let mut view = who.view(&w.server);
        (view.letter, view.copy) = (None, None);
        who.follow_view(&view).unwrap();
        who.change(&mut w.server, Edit::NewMain);
        w.vps.follow(&w.server).unwrap();
        sessions.push(Session::new(&w.vps, &["x"]));
    }
    for (who, at) in [(&w.mac, 1), (&w.phone, 2), (&w.tablet, 3)] {
        let opens = sessions.iter().map(|s| s.read(&who.list).is_ok());
        let opens = opens.collect::<Vec<_>>();
        assert_eq!(opens, (0..4).map(|n| n == 0 || n == at).collect::<Vec<_>>());
    }
    for round in 0..4 {
        for who in [&mut w.mac, &mut w.phone, &mut w.tablet] {
            let news = who.follow(&w.server).unwrap();
            if news.refresh {
                println!("round {round}: {} refreshes", who.known.name);
                who.change(&mut w.server, Edit::Refresh);
            }
        }
    }
    let old = w.server.restore(&w.words).unwrap();
    for list in [&w.mac.list, &w.phone.list, &w.tablet.list, &old.list] {
        for session in &sessions {
            assert!(session.read(list).is_ok());
        }
    }
}

/// Faults 6 and 7. The user never notices the garbage, and only adds a watch.
#[test]
fn f06_f07_any_change_of_an_honest_device_repairs_the_words() {
    for spoil_copy in [false, true] {
        let mut w = World::new();
        w.mac.change(&mut w.server, Edit::NewMain);
        w.phone.follow(&w.server).unwrap();
        let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
        match spoil_copy {
            true => forged.copy = Copy::default().lock(&main_secret(&w.phone.list)),
            false => forged.words_letter = vec![1; 100],
        }
        send(&mut w, forged);
        let news = w.tablet.follow(&w.server).unwrap();
        // Only the copy is something that others can see.
        assert_eq!((news.parts, news.refresh), (Parts::Good, spoil_copy));
        w.mac.follow(&w.server).unwrap();
        w.mac.pair(&mut w.server, Who::Device, "watch");
        let old = w.server.restore(&w.words).unwrap();
        assert!(old.complete);
        assert_eq!(old.list, w.mac.list);
    }
}

/// Fault 9: a daemon that starts again with an old main key in its session keys
/// and a newer list on the server.
#[test]
fn f09_a_daemon_that_was_off_goes_on_at_once() {
    let mut w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    let saved = w.vps.list.to_secret_bytes();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.list = DeviceList::from_own_database(&saved).unwrap();
    // The server does not answer. The job runs, and writes for the old key.
    session.go_on(&w.vps).unwrap();
    session.write(&w.vps, &["two"]);
    w.vps.follow(&w.server).unwrap();
    session.go_on(&w.vps).unwrap();
    session.write(&w.vps, &["three"]);
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two", "three"]);
}

/// Fault 12, for the state: sent again with the next key after a start.
#[test]
fn f12_the_same_state_with_a_new_key_is_no_conflict() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &["one"]);
    let state = |session: &Session, number, text| {
        let (id, key) = (&session.id, &session.key);
        lock(&w.vps, id, key, Kind::Info, number, text).unwrap()
    };
    let mut seen = None;
    let first = state(&session, 1, "working");
    let read = session.keys(&w.mac.list).unwrap();
    let read = read.open_info(&first, &mut seen);
    assert_eq!(read, Ok(b"working".to_vec()));
    session.go_on(&w.vps).unwrap();
    let again = state(&session, 1, "working");
    let keys = session.keys(&w.mac.list).unwrap();
    assert_eq!(keys.open_info(&again, &mut seen), Ok(b"working".to_vec()));
    let other = state(&session, 1, "ready");
    let read = keys.open_info(&other, &mut seen);
    assert_eq!(read, Err(Refused::Conflict(1)));
}

/// Fault 16: a server that lost everything after link 2, 3 or 4, and a device
/// that knows all of it.
#[test]
fn f16_every_older_server_can_be_repaired() {
    let mut w = World::new();
    let mut backups = vec![w.server.to_bytes()];
    for _ in 0..3 {
        w.mac.change(&mut w.server, Edit::NewMain);
        backups.push(w.server.to_bytes());
    }
    backups.pop();
    for backup in backups {
        let mut server = ServerState::from_bytes(&backup).unwrap();
        let read = w.mac.list.follow(&w.mac.keys, &w.mac.view(&server));
        assert_eq!(read, Err(Refused::Older));
        let change = w.mac.make(Edit::Refresh).to_bytes();
        server.catch_up(&w.mac.list.links(), &change).unwrap();
        for who in [&w.mac, &w.tablet, &w.vps] {
            let read = who.list.follow(&who.keys, &who.view(&server)).unwrap();
            assert_eq!(read.list.members(), server.head());
        }
        let old = server.restore(&w.words).unwrap();
        assert!(old.complete);
    }
}

/// Fault 17, for every reason to refuse a command after its signature.
#[test]
fn f17_a_refused_command_never_runs_later() {
    let mut w = World::new();
    let minute = 60 * 1000;
    let seen = &mut SeenInMemory::default();
    // From the future, and then the time comes.
    let order = command(&w.mac, &w.vps, Moment(NOW.0 + 11 * minute));
    let early = order.lock(&w.mac.keys.signing, &w.mac.list).unwrap();
    // From a list that the machine does not have yet.
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    let order = command(&w.mac, &w.vps, NOW);
    let ahead = order.lock(&w.mac.keys.signing, &w.mac.list).unwrap();
    let mut run = |w: &World, order: &essorun_core::command::LockedCommand, now| {
        order.open(&w.vps.keys, w.vps.id(), &w.vps.list, Moment(now), seen)
    };
    let refused = run(&w, &early, NOW.0);
    assert!(matches!(refused, Err(Refused::FromTheFuture(_))));
    let refused = run(&w, &ahead, NOW.0);
    assert!(matches!(refused, Err(Refused::OtherList(..))));
    w.vps.follow(&w.server).unwrap();
    for later in [1, 5, 9, 12, 20] {
        for order in [&early, &ahead] {
            let again = run(&w, order, NOW.0 + later * minute);
            assert!(matches!(again, Err(Refused::Repeated(_))));
        }
    }
}

/// Fault 19, for three machines after each other. No earlier one writes after a
/// later one, whatever it names as the key before.
#[test]
fn f19_only_the_newest_machine_goes_on() {
    let mut w = World::new();
    let id = w.vps.id().clone();
    let mut session = Session::new(&w.vps, &["one"]);
    let old = w.vps.signer();
    w.mac.remove(&mut w.server, old);
    let second = pair_again(&mut w.mac, &mut w.server, &id);
    session.go_on(&second).unwrap();
    session.write(&second, &["two"]);
    w.mac.remove(&mut w.server, second.signer());
    let third = pair_again(&mut w.mac, &mut w.server, &id);
    session.go_on(&third).unwrap();
    session.write(&third, &["three"]);
    let all = ["one", "two", "three"];
    assert_eq!(session.read(&w.mac.list).unwrap(), all);
    // The second one knows the first, and still has its own list.
    let good = session.envelopes.len();
    let last = &session.envelopes[1];
    let (key, more) = session.next(&second, last, 9).unwrap();
    session.envelopes.push(more);
    let keys = session.keys(&w.mac.list).unwrap();
    let lie = lock(&second, &session.id, &key, Kind::Entry, 9, "lie").unwrap();
    let read = keys.open_entry(&lie, 9, &mut None);
    assert!(read.is_err());
    // It is a fork after the second key, so it closes from the third key on.
    // The server can also just hide the third key.
    let read = keys.open_entry(&session.entries[1], 1, &mut None);
    assert_eq!(read, Ok(b"two".to_vec()));
    session.envelopes.truncate(good);
    assert_eq!(session.read(&w.mac.list).unwrap(), all);
}

/// Faults 2, 13, 14 and 15 in one story, seen by a device that was off.
#[test]
fn f02_f13_f14_f15_a_device_that_was_off_sees_who_did_what() {
    let mut w = World::new();
    let words = RecoveryKey::random();
    w.phone.change(&mut w.server, Edit::NewWords(&words));
    let late = Session::new(&w.vps, &["just before"]);
    w.mac.follow(&w.server).unwrap();
    let watch = somebody("tablet").1;
    w.mac.change(&mut w.server, Edit::Add(Who::Device, &watch));
    let news = w.tablet.follow(&w.server).unwrap();
    let by = news.changes.iter().map(|change| change.by.name.as_str());
    assert_eq!(by.collect::<Vec<_>>(), ["phone", "mac"]);
    // Two may have the same name. The ids and who added them differ.
    let added = &news.changes[1].added[0].1;
    assert_eq!((added.name.as_str(), &added.id), ("tablet", &watch.id));
    assert_eq!(late.read(&w.tablet.list).unwrap(), ["just before"]);
    assert!(w.server.restore(&words).unwrap().complete);
    assert!(obeys(&w.vps, &w.mac).is_err(), "the VPS is still behind");
    let new = KeyFor::NewSession;
    let id = essorun_core::id::Id::random();
    let signing = &w.vps.keys.signing;
    assert!(SessionEnvelope::new_key(&w.vps.list, &id, w.vps.id(), signing, new).is_ok());
}
