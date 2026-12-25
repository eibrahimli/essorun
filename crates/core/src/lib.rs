//! What all parts of Essorun share.
//!
//! - [`api`]: the questions that a device asks a daemon, and the answers.
//! - [`id`]: the names of sessions, jobs and machines.
//! - [`schedule`]: when a job runs.
//! - [`keys`]: who somebody is, and what somebody can open.
//! - [`sign`]: proves who wrote something.
//! - [`lock`]: hides something from the server.
//! - [`command`]: a request of a device, and the answer of the daemon.
//! - [`envelope`]: the key of a session, kept on the server.
//! - [`entry`]: the content of a session, kept on the server.
//! - [`recovery`]: the 24 words and the backup of the main key.
//! - [`pairing`]: adds a machine or a device with a code that counts once.
//! - [`devices`]: who belongs to the user, and what happens after a loss.
//! - [`members`]: what the server knows about them, and how it is changed.
//! - [`name`]: the name of a device or machine.
//!
//! The server sees everything that passes through it. It can keep, change,
//! drop, repeat and reorder it, and make up messages. So every function that
//! opens something expects any bytes at all, and answers with [`Refused`].
//!
//! What the core cannot notice alone: messages that never arrive. The server
//! can always hold something back. Entries are numbered without gaps, so a
//! device sees that one is missing, but not that a newer one exists. More about
//! this is in [`entry`].
//!
//! There are no files, no clock and no network here. The caller gives the time.
//! (`Moment::now` in [`api`] is the only function that looks at a clock.)

pub mod api;
mod bytes;
pub mod command;
pub mod devices;
pub mod entry;
pub mod envelope;
pub mod id;
pub mod keys;
mod letter;
pub mod lock;
pub mod members;
pub mod name;
pub mod pairing;
pub mod recovery;
mod refused;
pub mod schedule;
pub mod sign;

pub use refused::{CannotLock, Refused, Sender};

#[cfg(test)]
mod testing {
    use crate::{
        devices::{DeviceList, Edit, Kind, Known},
        id::Id,
        keys::DeviceKeys,
        members::{Change, ServerState},
        name::Name,
        recovery::RecoveryKey,
    };

    /// The same bytes many times, each time with one changed bit in another byte.
    pub fn with_a_changed_bit(good: &[u8]) -> impl Iterator<Item = Vec<u8>> {
        (0..good.len()).map(|place| {
            let mut bad = good.to_vec();
            bad[place] ^= 1 << (place % 8);
            bad
        })
    }

    /// Somebody new, with keys.
    pub fn known(name: &str) -> (DeviceKeys, Known) {
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            name: Name::new(name).unwrap(),
        };
        (keys, known)
    }

    /// Somebody with keys, and the list that this one has now.
    pub struct Person {
        pub known: Known,
        pub list: DeviceList,
    }

    pub fn first(known: Known, keys: &DeviceKeys, words: &RecoveryKey) -> (DeviceList, ServerState) {
        let first = Change::start(known, &keys.signing, words).unwrap();
        let server = ServerState::start(&first.to_bytes()).unwrap();
        let list = first.accepted(server.head().name()).unwrap();
        (list, server)
    }

    pub fn install(change: Change, server: &mut ServerState) -> DeviceList {
        let head = server.apply(&change.to_bytes()).unwrap();
        change.accepted(head).unwrap()
    }

    /// A Mac, a phone and a tablet, and one machine. All of them have list 4.
    pub fn family() -> ([Person; 4], RecoveryKey) {
        let words = RecoveryKey::random();
        let [mac, phone, tablet, vps] = ["mac", "phone", "tablet", "vps"].map(known);
        let (mut list, mut server) = first(mac.1.clone(), &mac.0, &words);
        for (kind, new) in [
            (Kind::Device, &phone.1),
            (Kind::Device, &tablet.1),
            (Kind::Machine, &vps.1),
        ] {
            let change = Change::new(&list, &mac.0.signing, Edit::Add(kind, new.clone())).unwrap();
            list = install(change, &mut server);
        }
        let people = [mac, phone, tablet, vps].map(|(_, known)| Person { list: list.clone(), known });
        (people, words)
    }
}
