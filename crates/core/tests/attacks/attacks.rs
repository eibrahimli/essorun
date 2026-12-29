//! Everything else that was tried: crashes between any two saves, a device that
//! was off for a year, words that somebody found, and a pairing code that
//! somebody saw.

use essorun_core::{
    CannotLock, Refused,
    command::SeenInMemory,
    devices::{DeviceList, Edit, Kind as Who, Parts},
    id::Id,
    keys::DeviceKeys,
    members::{Change, ChangeStatus, Role, ServerState},
    pairing::{PairingCode, UnconfirmedOffer, Welcome},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Forged, LETTER, main_secret, private},
    steps::{Copy, NOW, obeys, order, remove_all, restart, run, signs},
    world::{LONG_NAMES, Person, World, somebody},
};

/// Where the app of the Mac stops, and what the office computer does at the same time.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stop {
    Unsent,
    NoAnswer,
    ListNotSaved,
    ChangeStillThere,
}

/// The Mac makes a change and stops at any place. The office computer makes a change
/// before it, after it, or not at all. The Mac then does what the comments say.
#[test]
fn a_crash_between_any_two_saves_loses_nothing() {
    use Stop::*;
    let stops = [Unsent, NoAnswer, ListNotSaved, ChangeStillThere];
    for kind in 0..5 {
        for stop in stops {
            for office_is in ["off", "faster", "slower"] {
                crash(kind, stop, office_is);
            }
        }
    }
}

fn crash(kind: usize, stop: Stop, office_is: &str) {
    let mut w = World::new();
    let copy = Copy::new(&w.vps, &["one"]);
    let (new_words, watch) = (RecoveryKey::random(), somebody(Who::Phone, "watch").1);
    let phone = [w.phone.signer()];
    let make = |mac: &Person| {
        mac.make(match kind {
            0 => Edit::NewMain,
            1 => Edit::NewWords(&new_words),
            2 => Edit::Add(&watch),
            3 => Edit::Remove {
                signers: &phone,
                words: None,
            },
            _ => Edit::Refresh,
        })
    };
    let shown = w.mac.list.number();
    let change = make(&w.mac);
    let mut disk = (w.mac.list.to_secret_bytes(), Some(change.to_bytes()));
    if office_is == "faster" {
        w.office.change(&mut w.server, Edit::NewMain);
    }
    if stop != Stop::Unsent {
        let _ = w.server.apply(&change.to_bytes());
        w.vps.follow(&w.server).unwrap();
    }
    let written = Copy::new(&w.vps, &["between"]);
    if office_is == "slower" {
        w.office.follow(&w.server).unwrap();
        w.office.change(&mut w.server, Edit::NewMain);
    }
    if stop == Stop::ChangeStillThere {
        w.mac.own = Some(change.clone());
        w.mac.follow(&w.server).unwrap();
        disk.0 = w.mac.list.to_secret_bytes();
    }

    // The app starts again.
    w.mac.list = DeviceList::from_own_database(&disk.0).unwrap();
    w.mac.own = disk.1.take().map(|own| Change::from_bytes(&own).unwrap());
    w.mac.follow(&w.server).unwrap();
    let own = w.mac.own.take().unwrap();
    let what = (kind, stop, office_is);
    match own.status(&w.mac.list) {
        ChangeStatus::Accepted => assert_ne!(stop, Stop::Unsent, "{what:?}"),
        ChangeStatus::Pending => {
            assert_eq!((stop, office_is), (Stop::Unsent, "off"));
            w.server.apply(&own.to_bytes()).unwrap();
        }
        ChangeStatus::Different => {
            assert!(office_is != "off", "{what:?}");
            let again = make(&w.mac);
            w.server.apply(&again.to_bytes()).unwrap();
        }
    }
    w.mac.follow(&w.server).unwrap();
    let changes = w.mac.list.changes_since(shown);
    let by_mac = changes
        .iter()
        .filter(|change| change.by.device == w.mac.known.device);
    assert_eq!(by_mac.count(), 1, "{what:?}");
    w.office.follow(&w.server).unwrap();
    assert_eq!(w.office.list, w.mac.list, "{what:?}");
    let words = if kind == 1 { &new_words } else { &w.words };
    let old = w.server.restore(words).unwrap();
    assert!(old.is_complete(), "{what:?}");
    for list in [&w.mac.list, &w.office.list, &old] {
        for copy in [&copy, &written] {
            assert!(copy.read(list).is_ok(), "{what:?}");
        }
    }
}

/// The server took the new start, and the app stops before it saved the new
/// list. It does the last step again, as often as it wants.
#[test]
fn a_crash_after_a_new_start_loses_nothing() {
    let mut w = World::new();
    let copy = Copy::new(&w.vps, &["one"]);
    let signing = &w.mac.keys.signing;
    let words = RecoveryKey::random();
    let change = w.mac.list.start_again(&w.mac.known, signing, &words);
    let saved = change.unwrap().to_bytes();
    let server = ServerState::start(&saved).unwrap();
    for _ in 0..2 {
        restart(&mut w.mac);
        let start = Change::from_bytes(&saved).unwrap();
        // `status` is not for this: "Different" would mean "forget it".
        assert_eq!(w.mac.follow(&server), Err(Refused::OtherMembers));
        assert_eq!(start.status(&w.mac.list), ChangeStatus::Different);
        let view = server.view(w.mac.signer(), 0);
        let new = DeviceList::started(&start, Some(&w.mac.list), &w.mac.keys, &view);
        let new = new.unwrap();
        assert_eq!((new.parts, new.refresh), (Parts::Good, false));
        assert!(new.list.has_main_key() && new.list.is_complete());
        assert_eq!(copy.read(&new.list).unwrap(), ["one"]);
    }
}

/// A year with very much in it: a lost phone, new words, two new machines, a new
/// device, and somebody who used the words.
#[test]
fn a_computer_that_was_off_for_a_year_gets_everything() {
    let mut w = World::new();
    let mut copies = vec![Copy::new(&w.vps, &["0"])];
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    let mut vps = w.vps;
    for month in 0..12 {
        for _ in 0..8 {
            w.mac.change(&mut w.server, Edit::NewMain);
        }
        vps.follow(&w.server).unwrap();
        copies.push(Copy::new(&vps, &["x"]));
        if month % 4 == 3 {
            vps = w.mac.pair_again(&mut w.server, &vps);
            let words = RecoveryKey::random();
            w.mac.change(&mut w.server, Edit::NewWords(&words));
            w.words = words;
        }
    }
    let mut laptop = w.mac.pair(&mut w.server, Who::Computer, "laptop");
    let other = RecoveryKey::random();
    remove_all(&mut laptop, &mut w.server, &[w.mac.signer()], Some(&other));
    vps.follow(&w.server).unwrap();
    // It gives an order before it hears of anything. The machine that it knows
    // is gone, so it cannot do harm.
    let early = order(&w.office, &w.office.list.members().machines()[0].id, NOW);
    assert!(run(&vps, &early, NOW, &mut SeenInMemory::default()).is_err());
    let news = w.office.follow(&w.server).unwrap();
    assert_eq!((news.parts, news.refresh), (Parts::Good, false));
    assert!(w.office.list.is_complete());
    assert_eq!(w.office.list, laptop.list);
    for copy in &copies {
        assert!(copy.read(&w.office.list).is_ok());
    }
    assert_eq!(obeys(&vps, &w.office.keys.signing), Ok(()));
    w.office.change(&mut w.server, Edit::Refresh);
}

/// The removed phone has everything that an honest server ever had, also from
/// later, and all of its own keys.
#[test]
fn a_removed_phone_opens_nothing_that_comes_later() {
    let mut w = World::new();
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    w.vps.follow(&w.server).unwrap();
    let known = private(&w.phone.list).keys;
    let mut later = Vec::new();
    for round in 0..4 {
        let words = RecoveryKey::random();
        let new = somebody(Who::Computer, "new").1;
        let edit = match round {
            0 => Edit::Refresh,
            1 => Edit::Add(&new),
            2 => Edit::NewWords(&words),
            _ => Edit::NewMain,
        };
        let change = w.mac.make(edit);
        w.server.apply(&change.to_bytes()).unwrap();
        w.mac.follow(&w.server).unwrap();
        w.vps.follow(&w.server).unwrap();
        later.push((Forged::of(&change), Copy::new(&w.vps, &["later"])));
        let new = main_secret(&w.mac.list);
        assert!(known.iter().all(|(_, key)| *key != new));
        let view = w.server.view(w.phone.signer(), 0);
        assert_eq!((view.letter, view.copy), (None, None));
    }
    for (parts, copy) in &later {
        for letter in parts.letters.iter().chain([&parts.words_letter]) {
            for (_, key) in &known {
                let key = essorun_core::keys::LockKey::from_secret_bytes(key);
                assert!(key.open(LETTER, letter).is_err());
            }
            assert!(w.phone.keys.lock.open(LETTER, letter).is_err());
        }
        assert_eq!(copy.read(&w.phone.list), Err(Refused::KeyMissing));
    }
}

/// Whoever found the words is let in, and tries to give orders with every key
/// that it has.
#[test]
fn nobody_but_a_device_gives_orders() {
    let mut w = World::new();
    let guest = DeviceKeys::random();
    let (id, signer) = (Id::random(), guest.id().signer);
    let let_in = w.server.ask_to_be_let_in(&w.words, &id, signer).unwrap();
    w.server.let_in(&let_in).unwrap();
    assert_eq!(w.server.role(signer), Some(Role::LetIn(&id)));
    let pi = w.mac.pair(&mut w.server, Who::Machine, "pi");
    w.vps.follow(&w.server).unwrap();
    for by in [
        &guest.signing,
        &w.words.signing(),
        &pi.keys.signing,
        &w.vps.keys.signing,
    ] {
        assert_eq!(obeys(&w.vps, by), Err(Refused::UnknownDevice));
        let made = w.mac.list.change(by, Edit::NewMain);
        assert_eq!(made, Err(CannotLock::OtherSigner));
    }
    assert_eq!(obeys(&w.vps, &w.mac.keys.signing), Ok(()));
}

/// The phone wrote an empty copy, and then all devices were lost. The user types
/// the words. Later the old office computer is found again, and is paired with its list.
#[test]
fn an_old_device_brings_back_what_the_words_did_not_have() {
    let mut w = World::new();
    let copy = Copy::new(&w.vps, &["one"]);
    w.mac.change(&mut w.server, Edit::NewMain);
    w.office.follow(&w.server).unwrap();
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    forged.copy = crate::forge::Copy::default().lock(&main_secret(&w.phone.list));
    signs(&mut w.phone, &mut w.server, &mut forged).unwrap();
    let old = w.server.restore(&w.words).unwrap();
    assert!(!old.is_complete());
    assert_eq!(copy.read(&old), Err(Refused::KeyMissing));

    let (keys, known) = somebody(Who::Computer, "new mac");
    let mut mac = Person {
        keys,
        known,
        list: old,
        own: None,
    };
    let words = RecoveryKey::random();
    let mut server = mac.start_again(&words).unwrap();
    let mut office = mac.pair_again(&mut server, &w.office);
    assert_eq!(copy.read(&office.list).unwrap(), ["one"]);
    assert!(office.follow(&server).unwrap().refresh);
    office.change(&mut server, Edit::Refresh);
    mac.follow(&server).unwrap();
    for list in [&mac.list, &server.restore(&words).unwrap()] {
        assert_eq!(copy.read(list).unwrap(), ["one"]);
        assert!(list.is_complete());
    }
}

/// Somebody saw the code and controls the server. The offer arrives as it is, so
/// the first 6 words are the same on both screens. The welcome is another one.
#[test]
fn a_wrong_welcome_shows_only_in_the_second_words() {
    let mut w = World::new();
    let mut thief = World::new();
    let code = PairingCode::random();
    let (keys, new) = somebody(Who::Machine, "vps");
    let offer = new.offer(&code).unwrap();
    let seen = UnconfirmedOffer::open(&code, Who::Machine, &offer).unwrap();
    assert_eq!(seen.words(), new.offer_words());
    let seen = seen.user_agreed();
    let mut locked = Vec::new();
    for mac in [
        (&mut w.mac, &mut w.server),
        (&mut thief.mac, &mut thief.server),
    ] {
        mac.0.change(mac.1, Edit::Add(&seen));
        locked.push(Welcome::lock(&mac.0.list, &code, &seen).unwrap());
    }
    let shown_by_the_mac = Welcome::words(&seen, &locked[0]);
    let welcome = Welcome::open(&code, &new, &locked[1]).unwrap();
    assert_ne!(welcome.words(), shown_by_the_mac);
    // When the user does not look, the thief gives the orders.
    let view = thief.server.view(new.device.signer, 0);
    let joined = welcome.user_agreed().join(&keys, &view, None).unwrap();
    let vps = Person {
        keys,
        known: new,
        list: joined.list,
        own: None,
    };
    assert_eq!(obeys(&vps, &thief.mac.keys.signing), Ok(()));
}

/// The Mac comes back from an old backup, and a bad server helps the phone that
/// the Mac removed. It is the same as for a machine, and docs/security.md names
/// only machines.
#[test]
fn a_device_from_a_backup_is_like_one_that_did_not_hear_of_a_removal() {
    let mut w = World::new();
    let backup = w.mac.list.to_secret_bytes();
    let mut branch = w.server.clone();
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    w.vps.follow(&w.server).unwrap();
    w.mac.list = DeviceList::from_own_database(&backup).unwrap();
    w.phone.change(&mut branch, Edit::Refresh);
    w.mac.follow(&branch).unwrap();
    let nas = w.mac.pair(&mut branch, Who::Machine, "nas");
    assert_eq!(obeys(&nas, &w.phone.keys.signing), Ok(()));
    w.phone.follow(&branch).unwrap();
    assert!(Copy::new(&nas, &["new"]).read(&w.phone.list).is_ok());
    // The VPS confirmed the removal before, and says so again.
    let says = w.vps.list.confirm(w.vps.id(), &w.vps.keys.signing);
    let (_, agreement) = w.mac.list.check_confirmation(&says).unwrap();
    println!("the VPS and the Mac: {agreement:?}");
    assert_eq!(
        obeys(&w.vps, &w.phone.keys.signing),
        Err(Refused::UnknownDevice)
    );
}

/// The server cuts off a removed phone. It must learn that it was removed. It
/// does not have to see when the user adds a new phone a year later.
#[test]
fn a_removed_phone_does_not_see_later_changes_of_the_list() {
    let mut w = World::new();
    let phone = [w.phone.signer()];
    remove_all(&mut w.mac, &mut w.server, &phone, None);
    let removed = w.server.head().number();
    w.mac.pair(&mut w.server, Who::Phone, "new phone");
    let view = w.server.view(w.phone.signer(), w.phone.list.number());
    let last = view.links.last().unwrap();
    let newest = crate::forge::Link::read(last).number;
    assert_eq!(newest, removed, "it sees everything that comes later");
}

/// The program of the first device was bad from the first minute. It writes the
/// last possible number for the main key. After that, nobody can remove it, and a
/// new start with the old sessions does not work either.
#[test]
fn a_first_link_cannot_make_every_later_change_impossible() {
    let words = RecoveryKey::random();
    let (keys, known) = somebody(Who::Computer, "office");
    let first = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let mut forged = Forged::of(&first);
    forged.set_main(u64::MAX / 2, &[3; 32]);
    let first = forged.sign(&keys.signing, Some(&words));
    let Ok(mut server) = ServerState::start(&first) else {
        return;
    };
    let view = server.view(known.device.signer, 0);
    let start = Change::from_bytes(&first).unwrap();
    let list = DeviceList::started(&start, None, &keys, &view)
        .unwrap()
        .list;
    let mut office = Person {
        keys,
        known,
        list,
        own: None,
    };
    let mac = office.pair(&mut server, Who::Computer, "mac");
    let own = RecoveryKey::random();
    let (signers, own_words) = (&[office.signer()][..], Some(&own));
    let edit = Edit::Remove {
        signers,
        words: own_words,
    };
    let removed = mac.list.change(&mac.keys.signing, edit).map(drop);
    let again = mac.list.start_again(&mac.known, &mac.keys.signing, &own);
    println!(
        "remove: {removed:?}, new start: {:?}",
        again.as_ref().map(drop)
    );
    assert!(removed.is_ok() || again.is_ok());
}

/// Everything that goes through the server or stays there, searched for names,
/// texts and secret keys.
#[test]
fn nothing_that_the_server_sees_has_a_name_a_text_or_a_key() {
    let mut w = World::called(LONG_NAMES);
    let code = PairingCode::random();
    let (keys, new) = somebody(Who::Computer, "Secret-name-of-a-device");
    let offer = new.offer(&code).unwrap();
    w.mac.change(&mut w.server, Edit::Add(&new));
    let welcome = Welcome::lock(&w.mac.list, &code, &new).unwrap();
    let copy = Copy::new(&w.vps, &["Secret-text-of-a-user"]);
    let command = essorun_core::command::Command {
        id: Id::random(),
        from: w.mac.signer(),
        to: w.vps.id().clone(),
        sent: NOW,
        lifetime_seconds: 600,
        request: essorun_core::api::Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: copy.id.clone(),
            text: "Secret-text-of-a-user".to_owned(),
        },
    };
    let command = command.lock(&w.mac.keys.signing, &w.mac.list).unwrap();
    w.vps.follow(&w.server).unwrap();
    let answer = essorun_core::command::Answer {
        command: Id::random(),
        reply: essorun_core::api::Reply::Problem(essorun_core::api::Problem::other(
            "Secret-text-of-a-user",
        )),
    };
    let answer = answer.lock(&w.vps.keys.signing, &w.vps.list, w.mac.signer());
    let id = Id::random();
    let guest = w
        .server
        .ask_to_be_let_in(&w.words, &id, RecoveryKey::random().public().signer);
    let mut all = vec![
        offer,
        welcome,
        command.to_bytes(),
        answer.unwrap().to_bytes(),
        guest.unwrap(),
        w.vps.list.confirm(w.vps.id(), &w.vps.keys.signing),
        w.server.to_bytes(),
        code.slot().as_str().as_bytes().to_vec(),
    ];
    all.extend(copy.envelopes.iter().map(|envelope| envelope.to_bytes()));
    all.extend(copy.entries.iter().map(|entry| entry.to_bytes()));
    let all = all.concat();
    let mut secrets = vec![b"Secret-text-of-a-user".to_vec()];
    secrets.push(main_secret(&w.mac.list).to_vec());
    secrets.push(w.words.to_secret_bytes().to_vec());
    for keys in [&keys, &w.mac.keys, &w.vps.keys] {
        secrets.push(keys.to_secret_bytes()[1..33].to_vec());
        secrets.push(keys.to_secret_bytes()[33..].to_vec());
    }
    let names = private(&w.mac.list).names;
    assert_eq!(names.len(), 5);
    secrets.extend(names.into_iter().map(|(_, name)| name.into_bytes()));
    for secret in &secrets {
        assert!(secret.len() >= 12, "a short one can be there by chance");
        assert!(!all.windows(secret.len()).any(|part| part == secret));
    }
}
