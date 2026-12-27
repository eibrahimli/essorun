//! Nothing gets slow after some years. In a debug build, one check of a
//! signature takes about 0.3 ms, and nothing here may be much slower than what
//! has to be checked. Where available, the limit counts CPU time on this test's
//! thread so other builds and tests cannot consume its budget.

use std::time::{Duration, Instant};

use essorun_core::{
    devices::{DeviceList, Edit},
    entry::Kind,
    members::ServerState,
};

use crate::{
    floods::{flood_of_keys, give},
    forge::private,
    sessions::{Session, lock},
    world::World,
};

fn within<T>(limit: u64, what: &str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let cpu = cpu_time();
    let result = work();
    let elapsed = start.elapsed();
    let time = cpu
        .zip(cpu_time())
        .map_or(elapsed, |(start, end)| end - start);
    println!("{what}: {time:?} against the budget, {elapsed:?} elapsed");
    assert!(time < Duration::from_secs(limit), "{what}: {time:?}");
    result
}

fn cpu_time() -> Option<Duration> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use nix::time::{ClockId, clock_gettime};
        Some(
            clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID)
                .unwrap()
                .into(),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    None
}

#[test]
fn a_long_session_with_many_keys_opens_in_a_few_seconds() {
    let w = World::new();
    let mut session = Session::new(&w.vps, &[]);
    for number in 0..10_000 {
        if number % 100 == 99 {
            session.new_key(&w.vps);
        }
        let entry = lock(&w.vps, &session.key, Kind::Entry, number, "hello");
        session.entries.push(entry);
    }
    assert_eq!(session.envelopes.len(), 101);
    within(20, "10,000 entries with 101 keys", || {
        let read = session.read(&w.mac.list).unwrap();
        assert!(read.len() == 10_000 && read.iter().all(|text| text == "hello"));
    });
}

/// The office computer makes 1,000 new main keys while the Mac and the VPS are off. All
/// of them are in the copy.
#[test]
fn a_list_with_1000_older_main_keys_opens_in_a_few_seconds() {
    let mut w = World::new();
    let flood = flood_of_keys(&w.office, 1_000);
    within(10, "the server", || give(&mut w.server, flood));
    within(10, "a device that was off", || {
        let news = w.mac.follow(&w.server).unwrap();
        // The office computer left the names out.
        assert_eq!((news.changes.len(), news.refresh), (1_000, true));
    });
    within(10, "a machine that was off", || w.vps.follow(&w.server)).unwrap();
    within(10, "one more change", || {
        w.mac.change(&mut w.server, Edit::NewMain);
    });
    let saved = w.mac.list.to_secret_bytes();
    println!("the list has {} bytes", saved.len());
    within(10, "loading the list", || {
        DeviceList::from_own_database(&saved).unwrap()
    });
    let bytes = w.server.to_bytes();
    let old = within(10, "the 24 words", || {
        let server = ServerState::from_bytes(&bytes).unwrap();
        server.restore(&w.words).unwrap()
    });
    assert!(old.is_complete());
    assert_eq!(private(&old).keys.len(), 1_002);
}
