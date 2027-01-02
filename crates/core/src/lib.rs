//! What all parts of Essorun share.
//!
//! - [`api`]: the questions that a device asks a daemon, and the answers.
//! - [`id`]: the names of sessions, jobs and machines.
//! - [`schedule`]: when a job runs.
//! - [`permission`]: what an agent may do without asking.
//! - [`keys`]: who somebody is, and what somebody can open.
//! - [`sign`]: proves who wrote something.
//! - [`lock`]: hides something from the server.
//! - [`command`]: a request of a device, and the answer of the daemon.
//! - [`envelope`]: the keys of a session, kept on the server. Also what happens to
//!   a session when its machine is paired again.
//! - [`entry`]: the content of a session, kept on the server.
//! - [`recovery`]: the 24 words, and what they open.
//! - [`pairing`]: adds a machine or a device with a code that counts once.
//! - [`members`]: the signed chain of everybody who belongs to the user, and
//!   what the server keeps of it.
//! - [`devices`]: the list as one device or machine knows it, and its changes.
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

pub mod address;
pub mod api;
pub mod attachments;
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
pub mod permission;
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
        members::ServerState,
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
    pub fn known(kind: Kind, name: &str) -> (DeviceKeys, Known) {
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind,
            name: Name::new(name).unwrap(),
        };
        (keys, known)
    }

    /// A Mac with a list, and the server. More in the tests of this crate.
    pub struct Mac {
        pub keys: DeviceKeys,
        pub list: DeviceList,
        pub server: ServerState,
    }

    impl Mac {
        pub fn new() -> Self {
            let (keys, mac) = known(Kind::Computer, "mac");
            let start = DeviceList::start(&mac, &keys.signing, &RecoveryKey::random()).unwrap();
            let server = ServerState::start(&start.to_bytes()).unwrap();
            let view = server.view(keys.id().signer, 0);
            let list = DeviceList::started(&start, None, &keys, &view)
                .unwrap()
                .list;
            Self { keys, list, server }
        }

        pub fn change(&mut self, edit: Edit<'_>) {
            let change = self.list.change(&self.keys.signing, edit).unwrap();
            self.server.apply(&change.to_bytes()).unwrap();
            let view = self.server.view(self.keys.id().signer, self.list.number());
            self.list = self.list.follow(&self.keys, &view, None).unwrap().list;
        }

        pub fn add(&mut self, kind: Kind, name: &str) -> (DeviceKeys, Known) {
            let (keys, new) = known(kind, name);
            self.change(Edit::Add(&new));
            (keys, new)
        }
    }
}
