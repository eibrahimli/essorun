//! How much a device in the wrong hands can put into the chain, and what it
//! costs everybody else.

use std::{sync::Arc, time::Instant};

use essorun_core::{
    Refused,
    devices::{DeviceList, Edit, Kind, Parts},
    id::Id,
    keys::{DeviceKeys, LockKey, SigningKey},
    members::{SHARED, ServerState},
    recovery::RecoveryKey,
};

use crate::{
    forge::{COMPUTER, Copy, Forged, M, MACHINE, hash, link_of, main_secret, name_of},
    sessions::Session,
    world::{Person, World, somebody},
};

pub fn new_member(kind: u8, by: &SigningKey) -> M {
    M::new(kind, Id::random().as_str(), DeviceKeys::random().id(), by)
}

/// Links of this device, one after the other. The last one is a whole change.
pub fn flood(
    by: &Person,
    count: usize,
    mut each: impl FnMut(&mut Forged, usize),
) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut forged = Forged::of(&by.make(Edit::Refresh));
    let mut links = Vec::new();
    for number in 0..count {
        each(&mut forged, number);
        let change = forged.sign(&by.keys.signing, None);
        if number + 1 == count {
            return (links, change);
        }
        let link = link_of(&change).to_vec();
        forged.link.before = name_of(&link);
        forged.link.number += 1;
        links.push(link);
    }
    unreachable!()
}

/// As many calls as it needs.
pub fn give(server: &mut ServerState, (links, change): (Vec<Vec<u8>>, Vec<u8>)) {
    for some in links.chunks(100) {
        let some = some.iter().map(Vec::as_slice).collect::<Vec<_>>();
        server.catch_up(&some).unwrap();
    }
    server.apply(&change).unwrap();
}

/// A new main key with each link. Only the newest one has good letters, and a
/// copy with all keys before it.
pub fn flood_of_keys(by: &Person, count: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
    let list = &by.list;
    let (start, first) = (list.main().epoch, list.number());
    let mut copy = Copy::default();
    let mut last = (list.main(), main_secret(list));
    flood(by, count, |forged, number| {
        let secret = hash("a main key", &(first + number as u64).to_be_bytes());
        copy.keys.push((last.0.name().to_bytes(), last.1));
        last.0.epoch = start + 1 + number as u64;
        last.0.receiver = LockKey::from_secret_bytes(&secret).receiver();
        last.1 = secret;
        if number + 1 == count {
            forged.set_main(last.0.epoch, &secret);
            copy.keys
                .drain(..copy.keys.len().saturating_sub(2 * SHARED));
            forged.copy = copy.lock(&secret);
        }
        forged.link.epoch = last.0.epoch;
        forged.link.main = last.0.receiver.to_bytes();
    })
}

/// The office computer makes thousands of new main keys. The oldest and the newest stay in
/// the copy, for the words and for new devices. A real one between two floods does
/// not. This needs more than 2,000 links. Whoever had the key
/// keeps it, and all others know that something is missing.
#[test]
fn a_flood_of_main_keys_pushes_out_only_what_is_in_the_middle() {
    let mut w = World::new();
    let before = Session::new(&w.vps, &["before"]);
    let flood = flood_of_keys(&w.office, SHARED);
    give(&mut w.server, flood);
    w.mac.follow(&w.server).unwrap();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let middle = Session::new(&w.vps, &["a long week of work"]);
    let old = w.server.restore(&w.words).unwrap();
    assert!(old.is_complete() && w.mac.list.is_complete());
    assert!(middle.read(&old).is_ok());
    w.office.follow(&w.server).unwrap();
    let flood = flood_of_keys(&w.office, SHARED);
    give(&mut w.server, flood);
    w.mac.follow(&w.server).unwrap();
    let office = w.office.signer();
    w.mac.remove(&mut w.server, office);
    w.vps.follow(&w.server).unwrap();
    let after = Session::new(&w.vps, &["after"]);

    let old = w.server.restore(&w.words).unwrap();
    let watch = w.mac.pair(&mut w.server, Kind::Phone, "watch");
    for list in [&old, &watch.list] {
        assert!(before.read(list).is_ok() && after.read(list).is_ok());
        assert_eq!(middle.read(list), Err(Refused::KeyMissing));
        assert!(list.has_main_key() && !list.is_complete());
    }
    // A new start from the Mac would leave out something too.
    assert!(!w.mac.list.is_complete());
    let words = RecoveryKey::random();
    let server = w.mac.start_again(&words).unwrap();
    assert!(server.head().to_bytes().len() < 200_000);
    let old = server.restore(&words).unwrap();
    assert!(before.read(&old).is_ok() && after.read(&old).is_ok());
    assert!(middle.read(&w.mac.list).is_ok());
}

/// The copy of a bad device lacks a key, or it made one that nobody else got.
#[test]
fn a_list_says_that_the_copy_lacks_a_main_key() {
    let mut w = World::new();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.phone.follow(&w.server).unwrap();
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    forged.copy = Copy::default().lock(&main_secret(&w.phone.list));
    let change = forged.sign(&w.phone.keys.signing, None);
    w.server.apply(&change).unwrap();
    assert!(!w.server.restore(&w.words).unwrap().is_complete());
    assert!(w.mac.follow(&w.server).unwrap().refresh);
    w.mac.change(&mut w.server, Edit::Refresh);
    let old = w.server.restore(&w.words).unwrap();
    assert!(old.is_complete());
    assert_eq!(old, w.mac.list);
    assert!(!w.vps.list.is_complete());
}

/// Before, one link had 196 new members, and 13 links
/// were enough to push the VPS out of a new start. Now it needs one link for each
/// new member, and a new start still has everything until there are 2,000.
#[test]
fn a_flood_of_members_pushes_nothing_out_of_a_new_start() {
    let mut w = World::new();
    let session = Session::new(&w.vps, &["one", "two"]);
    let signing = &w.office.keys.signing;
    // Before the VPS, and after it.
    let links = flood(&w.office, 300, |forged, number| {
        let keep = usize::from(number < 150);
        forged.link.machines.truncate(keep);
        forged.link.machines.push(new_member(MACHINE, signing));
    });
    give(&mut w.server, links);
    w.office.follow(&w.server).unwrap();
    let theirs = RecoveryKey::random();
    let (signers, words) = (&[w.mac.signer(), w.phone.signer()][..], Some(&theirs));
    w.office
        .change(&mut w.server, Edit::Remove { signers, words });
    let news = w.mac.follow(&w.server).unwrap();
    assert_eq!(news.removed_by, Some(w.office.signer()));
    w.mac.start_again(&w.words).unwrap();
    assert_eq!(session.read(&w.mac.list).unwrap(), ["one", "two"]);
}

/// The time for one link. A flood is given in the largest calls that the server
/// takes. The shortest of three times counts, because other programs run on the
/// machine too.
fn time_of(w: &mut World, count: usize, each: impl FnMut(&mut Forged, usize)) -> f64 {
    let links = flood(&w.office, count, each);
    let before = w.server.clone();
    let times = (0..3).map(|_| {
        w.server = before.clone();
        let links = links.clone();
        let start = Instant::now();
        give(&mut w.server, links);
        start.elapsed().as_secs_f64() / count as f64
    });
    let time = times.fold(f64::MAX, f64::min);
    w.office.follow(&w.server).unwrap();
    time
}

/// Fills the list, so that every link is as large as it can be.
fn fill(w: &mut World) {
    let signing = SigningKey::from_secret_bytes(&w.office.keys.signing.to_secret_bytes());
    time_of(w, 99 + 97, |forged, number| {
        let new = |kind| new_member(kind, &signing);
        match number < 99 {
            true => forged.link.machines.push(new(MACHINE)),
            false => forged.link.devices.push(new(COMPUTER)),
        }
    });
}

/// A link that is as large and as slow as possible: somebody goes at the
/// beginning, somebody comes at the end, and there is a new main key.
fn spoil(w: &mut World, count: usize) -> f64 {
    let signing = SigningKey::from_secret_bytes(&w.office.keys.signing.to_secret_bytes());
    time_of(w, count, |forged, _| {
        forged.link.machines.remove(0);
        forged.link.machines.push(new_member(MACHINE, &signing));
        forged.link.epoch += 1;
        forged.link.main = DeviceKeys::random().id().receiver.to_bytes();
    })
}

/// The app, the daemon and the server check all links again at each start, also
/// long after a bad device was removed. Checking the keys of a member is the slowest
/// part. So everybody who stays is taken over from the link before, and only the new
/// one is checked. The time itself says little on a busy machine, see
/// `what_a_flood_costs`.
#[test]
fn a_link_of_a_bad_device_checks_only_who_is_new() {
    let mut w = World::new();
    fill(&mut w);
    let everybody = |w: &World| {
        let head = w.server.head();
        [head.devices(), head.machines()].concat()
    };
    let before = everybody(&w);
    spoil(&mut w, 1);
    let after = everybody(&w);
    assert_eq!((before.len(), after.len()), (200, 200));
    let same = |new: &&Arc<_>| before.iter().any(|old| Arc::ptr_eq(old, new));
    assert_eq!(after.iter().filter(same).count(), 199);
}

/// Only numbers to look at:
/// `cargo test --release -p essorun-core --test keys -- --ignored --nocapture`
#[test]
#[ignore = "measures only"]
fn what_a_flood_costs() {
    let mut w = World::new();
    let honest = time_of(&mut w, 1_000, |_, _| {});
    let load = |list: &DeviceList| {
        let saved = list.to_secret_bytes();
        let start = Instant::now();
        DeviceList::from_own_database(&saved).unwrap();
        let time = start.elapsed().as_secs_f64();
        println!("{} MB, {time:.2} s for a start", saved.len() / 1_000_000);
    };
    w.mac.follow(&w.server).unwrap();
    load(&w.mac.list);
    fill(&mut w);
    let bad = spoil(&mut w, 1_000);
    w.mac.follow(&w.server).unwrap();
    load(&w.mac.list);
    println!("for the server, an honest link {honest:.5} s, a bad one {bad:.5} s");
}

/// A server that lost everything after link 4 gets it back in several calls, also
/// when every link is as large as it can be.
#[test]
fn an_honest_repair_gets_to_the_end_with_the_largest_links() {
    let mut w = World::new();
    let backup = w.server.to_bytes();
    fill(&mut w);
    spoil(&mut w, 110);
    w.mac.follow(&w.server).unwrap();
    assert_eq!(w.mac.list.number(), 4 + 196 + 110);
    let newest = w.server.head().to_bytes().len();
    w.server = ServerState::from_bytes(&backup).unwrap();
    assert_eq!(w.mac.follow(&w.server), Err(Refused::Older));
    let (mut calls, mut largest) = (0, 0);
    let mut next = w.server.clone();
    while next.head().name() != w.mac.list.members().name() {
        let links = w.mac.list.links(next.head().number());
        largest = links
            .iter()
            .map(|link| link.len())
            .sum::<usize>()
            .max(largest);
        next.catch_up(&links).unwrap();
        calls += 1;
    }
    assert_eq!((calls, largest), (4, 100 * newest));
    // Until the change comes, the server has no letters. Everybody goes on.
    assert_eq!(w.mac.follow(&next).unwrap().parts, Parts::Missing);
    assert_eq!(w.phone.follow(&next).unwrap().parts, Parts::Missing);
    assert_eq!(w.vps.follow(&next).unwrap().parts, Parts::Good);
    assert_eq!(next.restore(&w.words), Err(Refused::PartMissing));
    let saved = next.to_bytes();
    assert_eq!(ServerState::from_bytes(&saved).unwrap(), next);
    w.mac.change(&mut next, Edit::Refresh);
    w.server = next;
    assert_eq!(w.phone.follow(&w.server).unwrap().parts, Parts::Good);
    assert!(w.server.restore(&w.words).unwrap().has_main_key());
}

/// More than that in one call is refused before anything is checked. Links that
/// the server knows cost nothing, but they count.
#[test]
fn a_call_takes_a_limited_number_of_links_and_bytes() {
    let mut w = World::new();
    let link = w.mac.list.links(0)[0].to_vec();
    let many = vec![&link[..]; 101];
    assert_eq!(w.server.catch_up(&many[..100]), Ok(()));
    assert_eq!(w.server.catch_up(&many), Err(Refused::NotReadable));
    // The largest link of all is a first one.
    let mut server = ServerState::start(&first_link(2 * SHARED, 2 * SHARED)).unwrap();
    let link = server.head().to_bytes().to_vec();
    let most = 4 * 1024 * 1024 / link.len();
    let many = vec![&link[..]; most + 1];
    assert!(many.len() < 100);
    assert_eq!(server.catch_up(&many[..most]), Ok(()));
    assert_eq!(server.catch_up(&many), Err(Refused::NotReadable));
}

/// A new start with so many older main keys and former members.
fn first_link(older: usize, former: usize) -> Vec<u8> {
    let words = RecoveryKey::random();
    let (keys, known) = somebody(Kind::Computer, "mac");
    let start = DeviceList::start(&known, &keys.signing, &words).unwrap();
    let mut forged = Forged::of(&start);
    assert_eq!(forged.link.past, [0; 8]);
    let key = [&1u64.to_be_bytes()[..], &[7; 16]].concat();
    let member = new_member(MACHINE, &keys.signing).write();
    let count = |count: usize| (count as u32).to_be_bytes();
    let keys_part = [&count(older)[..], &key.repeat(older)].concat();
    forged.link.past = [&keys_part[..], &count(former), &member.repeat(former)].concat();
    forged.sign(&keys.signing, Some(&words))
}

#[test]
fn changes_and_first_links_have_a_largest_size() {
    let w = World::new();
    let most = 4 * 1024 * 1024;
    // The copy has no other limit, because the server cannot look into it.
    let mut forged = Forged::of(&w.phone.make(Edit::Refresh));
    let rest = forged.sign(&w.phone.keys.signing, None).len() - forged.copy.len();
    for (more, good) in [(0, Ok(())), (1, Err(Refused::NotReadable))] {
        forged.copy = vec![1; most - rest + more];
        let change = forged.sign(&w.phone.keys.signing, None);
        assert_eq!(change.len(), most + more);
        assert_eq!(w.server.clone().apply(&change), good);
    }
    let many = 2 * SHARED;
    for (older, former, good) in [
        (many, many, Ok(())),
        (many + 1, 0, Err(Refused::NotReadable)),
        (0, many + 1, Err(Refused::NotReadable)),
    ] {
        let start = ServerState::start(&first_link(older, former));
        assert_eq!(start.map(drop), good);
    }
}

/// A single link is never larger than a change, wherever it comes from.
#[test]
fn a_link_has_a_largest_size() {
    let w = World::new();
    let change = w.phone.make(Edit::Refresh);
    let signing = &w.phone.keys.signing;
    let label = essorun_core::sign::Label::new("essorun/members/1");
    // Signed well, but far too long. It is refused before the signature is
    // checked, so a bad signature makes no difference.
    let long = [&change.link().to_bytes()[97..], &vec![0; 4 * 1024 * 1024]].concat();
    let signature = signing.sign(label, &long).to_bytes();
    for signature in [signature, [7; 64]] {
        let signer = signing.signer().to_bytes();
        let link = [&[1][..], &signer, &signature, &long].concat();
        let view = essorun_core::members::ServerView {
            links: vec![&link],
            ..Default::default()
        };
        let read = w.mac.list.follow(&w.mac.keys, &view, None);
        assert_eq!(read, Err(Refused::NotReadable));
    }
}
