//! The rules of the chain that count for every device. The office computer is in the
//! wrong hands, before and after its removal, and signs links that break one rule
//! each. The server and everybody else must refuse them. What a phone may not do
//! besides is in [`phone`](crate::phone).

use essorun_core::{
    CannotLock, Refused,
    devices::{Edit, Kind, Known},
    id::Id,
    keys::{DeviceId, DeviceKeys, SigningKey},
    members::{ServerState, ServerView},
    pairing::{PairingCode, Welcome},
    recovery::RecoveryKey,
};

use crate::{
    floods::{flood, give, new_member},
    forge::{COMPUTER, Cut, Forged, Link, M, MACHINE, PHONE, link_of, name_of, part},
    world::{Person, World, somebody, start},
};

/// The next link of the office computer.
fn next(w: &World, edit: Edit<'_>) -> Forged {
    Forged::of(&w.office.make(edit))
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
    for who in [&w.mac, &w.phone, &w.vps] {
        let read = who.list.follow(&who.keys, &show(link_of(change)), None);
        assert_eq!(read.map(drop), server);
    }
    server
}

/// Signed by the office computer, and with the words when they are given.
#[track_caller]
fn refused(w: &World, mut forged: Forged, words: Option<&RecoveryKey>, why: Refused) {
    let change = forged.sign(&w.office.keys.signing, words);
    assert_eq!(verdict(w, &change), Err(why));
}

/// The same way of building it, without anything bad in it.
#[track_caller]
fn accepted(w: &World, mut forged: Forged, words: Option<&RecoveryKey>) {
    let change = forged.sign(&w.office.keys.signing, words);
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
    let signers = &[w.phone.signer(), w.vps.signer()];
    let words = None;
    accepted(&w, next(&w, Edit::Remove { signers, words }), None);
    accepted(
        &w,
        next(&w, Edit::Add(&somebody(Kind::Phone, "watch").1)),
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
    let thief = somebody(Kind::Computer, "thief");
    // The thief is in the new list, but not in the one before it.
    let add = Edit::Add(&thief.1);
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
    let me = M {
        kind: COMPUTER,
        ..forged.link.machines.remove(0)
    };
    forged.link.devices.push(me);
    let change = forged.sign(&w.vps.keys.signing, None);
    assert_eq!(verdict(&w, &change), Err(Refused::UnknownDevice));

    // The office computer was removed, and signs the next number.
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.phone.follow(&w.server).unwrap();
    w.vps.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.mac.make(Edit::NewMain));
    let change = forged.sign(&w.office.keys.signing, None);
    assert!(verdict(&w, &change).is_err());
    let link = forged.link.devices[0].clone();
    let own = M::new(
        COMPUTER,
        w.office.id().as_str(),
        w.office.known.device,
        &w.office.keys.signing,
    );
    forged.link.devices.push(M {
        name: link.name,
        ..own
    });
    let change = forged.sign(&w.office.keys.signing, None);
    assert_eq!(verdict(&w, &change), Err(Refused::UnknownDevice));
}

#[test]
fn whoever_signs_stays_in_the_list() {
    let w = World::new();
    let mut forged = next(&w, Edit::NewMain);
    let me = w.office.id().as_str().as_bytes();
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
    let honest = w.office.list.change(&w.office.keys.signing, edit);
    assert_eq!(honest, Err(CannotLock::WordsNeeded));
    let words = Some(&w.words);
    let honest = w
        .office
        .list
        .change(&w.office.keys.signing, Edit::Remove { signers, words });
    assert_eq!(honest, Err(CannotLock::OtherWords));
}

#[test]
fn nobody_is_two_members() {
    let w = World::new();
    let office = &w.office.keys.signing;
    let new = || DeviceKeys::random().id();
    // The same id.
    for (id, as_machine) in [(w.vps.id(), false), (w.phone.id(), true)] {
        let mut forged = next(&w, Edit::NewMain);
        let member = |kind| M::new(kind, id.as_str(), new(), office);
        match as_machine {
            true => forged.link.machines.push(member(MACHINE)),
            false => forged.link.devices.push(member(PHONE)),
        }
        refused(&w, forged, None, BAD);
    }
    // The words as a member.
    let mut forged = next(&w, Edit::NewMain);
    let device = DeviceId {
        signer: w.words.public().signer,
        ..new()
    };
    let member = M::new(MACHINE, Id::random().as_str(), device, office);
    forged.link.machines.push(member);
    refused(&w, forged, None, BAD);
    // New words, and a new member with the same signer.
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::NewWords(&words));
    let device = DeviceId {
        signer: words.public().signer,
        ..new()
    };
    let member = M::new(PHONE, Id::random().as_str(), device, office);
    forged.link.devices.push(member);
    refused(&w, forged, Some(&words), BAD);
}

#[test]
fn a_new_member_names_who_added_it() {
    let w = World::new();
    for (added_by, good) in [(&w.mac.keys, false), (&w.office.keys, true)] {
        let mut forged = next(&w, Edit::NewMain);
        let new = DeviceKeys::random().id();
        let new = M::new(PHONE, Id::random().as_str(), new, &added_by.signing);
        forged.link.devices.push(new);
        match good {
            true => accepted(&w, forged, None),
            false => refused(&w, forged, None, BAD),
        }
    }
}

/// The office computer puts its own lock key next to the phone, and
/// would read the letters for the phone after its removal.
#[test]
fn a_member_never_changes() {
    let w = World::new();
    let second = DeviceKeys::random().id();
    let office = w.office.signer().to_bytes();
    let changes: [&dyn Fn(&mut M); 5] = [
        &|m| m.kind = COMPUTER,
        &|m| m.receiver = second.receiver.to_bytes(),
        &|m| m.id = *b"0123456789abcdef",
        &|m| m.name = [3; 32],
        &|m| m.added_by = office,
    ];
    for change in changes {
        for main in [Edit::Refresh, Edit::NewMain] {
            for says_so in [false, true] {
                let mut forged = next(&w, main_again(&main));
                let phone = forged.link.device(w.phone.id().as_str());
                change(phone);
                if says_so {
                    phone.added_by = office;
                }
                refused(&w, forged, None, BAD);
            }
        }
    }
    // It becomes a machine.
    let mut forged = next(&w, Edit::NewMain);
    let phone = forged.link.device(w.phone.id().as_str()).clone();
    forged.link.devices.retain(|m| *m != phone);
    forged.link.machines.push(phone);
    refused(&w, forged.clone(), None, BAD);
    forged.link.machines.last_mut().unwrap().kind = MACHINE;
    refused(&w, forged.clone(), None, BAD);
    forged.link.machines.last_mut().unwrap().added_by = office;
    refused(&w, forged, None, BAD);
}

fn main_again(edit: &Edit<'_>) -> Edit<'static> {
    match edit {
        Edit::NewMain => Edit::NewMain,
        _ => Edit::Refresh,
    }
}

/// One id belongs to one signer for ever, and somebody who
/// left does not come back: not with the old keys, not with the old id, and also
/// not when a device in the wrong hands wants it.
#[test]
fn an_id_and_keys_count_only_once() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    let pi = w.mac.pair(&mut w.server, Kind::Machine, "pi");
    let gone = [laptop.signer(), pi.signer()];
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let server = w.server.clone();
    for who in w.everybody() {
        who.follow(&server).unwrap();
    }
    let office = &w.office.keys.signing;
    let mut tried = 0;
    for old in [&laptop, &pi, &w.phone, &w.vps] {
        let (id, device) = (old.id().as_str(), old.known.device);
        let fresh = (Id::random(), DeviceKeys::random().id());
        for (id, device, good) in [
            (id, device, false),
            (id, fresh.1, false),
            (fresh.0.as_str(), device, false),
            (fresh.0.as_str(), fresh.1, true),
        ] {
            for as_machine in [false, true] {
                // The one from before goes in the same link, when it is there.
                let mut forged = next(&w, Edit::NewMain);
                let new = |kind| M::new(kind, id, device, office);
                forged.link.devices.retain(|m| m.id != id.as_bytes());
                forged.link.machines.retain(|m| m.id != id.as_bytes());
                match as_machine {
                    true => forged.link.machines.push(new(MACHINE)),
                    false => forged.link.devices.push(new(COMPUTER)),
                }
                match good {
                    true => accepted(&w, forged, None),
                    false => refused(&w, forged, None, BAD),
                }
                tried += 1;
            }
        }
        // An honest device says so before, and what helps.
        for (id, device) in [(old.id(), fresh.1), (&fresh.0, device)] {
            let again = Known {
                id: id.clone(),
                device,
                ..old.known.clone()
            };
            let made = w.mac.list.change(&w.mac.keys.signing, Edit::Add(&again));
            let refused = made.unwrap_err();
            assert_eq!(refused, CannotLock::AlreadyKnown);
            assert!(refused.to_string().contains("Start the pairing again"));
        }
    }
    assert_eq!(tried, 32);
    // Also after the server and everybody else started again.
    w.server = ServerState::from_bytes(&w.server.to_bytes()).unwrap();
    let mut forged = next(&w, Edit::Refresh);
    let new = M::new(MACHINE, pi.id().as_str(), DeviceKeys::random().id(), office);
    forged.link.machines.push(new);
    refused(&w, forged, None, BAD);
}

/// A link with many new members costs everybody much
/// time, for ever.
#[test]
fn a_link_brings_at_most_one_new_member() {
    let w = World::new();
    let office = &w.office.keys.signing;
    for (devices, machines, good) in [(0, 1, true), (1, 0, true), (1, 1, false), (0, 2, false)] {
        let mut forged = next(&w, Edit::NewMain);
        let new = |kind| move |_| new_member(kind, office);
        forged.link.devices.extend((0..devices).map(new(PHONE)));
        forged.link.machines.extend((0..machines).map(new(MACHINE)));
        match good {
            true => accepted(&w, forged, None),
            false => refused(&w, forged, None, BAD),
        }
    }
    // Everybody keeps the place, so that a new list is quickly compared.
    let mut forged = next(&w, Edit::NewMain);
    forged.link.devices.swap(1, 2);
    refused(&w, forged, None, BAD);
    let mut forged = next(&w, Edit::NewMain);
    forged.link.machines.insert(0, new_member(MACHINE, office));
    refused(&w, forged, None, BAD);
    // Any number can leave, and one can come in the same link.
    let mut forged = next(&w, Edit::NewMain);
    let me = w.office.signer().to_bytes();
    forged.link.devices.retain(|m| m.signer == me);
    forged.link.machines = vec![new_member(MACHINE, office)];
    let words = RecoveryKey::random();
    forged.link.set_words(&words, office);
    accepted(&w, forged, Some(&words));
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
    forged.link.words_by = w.office.signer().to_bytes();
    refused(&w, forged, None, BAD);
    // Nothing is new, but somebody who has the words signs.
    refused(&w, next(&w, Edit::NewMain), Some(&w.words), BAD);
}

/// Somebody may know them. For example, a removed laptop has its own keys, and
/// would read everything as "the words".
#[test]
fn words_that_counted_once_never_come_back() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    w.mac.remove(&mut w.server, laptop.signer());
    let second = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&second));
    let third = RecoveryKey::random();
    w.mac.change(&mut w.server, Edit::NewWords(&third));
    for old in [&w.words, &second, &third] {
        let signing = &w.mac.keys.signing;
        let again = w.mac.list.change(signing, Edit::NewWords(old));
        assert_eq!(again, Err(CannotLock::OtherWords));
    }
    let server = w.server.clone();
    for who in w.everybody() {
        who.follow(&server).unwrap();
    }
    let office = &w.office.keys.signing;
    for old in [&w.words, &second] {
        let mut forged = next(&w, Edit::NewMain);
        forged.link.set_words(old, office);
        refused(&w, forged, Some(old), BAD);
    }
    let mut forged = next(&w, Edit::NewMain);
    let device = laptop.known.device;
    forged.link.words = device.signer.to_bytes();
    forged.link.words_receiver = device.receiver.to_bytes();
    forged.link.words_by = office.signer().to_bytes();
    forged.fit();
    let link = forged.link.sign(office, Some(&laptop.keys.signing));
    assert_eq!(verdict(&w, &forged.write(&link)), Err(BAD));
}

#[test]
fn a_link_says_who_set_the_words() {
    let w = World::new();
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::NewWords(&words));
    forged.link.words_by = w.mac.signer().to_bytes();
    refused(&w, forged, Some(&words), BAD);
    let mut forged = next(&w, Edit::NewMain);
    forged.link.words_by = w.office.signer().to_bytes();
    refused(&w, forged, None, BAD);
}

#[test]
fn a_removed_device_or_new_words_need_a_new_main_key() {
    let w = World::new();
    let mut forged = next(&w, Edit::Refresh);
    let phone = w.phone.id().as_str().as_bytes();
    forged.link.devices.retain(|m| m.id != phone);
    refused(&w, forged, None, BAD);
    let words = RecoveryKey::random();
    let mut forged = next(&w, Edit::Refresh);
    forged.link.set_words(&words, &w.office.keys.signing);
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
    let change = w.office.make(Edit::NewWords(&words));
    // Link 5 has new words too. But whoever sees only this link does not know
    // what was before.
    assert_eq!(ServerState::start(&change.to_bytes()), Err(BAD));
    w.server.apply(&change.to_bytes()).unwrap();
    let saved = w.server.to_bytes();
    assert_eq!(ServerState::from_bytes(&saved).unwrap(), w.server);
    // The same without the links before it.
    let mut cut = Cut(&saved[1..]);
    let links = (0..cut.number(4)).map(|_| cut.part()).collect::<Vec<_>>();
    assert_eq!(links.len(), 5);
    let with = |links: &[&[u8]]| {
        let count = (links.len() as u32).to_be_bytes();
        let links = links.iter().flat_map(|link| part(link)).collect::<Vec<_>>();
        ServerState::from_bytes(&[&[1][..], &count, &links, cut.0].concat())
    };
    assert_eq!(with(&links).unwrap(), w.server);
    assert_eq!(with(&links[4..]), Err(BAD));
    assert_eq!(with(&links[1..]), Err(BAD));
    assert_eq!(with(&[]), Err(Refused::NotReadable));
}

/// Also the rule of one id and one signer in a new start.
#[test]
fn the_first_link_has_rules_too() {
    let mut w = World::new();
    let laptop = w.mac.pair(&mut w.server, Kind::Computer, "laptop");
    w.mac.remove(&mut w.server, laptop.signer());
    let signing = &w.mac.keys.signing;
    let words = RecoveryKey::random();
    let start = w.mac.list.start_again(&w.mac.known, signing, &words);
    let good = Forged::of(&start.unwrap());
    let try_it = |change: &dyn Fn(&mut Link), words: Option<&RecoveryKey>| {
        let mut forged = good.clone();
        change(&mut forged.link);
        ServerState::start(&forged.sign(signing, words)).map(drop)
    };
    let words = Some(&words);
    assert_eq!(try_it(&|_| (), words), Ok(()));
    assert_eq!(try_it(&|_| (), None), Err(BAD));
    assert_eq!(try_it(&|link| link.before = [5; 32], words), Err(BAD));
    let second = |link: &mut Link| (link.number, link.past) = (2, Vec::new());
    assert_eq!(try_it(&second, words), Err(BAD));
    let more = |kind| new_member(kind, signing);
    assert_eq!(
        try_it(&|link| link.machines.push(more(MACHINE)), words),
        Err(BAD)
    );
    assert_eq!(
        try_it(&|link| link.devices.push(more(PHONE)), words),
        Err(BAD)
    );
    // The Mac was there before. With a new id or new keys, it is only half new.
    let id = more(COMPUTER).id;
    assert_eq!(try_it(&|link| link.devices[0].id = id, words), Err(BAD));
    let id = laptop.id().as_str().as_bytes().try_into().unwrap();
    assert_eq!(try_it(&|link| link.devices[0].id = id, words), Err(BAD));
    let half = Known {
        id: Id::random(),
        ..w.mac.known.clone()
    };
    let start = |this: &Known, by: &SigningKey| {
        let words = RecoveryKey::random();
        w.mac.list.start_again(this, by, &words).map(drop)
    };
    assert_eq!(start(&half, signing), Err(CannotLock::AlreadyKnown));
    let (keys, new) = somebody(Kind::Computer, "mac");
    assert_eq!(start(&new, &keys.signing), Ok(()));
    let half = Known {
        id: w.mac.id().clone(),
        ..new.clone()
    };
    assert_eq!(start(&half, &keys.signing), Err(CannotLock::AlreadyKnown));
    assert_eq!(start(&new, signing), Err(CannotLock::OtherSigner));
    let machine = Known {
        kind: Kind::Machine,
        ..new
    };
    let refused = start(&machine, &keys.signing);
    assert_eq!(refused, Err(CannotLock::OtherKind));
}

#[test]
fn a_single_changed_bit_in_a_link_is_noticed() {
    let w = World::new();
    let change = w.office.make(Edit::NewMain);
    let good = change.link().to_bytes();
    for place in 0..good.len() {
        let mut bad = good.to_vec();
        bad[place] ^= 1 << (place % 8);
        assert!(w.mac.list.follow(&w.mac.keys, &show(&bad), None).is_err());
    }
    assert!(w.mac.list.follow(&w.mac.keys, &show(good), None).is_ok());
}

/// The office computer and the server use the phone, which was off. The
/// phone is honest, and only adds a watch.
#[test]
fn a_removed_computer_does_not_come_back_through_a_device_that_was_off() {
    let mut w = World::new();
    let mut other = w.server.clone();
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.vps.follow(&w.server).unwrap();
    // The phone sees only what the office computer did.
    w.office.change(&mut other, Edit::NewMain);
    w.phone.follow(&other).unwrap();
    let watch = somebody(Kind::Phone, "watch").1;
    w.phone.change(&mut other, Edit::Add(&watch));
    let view = other.view(w.mac.signer(), 4);
    let [of_office, of_phone] = view.links[..] else {
        panic!("two links")
    };
    for who in [&w.mac, &w.vps] {
        for links in [&[of_office, of_phone][..], &[of_phone], &[of_office]] {
            let view = ServerView {
                links: links.to_vec(),
                ..Default::default()
            };
            let read = who.list.follow(&who.keys, &view, None);
            assert_eq!(read, Err(Refused::OtherMembers));
        }
    }
}

/// The removed office computer adds the same new one in its own
/// branch, and the server shows this one, or both of them mixed.
#[test]
fn a_new_member_cannot_be_shown_a_branch_with_a_removed_computer() {
    let mut w = World::new();
    let mut other = w.server.clone();
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    for kind in [Kind::Computer, Kind::Machine] {
        let (keys, new) = somebody(kind, "new");
        w.office.follow(&other).unwrap();
        for (who, server) in [(&mut w.mac, &mut w.server), (&mut w.office, &mut other)] {
            who.change(server, Edit::Add(&new));
        }
        let code = PairingCode::random();
        let locked = Welcome::lock(&w.mac.list, &code, &new).unwrap();
        let welcome = Welcome::open(&code, &new, &locked).unwrap().user_agreed();
        let me = new.device.signer;
        let (good, bad) = (w.server.view(me, 0), other.view(me, 0));
        let (mut first, mut last) = (good.clone(), bad.clone());
        first.links.extend(other.view(me, 4).links);
        last.links.extend(w.server.view(me, 4).links);
        for view in [bad, first, last] {
            let read = welcome.join(&keys, &view, None);
            assert_eq!(read, Err(Refused::OtherMembers));
        }
        let read = welcome.join(&keys, &good, None).unwrap();
        assert_eq!(read.list.members(), w.mac.list.members());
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
        let new = somebody(Kind::Computer, name).1;
        w.office.change(&mut other, Edit::Add(&new));
        let read = w.mac.follow(&other);
        assert_eq!(read, Err(Refused::OtherMembers));
    }
}

/// The office computer fills everything that has an end. Its
/// removal still works, together with everybody that it added.
#[test]
fn a_bad_computer_cannot_make_a_removal_impossible() {
    let mut w = World::new();
    let office = w.office.signer();
    // Machines come and go, and at the end everything is full.
    let (many, places) = (300, 97 + 99);
    let signing = &w.office.keys.signing;
    let links = flood(&w.office, many, |forged, number| {
        if number <= many - places {
            forged.link.machines.truncate(1);
        }
        match forged.link.machines.len() < 100 {
            true => forged.link.machines.push(new_member(MACHINE, signing)),
            false => forged.link.devices.push(new_member(COMPUTER, signing)),
        }
    });
    give(&mut w.server, links);
    let head = w.server.head();
    assert_eq!((head.devices().len(), head.machines().len()), (100, 100));
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.changes.len(), many);
    for kind in [Kind::Computer, Kind::Machine] {
        let new = somebody(kind, "new").1;
        let full = w.mac.list.change(&w.mac.keys.signing, Edit::Add(&new));
        assert_eq!(full.map(drop), Err(CannotLock::TooLarge));
    }
    let theirs = w.mac.list.added_by(office).into_iter();
    let theirs = theirs.map(|m| m.device.signer).collect::<Vec<_>>();
    assert_eq!(theirs.len(), places);
    let gone = [&[office][..], &theirs].concat();
    let (signers, words) = (&gone[..], None);
    w.mac.change(&mut w.server, Edit::Remove { signers, words });
    let vps = w.vps.signer();
    w.mac.remove(&mut w.server, vps);
    w.phone.follow(&w.server).unwrap();
    assert_eq!(w.phone.list.links(0), w.mac.list.links(0));
    // There is place again, and the words start a new chain.
    w.mac.pair(&mut w.server, Kind::Machine, "vps");
    let old = w.server.restore(&w.words).unwrap();
    assert!(old.is_complete());
    let (keys, known) = somebody(Kind::Computer, "new mac");
    let words = RecoveryKey::random();
    let again = old.start_again(&known, &keys.signing, &words).unwrap();
    assert!(ServerState::start(&again.to_bytes()).is_ok());
}

#[test]
fn everybody_is_in_the_list_for_their_kind() {
    let w = World::new();
    let signing = &w.office.keys.signing;
    for kind in [MACHINE, COMPUTER, PHONE] {
        for as_machine in [false, true] {
            let mut forged = next(&w, Edit::Refresh);
            match as_machine {
                true => forged.link.machines.push(new_member(kind, signing)),
                false => forged.link.devices.push(new_member(kind, signing)),
            }
            match as_machine == (kind == MACHINE) {
                true => accepted(&w, forged, None),
                false => refused(&w, forged, None, BAD),
            }
        }
    }
    for kind in [0, 4, 0xff] {
        let mut forged = next(&w, Edit::Refresh);
        forged.link.devices.push(new_member(kind, signing));
        refused(&w, forged, None, Refused::NotReadable);
    }
}

/// More members than the limit are not even read.
#[test]
fn a_link_has_at_most_100_devices_and_100_machines() {
    let w = World::new();
    let signing = &w.office.keys.signing;
    for (devices, machines) in [(98, 0), (0, 100)] {
        let mut forged = next(&w, Edit::Refresh);
        let new = |kind| move |_| new_member(kind, signing);
        forged.link.devices.extend((0..devices).map(new(PHONE)));
        forged.link.machines.extend((0..machines).map(new(MACHINE)));
        refused(&w, forged, None, Refused::NotReadable);
    }
}

/// The office computer adds B, B adds C, and C removes B. C is still there because of the
/// office computer.
#[test]
fn an_app_can_ask_who_is_there_because_of_a_device() {
    let mut w = World::new();
    let mut b = w.office.pair(&mut w.server, Kind::Computer, "b");
    let mut c = b.pair(&mut w.server, Kind::Computer, "c");
    let (b, office) = (b.signer(), w.office.signer());
    c.remove(&mut w.server, b);
    w.mac.follow(&w.server).unwrap();
    let ask = |mac: &Person, who| {
        let theirs = mac.list.added_by(who).into_iter();
        theirs.map(|m| m.device.signer).collect::<Vec<_>>()
    };
    assert_eq!(ask(&w.mac, office), [c.signer()]);
    assert_eq!(ask(&w.mac, c.signer()), []);
    let of_mac = [w.phone.signer(), office, c.signer(), w.vps.signer()];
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
    let new = somebody(Kind::Computer, "new").1;
    assert_eq!(try_it(&w.vps, Edit::NewMain), CannotLock::OtherKind);
    assert_eq!(try_it(&w.mac, remove(&[])), CannotLock::NotInList);
    let stranger = [new.device.signer];
    assert_eq!(try_it(&w.mac, remove(&stranger)), CannotLock::NotInList);
    let me = [w.mac.signer()];
    assert_eq!(try_it(&w.mac, remove(&me)), CannotLock::Itself);
    let refused = try_it(&w.mac, Edit::NewWords(&w.words));
    assert_eq!(refused, CannotLock::OtherWords);
    let stranger = w.mac.list.change(&SigningKey::random(), Edit::NewMain);
    assert_eq!(stranger, Err(CannotLock::OtherSigner));

    // The signer of the words. More in the test for used ids.
    let words = Known {
        device: w.words.public(),
        ..new
    };
    let refused = try_it(&w.mac, Edit::Add(&words));
    assert_eq!(refused, CannotLock::AlreadyKnown);
    w.mac.follow(&w.server).unwrap();
}

/// The old chain does not count in the new one, and the other way
/// round.
#[test]
fn a_new_start_is_another_chain() {
    let mut w = World::new();
    let mut new = start(Kind::Computer, "other mac", &w.words).0;
    let mut mac = Person {
        keys: DeviceKeys::from_secret_bytes(&w.mac.keys.to_secret_bytes()).unwrap(),
        known: w.mac.known.clone(),
        list: w.mac.list.clone(),
        own: None,
    };
    let server = mac.start_again(&w.words).unwrap();
    assert_eq!(w.mac.follow(&server), Err(Refused::OtherMembers));
    for who in [&mut mac, &mut new] {
        assert_eq!(who.follow(&w.server), Err(Refused::OtherMembers));
    }
    w.mac.change(&mut w.server, Edit::NewMain);
    assert_eq!(mac.follow(&w.server), Err(Refused::OtherMembers));
    // Two starts never have the same name.
    let names = [(); 2].map(|()| {
        start(Kind::Computer, "mac", &w.words)
            .0
            .list
            .members()
            .name()
    });
    assert_ne!(names[0], names[1]);
}

#[test]
fn the_name_of_a_link_covers_all_of_it() {
    let w = World::new();
    let head = w.mac.list.members();
    assert_eq!(name_of(head.to_bytes()), head.name().to_bytes());
    let link = Link::read(head.to_bytes());
    assert_eq!((link.number, link.devices.len()), (4, 3));
    assert_eq!(head.to_bytes().len(), 161 + 176 + 4 + 145 * 4 + 32 * 5);
}
