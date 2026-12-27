//! A made-up phone gives a made-up machine a command. The machine takes it once. It
//! refuses what the server makes up, changes, repeats or sends too late, and
//! everything from the phone after it was removed.
//!
//! `cargo run -p essorun-core --example made_up_command`

use essorun_core::{
    api::{Moment, Request},
    command::{Command, LockedCommand, SeenInMemory},
    devices::{DeviceList, Edit, Kind, Known},
    id::Id,
    keys::DeviceKeys,
    members::ServerState,
    name::Name,
    recovery::RecoveryKey,
};

fn known(keys: &DeviceKeys, kind: Kind, name: &str) -> Known {
    Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new(name).expect("a short name"),
    }
}

/// Somebody with a list of devices, and the server that keeps it.
struct Owner {
    keys: DeviceKeys,
    server: ServerState,
    list: DeviceList,
}

impl Owner {
    fn new() -> Self {
        let keys = DeviceKeys::random();
        let (this, words) = (known(&keys, Kind::Computer, "Mac"), RecoveryKey::random());
        let start = DeviceList::start(&this, &keys.signing, &words).expect("a new list");
        let server = ServerState::start(&start.to_bytes()).expect("a good start");
        let view = server.view(keys.id().signer, 0);
        let list = DeviceList::started(&start, None, &keys, &view);
        let list = list.expect("the server took it").list;
        Self { keys, server, list }
    }

    fn change(&mut self, edit: Edit<'_>) {
        let change = self.list.change(&self.keys.signing, edit);
        let change = change.expect("a good change").to_bytes();
        self.server.apply(&change).expect("nobody was faster");
        let view = self.server.view(self.keys.id().signer, self.list.number());
        let followed = self.list.follow(&self.keys, &view, None);
        self.list = followed.expect("a good link").list;
    }
}

fn command(from: &DeviceKeys, list: &DeviceList, machine: &Known, sent: Moment) -> Vec<u8> {
    let command = Command {
        id: Id::random(),
        from: from.id().signer,
        to: machine.id.clone(),
        sent,
        lifetime_seconds: 600,
        request: Request::Status,
    };
    let locked = command.lock(&from.signing, list);
    locked.expect("both are in this list").to_bytes()
}

fn main() {
    let [phone, daemon] = std::array::from_fn(|_| DeviceKeys::random());
    let machine = known(&daemon, Kind::Machine, "vps");
    let mut user = Owner::new();
    user.change(Edit::Add(&known(&phone, Kind::Phone, "Phone")));
    user.change(Edit::Add(&machine));
    // The phone keeps the list from before its removal.
    let (list, now) = (user.list.clone(), Moment::now());

    let mut seen = SeenInMemory::default();
    let mut machine_gets = |what: &str, bytes: &[u8], list: &DeviceList, now: Moment| {
        let locked = LockedCommand::from_bytes(bytes).expect("long enough");
        let opened = locked.open(&daemon, &machine.id, list, now, &mut seen);
        match &opened {
            Ok(command) => println!("{what}: taken, {:?}", command.request),
            Err(why) => println!("{what}: refused. {why}"),
        }
        opened.is_ok()
    };

    let good = command(&phone, &list, &machine, now);
    assert!(machine_gets("The phone asks", &good, &list, now));
    assert!(!machine_gets("The server repeats it", &good, &list, now));

    let mut changed = command(&phone, &list, &machine, now);
    *changed.last_mut().expect("not empty") ^= 1;
    assert!(!machine_gets(
        "The server changes one",
        &changed,
        &list,
        now
    ));

    // The server makes a list of its own, with the real machine in it.
    let mut server = Owner::new();
    server.change(Edit::Add(&machine));
    let made_up = command(&server.keys, &server.list, &machine, now);
    assert!(!machine_gets(
        "The server makes one up",
        &made_up,
        &list,
        now
    ));

    let late = command(&phone, &list, &machine, now);
    let hour = Moment(now.0 + 60 * 60 * 1000);
    assert!(!machine_gets("It comes an hour late", &late, &list, hour));

    user.change(Edit::Remove {
        signers: &[phone.id().signer],
        words: None,
    });
    let removed = command(&phone, &list, &machine, now);
    assert!(!machine_gets(
        "The phone asks after its removal",
        &removed,
        &user.list,
        now
    ));
}
