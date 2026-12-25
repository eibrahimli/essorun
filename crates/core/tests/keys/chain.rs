//! The rules of the chain. The phone is in the wrong hands, before and after its
//! removal, and signs links that break one rule each. The server and everybody
//! else must refuse them.

use essorun_core::{
    CannotLock, Refused,
    devices::{DeviceList, Edit, Kind, Known},
    id::Id,
    keys::{DeviceId, DeviceKeys, SigningKey},
    members::{ServerState, ServerView},
    recovery::RecoveryKey,
};

use crate::{
    forge::{Forged, Link, M, link_of, name_of},
    world::{Person, World, somebody, start},
};

/// The next link of the phone.
fn next(w: &World, edit: Edit<'_>) -> Forged {
    Forged::of(&w.phone.make(edit))
}

fn show(link: &[u8]) -> ServerView<'_> {
    ServerView {
        links: vec![link],
        ..Default::default()
    }
}

/// What the server and everybody else say about it. They all say the same.
fn verdict(w: &World, change: &[u8]) -> Result<(), Refused> {
    let server = w.server.clone().apply(change);
    for who in [&w.mac, &w.tablet, &w.vps] {
        let read = who.list.follow(&who.keys, &show(link_of(change)));
        let gone = matches!(read, Err(Refused::Removed(_)));
        let read = read.map(drop);
        assert!(gone && server.is_ok() || read == server, "{read:?}");
    }
    server
}

/// Signed by the phone, and with the words when they are given.
#[track_caller]
fn refused(w: &World, mut forged: Forged, words: Option<&RecoveryKey>, why: Refused) {
    let change = forged.sign(&w.phone.keys.signing, words);
    assert_eq!(verdict(w, &change), Err(why));
}

/// The same way of building it, without anything bad in it.
#[track_caller]
fn accepted(w: &World, mut forged: Forged, words: Option<&RecoveryKey>) {
    let change = forged.sign(&w.phone.keys.signing, words);
    assert_eq!(verdict(w, &change), Ok(()));
}

const BAD: Refused = Refused::BadChange;

#[test]
fn a_link_that_somebody_builds_from_the_tables_counts() {
    let w = World::new();
    let words = RecoveryKey::random();
    accepted(&w, next(&w, Edit::Refresh), None);
    accepted(&w, next(&w, Edit::NewMain), None);
    accepted(&w, next(&w, Edit::NewWords(&words)), Some(&words));
    let signers = &[w.tablet.signer(), w.vps.signer()];
    let words = None;
    accepted(&w, next(&w, Edit::Remove { signers, words }), None);
    accepted(
        &w,
        next(&w, Edit::Add(Kind::Device, &somebody("watch").1)),
        None,
    );
}

#[test]
fn a_link_follows_exactly_one_link() {
    let w = World::new();
    let mut other = next(&w, Edit::NewMain);
    other.link.before = [5; 32];
    refused(&w, other, None, Refused::OtherMembers);
    for number in [0, 3, 4, 6, u64::MAX] {
        let mut other = next(&w, Edit::NewMain);
        other.link.number = number;
        refused(&w, other, None, Refused::OtherMembers);
    }
}

/// Good links, signed by somebody who may not do that.
#[test]
fn only_a_device_of_the_link_before_signs() {
    let mut w = World::new();
    let thief = somebody("thief");
    // The thief is in the new list, but not in the one before it.
    let add = Edit::Add(Kind::Device, &thief.1);
    let mut forged = Forged::of(&w.mac.make(add));
    let stranger = SigningKey::random();
    for by in [
        &stranger,
        &w.vps.keys.signing,
        &w.words.signing(),
        &thief.0.signing,
    ] {
        let change = forged.sign(by, None);
        assert!(verdict(&w, &change).is_err());
    }
    // It says that the Mac signed it.
    let mut link = link_of(&forged.sign(&stranger, None)).to_vec();
    link[1..33].copy_from_slice(&w.mac.signer().to_bytes());
    let taken = verdict(&w, &forged.write(&link));
    assert_eq!(taken, Err(Refused::BadSignature));
    let own = forged.link.devices.last_mut().unwrap();
    own.added_by = thief.1.device.signer.to_bytes();
    let change = forged.sign(&thief.0.signing, None);
    assert_eq!(verdict(&w, &change), Err(Refused::UnknownDevice));
    // The machine makes itself a device.
    let mut forged = next(&w, Edit::NewMain);
    let me = forged.link.machines.remove(0);
    forged.link.devices.push(me);
    let change = forged.sign(&w.vps.keys.signing, None);
    assert_eq!(verdict(&w, &change), Err(Refused::UnknownDevice));

    // The phone was removed, and signs the next number.
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.tablet.follow(&w.server).unwrap();
    w.vps.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.mac.make(Edit::NewMain));
    let change = forged.sign(&w.phone.keys.signing, None);
    assert!(verdict(&w, &change).is_err());
    let link = forged.link.devices[0].clone();
    let own = M::new(
        w.phone.id().as_str(),
        w.phone.known.device,
        &w.phone.keys.signing,
    );
    forged.link.devices.push(M {
        name: link.name,
        ..own
    });
    let change = forged.sign(&w.phone.keys.signing, None);
    assert_eq!(verdict(&w, &change), Err(Refused::UnknownDevice));
}

#[test]
fn whoever_signs_stays_in_the_list() {
    let w = World::new();
    let mut forged = next(&w, Edit::NewMain);
    let me = w.phone.id().as_str().as_bytes();
    forged.link.devices.retain(|m| m.id != me);
    refused(&w, forged, None, BAD);
}

/// Otherwise the old words would still open everything that comes later. The Mac
/// set them, so it knows them.
#[test]
fn the_device_that_set_the_words_leaves_only_with_new_words() {
    let w = World::new();
    let mut forged = next(&w, Edit::NewMain);
    let mac = w.mac.id().as_str().as_bytes();
    forged.link.devices.retain(|m| m.id != mac);
    refused(&w, forged, None, BAD);
    let signers = &[w.mac.signer()];
    let edit = Edit::Remove {
        signers,
        words: None,
    };
    let honest = w.tablet.list.change(&w.tablet.keys.signing, edit);
    assert_eq!(honest, Err(CannotLock::WordsNeeded));
    let words = Some(&w.words);
    let honest = w
        .tablet
        .list
        .change(&w.tablet.keys.signing, Edit::Remove { signers, words });
    assert_eq!(honest, Err(CannotLock::OtherWords));
}

#[test]
fn nobody_is_two_members() {
    let w = World::new();
    let phone = &w.phone.keys.signing;
    let new = || DeviceKeys::random().id();
    // The same id.
    for (id, as_machine) in [(w.vps.id(), false), (w.tablet.id(), true)] {
        let mut forged = next(&w, Edit::NewMain);
        let member = M::new(id.as_str(), new(), phone);
        match as_machine {
            true => forged.link.machines.push(member),
            false => forged.link.devices.push(member),
        }
        refused(&w, forged, None, BAD);
    }
    // The same new signer, as a device and a machine.
    let both = new();
    let mut forged = next(&w, Edit::NewMain);
    let [one, other] = [(); 2].map(|()| M::new(Id::random().as_str(), both, phone));
    forged.link.devices.push(one);
    forged.link.machines.push(other);
    refused(&w, forged.clone(), None, BAD);
    forged.link.machines.pop();
    accepted(&w, forged, None);
    // New words with the signer of a member, and a new member with the one of
    // the new words.
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::NewWords(&words));
    let device = DeviceId {
        signer: words.public().signer,
        ..new()
    };
    let member = M::new(Id::random().as_str(), device, phone);
    forged.link.devices.push(member);
    refused(&w, forged, Some(&words), BAD);
}

#[test]
fn a_new_member_names_who_added_it() {
    let w = World::new();
    for (added_by, good) in [(&w.mac.keys, false), (&w.phone.keys, true)] {
        let mut forged = next(&w, Edit::NewMain);
        let new = DeviceKeys::random().id();
        let new = M::new(Id::random().as_str(), new, &added_by.signing);
        forged.link.devices.push(new);
        match good {
            true => accepted(&w, forged, None),
            false => refused(&w, forged, None, BAD),
        }
    }
}

/// Review 3, fault 1. The phone puts its own lock key next to the tablet, and
/// would read the letters for the tablet after its removal.
#[test]
fn a_member_never_changes() {
    let w = World::new();
    let second = DeviceKeys::random().id();
    let phone = w.phone.signer().to_bytes();
    let changes: [&dyn Fn(&mut M); 4] = [
        &|m| m.receiver = second.receiver.to_bytes(),
        &|m| m.id = *b"0123456789abcdef",
        &|m| m.name = [3; 32],
        &|m| m.added_by = phone,
    ];
    for change in changes {
        for main in [Edit::Refresh, Edit::NewMain] {
            for says_so in [false, true] {
                let mut forged = next(&w, main_again(&main));
                let tablet = forged.link.device(w.tablet.id().as_str());
                change(tablet);
                if says_so {
                    tablet.added_by = phone;
                }
                refused(&w, forged, None, BAD);
            }
        }
    }
    // It becomes a machine.
    let mut forged = next(&w, Edit::NewMain);
    let tablet = forged.link.device(w.tablet.id().as_str()).clone();
    forged.link.devices.retain(|m| *m != tablet);
    forged.link.machines.push(tablet);
    refused(&w, forged.clone(), None, BAD);
    forged.link.machines.last_mut().unwrap().added_by = phone;
    refused(&w, forged, None, BAD);
}

fn main_again(edit: &Edit<'_>) -> Edit<'static> {
    match edit {
        Edit::NewMain => Edit::NewMain,
        _ => Edit::Refresh,
    }
}

/// The phone can only put somebody else in the place of the tablet, and then
/// everybody sees it.
#[test]
fn another_device_with_the_same_id_is_a_new_one() {
    let mut w = World::new();
    let second = DeviceKeys::random();
    let mut forged = next(&w, Edit::NewMain);
    let new = M::new(w.tablet.id().as_str(), second.id(), &w.phone.keys.signing);
    *forged.link.device(w.tablet.id().as_str()) = new;
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    let news = w.mac.follow(&w.server).unwrap();
    let [link] = &news.changes[..] else {
        panic!("one link")
    };
    assert_eq!(link.by.device, w.phone.known.device);
    assert_eq!(link.removed, [(Kind::Device, w.tablet.known.clone())]);
    let [(Kind::Device, added)] = &link.added[..] else {
        panic!("one device")
    };
    assert_eq!((&added.id, added.device), (w.tablet.id(), second.id()));
    assert_ne!(added.name.as_str(), "tablet");
    let by = Refused::Removed(Box::new(w.phone.signer()));
    assert_eq!(w.tablet.follow(&w.server), Err(by));
    // And the app can ask about it when the phone is removed.
    let theirs = w.mac.list.added_by(w.phone.signer());
    assert_eq!(theirs[0].device, second.id());
}

/// Somebody who left does not come back with the old keys, also not when a
/// device in the wrong hands wants it. For a machine, it would mix up which of
/// its keys is the later one.
#[test]
fn old_keys_never_come_back() {
    let mut w = World::new();
    let gone = [w.tablet.signer(), w.vps.signer()];
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    w.phone.follow(&w.server).unwrap();
    let phone = &w.phone.keys.signing;
    for old in [w.tablet.known.device, w.vps.known.device] {
        for as_machine in [false, true] {
            let mut forged = next(&w, Edit::NewMain);
            let new = M::new(Id::random().as_str(), old, phone);
            match as_machine {
                true => forged.link.machines.push(new),
                false => forged.link.devices.push(new),
            }
            let change = forged.sign(phone, None);
            let taken = w.server.clone().apply(&change);
            assert_eq!(taken, Err(BAD));
            let read = w.mac.list.follow(&w.mac.keys, &show(link_of(&change)));
            assert_eq!(read.map(drop), Err(BAD));
        }
        // An honest device says so before.
        let mut again = somebody("again").1;
        again.device = old;
        let edit = Edit::Add(Kind::Device, &again);
        let refused = w.mac.list.change(&w.mac.keys.signing, edit);
        assert_eq!(refused, Err(CannotLock::AlreadyKnown));
    }
}

#[test]
fn new_words_are_signed_with_the_words() {
    let w = World::new();
    let words = RecoveryKey::random();
    let new = || next(&w, Edit::NewWords(&words));
    accepted(&w, new(), Some(&words));
    refused(&w, new(), None, BAD);
    refused(
        &w,
        new(),
        Some(&RecoveryKey::random()),
        Refused::BadSignature,
    );
    // Only the lock key is new.
    let mut forged = next(&w, Edit::NewMain);
    forged.link.words_receiver = words.public().receiver.to_bytes();
    forged.link.words_by = w.phone.signer().to_bytes();
    refused(&w, forged, None, BAD);
    // Nothing is new, but somebody who has the words signs.
    refused(&w, next(&w, Edit::NewMain), Some(&w.words), BAD);
}

#[test]
fn a_link_says_who_set_the_words() {
    let w = World::new();
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::NewWords(&words));
    forged.link.words_by = w.mac.signer().to_bytes();
    refused(&w, forged, Some(&words), BAD);
    let mut forged = next(&w, Edit::NewMain);
    forged.link.words_by = w.phone.signer().to_bytes();
    refused(&w, forged, None, BAD);
}

#[test]
fn a_removed_device_or_new_words_need_a_new_main_key() {
    let w = World::new();
    let mut forged = next(&w, Edit::Refresh);
    let tablet = w.tablet.id().as_str().as_bytes();
    forged.link.devices.retain(|m| m.id != tablet);
    refused(&w, forged, None, BAD);
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::Refresh);
    forged.link.set_words(&words, &w.phone.keys.signing);
    refused(&w, forged, Some(&words), BAD);
    // A machine does not have the main key.
    let mut forged = next(&w, Edit::Refresh);
    forged.link.machines.clear();
    accepted(&w, forged, None);
}

#[test]
fn a_new_main_key_has_the_next_epoch() {
    let w = World::new();
    assert_eq!(w.mac.list.main().epoch, 1);
    for (epoch, good) in [(1, false), (2, true), (3, false), (1 << 60, false)] {
        let mut forged = next(&w, Edit::NewMain);
        forged.link.epoch = epoch;
        match good {
            true => accepted(&w, forged, None),
            false => refused(&w, forged, None, BAD),
        }
    }
    // The epoch alone.
    let mut forged = next(&w, Edit::Refresh);
    forged.link.epoch = 7;
    refused(&w, forged, None, BAD);
}

#[test]
fn a_chain_begins_with_link_1() {
    let mut w = World::new();
    let words = RecoveryKey::random();
    let change = w.phone.make(Edit::NewWords(&words));
    // Link 5 has new words too. But whoever sees only this link does not know
    // what was before.
    assert_eq!(ServerState::start(&change.to_bytes()), Err(BAD));
    w.server.apply(&change.to_bytes()).unwrap();
    let server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    assert_eq!(server, w.server);
    let mut bytes = w.server.to_bytes();
    // Without the links before it.
    let newest = change.to_bytes();
    let at = bytes.windows(newest.len()).position(|part| part == newest);
    bytes.drain(5..at.unwrap() - 4);
    bytes[1..5].copy_from_slice(&[0; 4]);
    assert_eq!(ServerState::from_bytes(&bytes), Err(BAD));
}

#[test]
fn a_single_changed_bit_in_a_link_is_noticed() {
    let w = World::new();
    let change = w.phone.make(Edit::NewMain);
    let good = change.link().to_bytes();
    for place in 0..good.len() {
        let mut bad = good.to_vec();
        bad[place] ^= 1 << (place % 8);
        assert!(w.mac.list.follow(&w.mac.keys, &show(&bad)).is_err());
    }
    assert!(w.mac.list.follow(&w.mac.keys, &show(good)).is_ok());
}

/// Old fault 1. The phone and the server use the tablet, which was off. The
/// tablet is honest, and only adds a watch.
#[test]
fn a_removed_phone_does_not_come_back_through_a_device_that_was_off() {
    let mut w = World::new();
    let mut other = w.server.clone();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    w.vps.follow(&w.server).unwrap();
    // The tablet sees only what the phone did.
    w.phone.change(&mut other, Edit::NewMain);
    w.tablet.follow(&other).unwrap();
    let watch = somebody("watch").1;
    w.tablet.change(&mut other, Edit::Add(Kind::Device, &watch));
    let view = other.view(w.mac.signer(), 4);
    let [of_phone, of_tablet] = view.links[..] else {
        panic!("two links")
    };
    for who in [&w.mac, &w.vps] {
        for links in [&[of_phone, of_tablet][..], &[of_tablet], &[of_phone]] {
            let view = ServerView {
                links: links.to_vec(),
                ..Default::default()
            };
            let read = who.list.follow(&who.keys, &view);
            assert_eq!(read, Err(Refused::OtherMembers));
        }
    }
}

/// The server alone, with a device that was off. It cannot undo the removal of a
/// machine either.
#[test]
fn the_server_alone_cannot_undo_a_removal() {
    let mut w = World::new();
    let mut other = w.server.clone();
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    for name in ["watch", "laptop"] {
        let new = somebody(name).1;
        w.tablet.change(&mut other, Edit::Add(Kind::Device, &new));
        let read = w.mac.follow(&other);
        assert_eq!(read, Err(Refused::OtherMembers));
    }
}

/// Review 3, faults 8 and 8b. The phone fills everything that has an end. Its
/// removal still works, together with everybody that it added.
#[test]
fn a_bad_phone_cannot_make_a_removal_impossible() {
    let mut w = World::new();
    let phone = w.phone.signer();
    let many = |by: &SigningKey, count: usize| {
        let new = |_| M::new(Id::random().as_str(), DeviceKeys::random().id(), by);
        (0..count).map(new).collect::<Vec<_>>()
    };
    // Machines come and go, and at the end everything is full.
    for round in 0..3 {
        let mut forged = next(&w, Edit::Refresh);
        let signing = &w.phone.keys.signing;
        forged.link.machines.truncate(1);
        forged.link.machines.extend(many(signing, 99));
        if round == 2 {
            forged.link.devices.extend(many(signing, 97));
        }
        w.server.apply(&forged.sign(signing, None)).unwrap();
        w.phone.follow(&w.server).unwrap();
    }
    let head = w.server.head();
    assert_eq!((head.devices().len(), head.machines().len()), (100, 100));
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.changes.len(), 3);
    let new = somebody("new").1;
    for kind in [Kind::Device, Kind::Machine] {
        let full = w
            .mac
            .list
            .change(&w.mac.keys.signing, Edit::Add(kind, &new));
        assert_eq!(full.map(drop), Err(CannotLock::TooLarge));
    }
    let theirs = w.mac.list.added_by(phone).into_iter();
    let theirs = theirs.map(|m| m.device.signer).collect::<Vec<_>>();
    assert_eq!(theirs.len(), 97 + 99);
    let gone = [&[phone][..], &theirs].concat();
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    w.tablet.follow(&w.server).unwrap();
    assert_eq!(w.tablet.list, w.mac.list);
    // There is place again, and the words start a new chain.
    w.mac.pair(&mut w.server, Kind::Machine, "vps");
    let old = w.server.restore(&w.words).unwrap();
    assert!(old.complete);
    let (keys, known) = somebody("new mac");
    let again = old
        .list
        .start_again(&known, &keys.signing, &w.words)
        .unwrap();
    assert!(ServerState::start(&again.to_bytes()).is_ok());
}

/// More members than the limit are not even read.
#[test]
fn a_link_has_at_most_100_devices_and_100_machines() {
    let w = World::new();
    let signing = &w.phone.keys.signing;
    for (devices, machines) in [(98, 0), (0, 100)] {
        let mut forged = next(&w, Edit::Refresh);
        let new = |_| M::new(Id::random().as_str(), DeviceKeys::random().id(), signing);
        forged.link.devices.extend((0..devices).map(new));
        forged.link.machines.extend((0..machines).map(new));
        refused(&w, forged, None, Refused::NotReadable);
    }
}

/// The phone adds B, B adds C, and C removes B. C is still there because of the
/// phone.
#[test]
fn an_app_can_ask_who_is_there_because_of_a_device() {
    let mut w = World::new();
    let mut b = w.phone.pair(&mut w.server, Kind::Device, "b");
    let mut c = b.pair(&mut w.server, Kind::Device, "c");
    let (b, phone) = (b.signer(), w.phone.signer());
    c.remove(&mut w.server, b);
    w.mac.follow(&w.server).unwrap();
    let ask = |mac: &Person, who| {
        let theirs = mac.list.added_by(who).into_iter();
        theirs.map(|m| m.device.signer).collect::<Vec<_>>()
    };
    assert_eq!(ask(&w.mac, phone), [c.signer()]);
    assert_eq!(ask(&w.mac, c.signer()), []);
    let of_mac = [phone, w.tablet.signer(), c.signer(), w.vps.signer()];
    assert_eq!(ask(&w.mac, w.mac.signer()), of_mac);
}

/// Every rule for the one who makes a change.
#[test]
fn an_honest_device_is_told_what_does_not_work() {
    let mut w = World::new();
    let try_it = |who: &Person, edit: Edit<'_>| {
        let made = who.list.change(&who.keys.signing, edit);
        made.map(drop).unwrap_err()
    };
    let words = None;
    let remove = |signers| Edit::Remove { signers, words };
    let new = somebody("new").1;
    assert_eq!(try_it(&w.vps, Edit::NewMain), CannotLock::OtherKind);
    assert_eq!(try_it(&w.mac, remove(&[])), CannotLock::NotInList);
    let stranger = [new.device.signer];
    assert_eq!(try_it(&w.mac, remove(&stranger)), CannotLock::NotInList);
    let me = [w.mac.signer()];
    assert_eq!(try_it(&w.mac, remove(&me)), CannotLock::OtherSigner);
    let refused = try_it(&w.mac, Edit::NewWords(&w.words));
    assert_eq!(refused, CannotLock::OtherWords);
    let stranger = w.mac.list.change(&SigningKey::random(), Edit::NewMain);
    assert_eq!(stranger, Err(CannotLock::OtherSigner));

    // Old faults 9 and 12: a used id, and the signer of the words.
    let with = |id: &Id, device: DeviceId| Known {
        id: id.clone(),
        device,
        name: new.name.clone(),
    };
    let known = with(w.vps.id(), new.device);
    let refused = try_it(&w.mac, Edit::Add(Kind::Device, &known));
    assert_eq!(refused, CannotLock::AlreadyKnown);
    let known = with(&new.id, w.words.public());
    let refused = try_it(&w.mac, Edit::Add(Kind::Device, &known));
    assert_eq!(refused, CannotLock::AlreadyKnown);
    assert_eq!(try_it(&w.mac, Edit::Replace(&new)), CannotLock::NotInList);
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    let again = with(w.vps.id(), new.device);
    let refused = try_it(&w.mac, Edit::Add(Kind::Machine, &again));
    assert_eq!(refused, CannotLock::FormerId);
    w.mac.change(&mut w.server, Edit::Replace(&again));
    assert_eq!(
        w.mac.list.present_signer(w.vps.id()),
        Some(new.device.signer)
    );
}

/// Old fault 11. The old chain does not count in the new one, and the other way
/// round.
#[test]
fn a_new_start_is_another_chain() {
    let mut w = World::new();
    let old = w.server.restore(&w.words).unwrap();
    let (keys, known) = somebody("new mac");
    let again = old
        .list
        .start_again(&known, &keys.signing, &w.words)
        .unwrap();
    let server = ServerState::start(&again.to_bytes()).unwrap();
    let view = server.view(known.device.signer, 0);
    let list = DeviceList::started(&again, Some(&old.list), &keys, &view);
    let list = list.unwrap().list;
    let mut new = Person { keys, known, list };
    assert_eq!(w.mac.follow(&server), Err(Refused::OtherMembers));
    assert_eq!(new.follow(&w.server), Err(Refused::OtherMembers));
    w.mac.change(&mut w.server, Edit::NewMain);
    assert_eq!(new.follow(&w.server), Err(Refused::OtherMembers));
    // Two starts never have the same name.
    let names = [(); 2].map(|()| start("mac", &w.words).0.list.members().name());
    assert_ne!(names[0], names[1]);
}

#[test]
fn the_name_of_a_link_covers_all_of_it() {
    let w = World::new();
    let head = w.mac.list.members();
    assert_eq!(name_of(head.to_bytes()), head.name().to_bytes());
    let link = Link::read(head.to_bytes());
    assert_eq!((link.number, link.devices.len()), (4, 3));
    assert_eq!(head.to_bytes().len(), 161 + 176 + 4 + 144 * 4 + 32 * 5);
}
