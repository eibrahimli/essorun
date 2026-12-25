//! Nothing gets slow after some years. In a debug build, one check of a
//! signature takes about 0.3 ms, and nothing here may be much slower than what
//! has to be checked. The limits are wide, because the machines that run these
//! tests are busy.

use std::time::{Duration, Instant};

use essorun_core::{
    devices::{DeviceList, Edit},
    entry::{Kind, SealedEntry},
    envelope::SessionEnvelope,
    keys::LockKey,
    members::ServerState,
};

use crate::{
    forge::{Copy, Forged, main_secret, name_of},
    sessions::{Session, lock, next_key},
    world::World,
};

fn within<T>(limit: u64, what: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    let time = start.elapsed();
    println!("{what}: {time:?}");
    assert!(time < Duration::from_secs(limit), "{what}: {time:?}");
    result
}

/// Review 3, fault 18.
#[test]
fn a_long_session_with_many_keys_opens_in_a_few_seconds() {
    let w = World::new();
    let session = Session::new(&w.vps, b"hello");
    let mut keys = vec![(session.key, session.envelope)];
    for number in 1..100 {
        let next = next_key(&w.vps, &keys[number - 1].1, number as u64 * 100, 0);
        keys.push(next);
    }
    let entries = (0..10_000u64).map(|number| {
        let key = &keys[number as usize / 100].0;
        lock(&w.vps, &session.id, key, Kind::Entry, number, b"hello")
    });
    let entries = entries.collect::<Vec<_>>();
    let envelopes = keys.into_iter().map(|(_, envelope)| envelope);
    let envelopes = envelopes.collect::<Vec<_>>();
    within(20, "10,000 entries with 100 keys", || {
        read_all(&w, &session.id, &envelopes, &entries);
    });
}

fn read_all(
    w: &World,
    session: &essorun_core::id::Id,
    envelopes: &[SessionEnvelope],
    entries: &[SealedEntry],
) {
    let (machine, list) = (w.vps.id(), &w.mac.list);
    let keys = essorun_core::envelope::SessionKeys::new(list, machine, session, envelopes);
    let keys = keys.unwrap();
    for (number, entry) in entries.iter().enumerate() {
        let read = keys.open_entry(entry, number as u64, &mut None);
        assert_eq!(read, Ok(b"hello".to_vec()));
    }
}

/// The phone makes 1,000 new main keys while the tablet and the VPS are off. All
/// of them are in the copy.
#[test]
fn a_list_with_1000_older_main_keys_opens_in_a_few_seconds() {
    let mut w = World::new();
    let signing = &w.phone.keys.signing;
    let mut forged = Forged::of(&w.phone.make(Edit::NewMain));
    let mut copy = Copy::default();
    let mut last = (w.phone.list.main().name(), main_secret(&w.phone.list));
    let mut before = w.phone.list.members().name().to_bytes();
    let mut links = Vec::new();
    for number in 1..=1_000u64 {
        let mut secret = [6; 32];
        secret[..8].copy_from_slice(&number.to_be_bytes());
        let main = essorun_core::keys::MainPublic {
            epoch: number + 1,
            receiver: LockKey::from_secret_bytes(&secret).receiver(),
        };
        copy.keys.push((last.0.to_bytes(), last.1));
        last = (main.name(), secret);
        forged.link.main = main.receiver.to_bytes();
        forged.link.epoch = number + 1;
        if number == 1_000 {
            forged.set_main(number + 1, &secret);
            forged.copy = copy.lock(&secret);
        }
        forged.link.number = number + 4;
        forged.link.before = before;
        forged.fit();
        let link = forged.link.sign(signing, None);
        before = name_of(&link);
        links.push(link);
    }
    let newest = forged.write(&links.pop().unwrap());
    let links = links.iter().map(Vec::as_slice).collect::<Vec<_>>();
    within(10, "the server", || w.server.catch_up(&links, &newest)).unwrap();
    within(10, "a device that was off", || {
        let news = w.tablet.follow(&w.server).unwrap();
        // The phone left the names out.
        assert_eq!((news.changes.len(), news.refresh), (1_000, true));
    });
    within(10, "a machine that was off", || w.vps.follow(&w.server)).unwrap();
    within(10, "one more change", || {
        w.tablet.change(&mut w.server, Edit::NewMain);
    });
    let saved = w.tablet.list.to_secret_bytes();
    println!("the list has {} bytes", saved.len());
    within(10, "loading the list", || {
        DeviceList::from_own_database(&saved).unwrap()
    });
    let bytes = w.server.to_bytes();
    let old = within(10, "the 24 words", || {
        let server = ServerState::from_bytes(&bytes).unwrap();
        server.restore(&w.words).unwrap()
    });
    assert!(old.complete);
    let keys = crate::forge::private(&old.list).keys;
    assert_eq!(keys.len(), 1_002);
}
