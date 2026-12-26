//! How large and slow a bad device can make things for everybody.

use std::time::Instant;

use essorun_core::{
    devices::{DeviceList, Edit, Kind as Who},
    id::Id,
    keys::{DeviceKeys, LockKey, SigningKey},
};

use crate::{
    forge::{Forged, M, link_of, name_of},
    tools::Session,
    world::{Person, World},
};

/// Links of the phone, one after the other. The last one is a whole change.
pub fn flood(
    phone: &Person,
    count: usize,
    mut each: impl FnMut(&mut Forged, usize),
) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut forged = Forged::of(&phone.make(Edit::Refresh));
    let mut links = Vec::new();
    for number in 0..count {
        each(&mut forged, number);
        let change = forged.sign(&phone.keys.signing, None);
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

pub fn new_members(by: &SigningKey, count: usize) -> Vec<M> {
    let new = |_| M::new(Id::random().as_str(), DeviceKeys::random().id(), by);
    (0..count).map(new).collect()
}

/// The words and a new device get the 1,000 oldest and the 1,000 newest main
/// keys. So a real key between two floods is lost for them, and nothing says so.
#[test]
fn a_real_main_key_between_two_floods_is_not_lost() {
    let mut w = World::new();
    let one_flood = |w: &mut World, start: u8| {
        w.phone.follow(&w.server).unwrap();
        let epoch = w.phone.list.main().epoch;
        let (links, change) = flood(&w.phone, 1_000, |forged, number| {
            let mut secret = [start; 32];
            secret[..8].copy_from_slice(&(number as u64).to_be_bytes());
            let epoch = epoch + 1 + number as u64;
            if number == 999 {
                forged.set_main(epoch, &secret);
            }
            forged.link.epoch = epoch;
            let main = LockKey::from_secret_bytes(&secret).receiver();
            forged.link.main = main.to_bytes();
        });
        let links = links.iter().map(Vec::as_slice).collect::<Vec<_>>();
        w.server.catch_up(&links, &change).unwrap();
    };
    one_flood(&mut w, 5);
    // The user does something, and works with the VPS for a while.
    w.mac.follow(&w.server).unwrap();
    w.mac.change(&mut w.server, Edit::NewMain);
    w.vps.follow(&w.server).unwrap();
    let session = Session::new(&w.vps, &["a long week of work"]);
    one_flood(&mut w, 6);
    w.mac.follow(&w.server).unwrap();
    let phone = w.phone.signer();
    w.mac.remove(&mut w.server, phone);
    assert_eq!(session.read(&w.mac.list).unwrap().len(), 1);

    let old = w.server.restore(&w.words).unwrap();
    let watch = w.mac.pair(&mut w.server, Who::Device, "watch");
    println!(
        "the words say that they opened everything: {}",
        old.complete
    );
    println!("the words read {:?}", session.read(&old.list));
    println!("a new watch reads {:?}", session.read(&watch.list));
    let lost = session.read(&old.list).is_err();
    assert!(!lost || !old.complete, "nothing says that a key is missing");
    assert!(!lost);
}

/// The phone changes 196 members with every link, and all of it comes in one
/// call. How long the server needs, in seconds.
fn flood_the_server(count: usize) -> (World, f64) {
    let mut w = World::new();
    let signing = SigningKey::from_secret_bytes(&w.phone.keys.signing.to_secret_bytes());
    let own = Forged::of(&w.phone.make(Edit::Refresh)).link;
    let flood = flood(&w.phone, count, |forged, _| {
        forged.link.devices = [&own.devices[..], &new_members(&signing, 97)].concat();
        forged.link.machines = new_members(&signing, 99);
        forged.link.epoch += 1;
        forged.link.main = DeviceKeys::random().id().receiver.to_bytes();
    });
    let time = catch_up(&mut w, flood);
    (w, time)
}

fn catch_up(w: &mut World, (links, change): (Vec<Vec<u8>>, Vec<u8>)) -> f64 {
    let links = links.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let start = Instant::now();
    w.server.catch_up(&links, &change).unwrap();
    start.elapsed().as_secs_f64()
}

/// The app, the daemon and the server check all links again at each start, also
/// long after the phone was removed. An honest link has at most one new member.
#[test]
fn a_link_of_a_bad_device_costs_not_much_more_than_an_honest_one() {
    let mut w = World::new();
    let honest = flood(&w.phone, 20, |_, _| {});
    let honest = catch_up(&mut w, honest) / 20.0;
    let bad = flood_the_server(20).1 / 20.0;
    let times = bad / honest;
    println!("an honest link: {honest:.4} s, a bad one: {bad:.4} s, {times:.0} times");
    assert!(times < 20.0, "{times:.0} times as much");
}

/// The removal of the phone does not make the list of the Mac smaller. Only
/// numbers to look at:
/// `cargo test --release -p essorun-core --test review_4 -- --ignored --nocapture`
#[test]
#[ignore = "measures only"]
fn what_a_flood_of_members_costs() {
    for count in [50, 100, 200] {
        let (mut w, server) = flood_the_server(count);
        w.mac.follow(&w.server).unwrap();
        let phone = w.phone.signer();
        w.mac.remove(&mut w.server, phone);
        let saved = w.mac.list.to_secret_bytes();
        let start = Instant::now();
        DeviceList::from_own_database(&saved).unwrap();
        let load = start.elapsed().as_secs_f64();
        let size = saved.len() / 1_000_000;
        println!(
            "{count} links in one call: server {server:.1} s, \
             each later start of the Mac {load:.1} s, {size} MB"
        );
    }
}
