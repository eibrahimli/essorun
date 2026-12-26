//! A made-up phone gives a made-up machine a command. Then the phone is lost, and
//! its next command does not count any more.
//!
//! `cargo run -p essorun-core --example made_up_command`

use essorun_core::{
    Refused,
    api::{Moment, Request},
    command::{Command, SeenInMemory},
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

fn main() {
    let [mac, phone, daemon] = std::array::from_fn(|_| DeviceKeys::random());
    let machine = known(&daemon, Kind::Machine, "vps");
    let (words, owner) = (RecoveryKey::random(), known(&mac, Kind::Device, "Mac"));
    let start = DeviceList::start(&owner, &mac.signing, &words).expect("a new list");
    let mut server = ServerState::start(&start.to_bytes()).expect("a good start");
    let view = server.view(mac.id().signer, 0);
    let list = DeviceList::started(&start, None, &mac, &view);
    let mut list = list.expect("the server took it").list;

    let mut change = |list: &DeviceList, edit: Edit<'_>| {
        let change = list.change(&mac.signing, edit).expect("a good change");
        server.apply(&change.to_bytes()).expect("nobody was faster");
        let view = server.view(mac.id().signer, list.number());
        list.follow(&mac, &view, None).expect("a good link").list
    };
    list = change(&list, Edit::Add(&known(&phone, Kind::Device, "Phone")));
    list = change(&list, Edit::Add(&machine));

    let (now, mut seen) = (Moment::now(), SeenInMemory::default());
    // The phone keeps the list from before its removal.
    let of_phone = list.clone();
    let mut order = |list: &DeviceList| {
        let command = Command {
            id: Id::random(),
            from: phone.id().signer,
            to: machine.id.clone(),
            sent: now,
            request: Request::Status,
        };
        let locked = command.lock(&phone.signing, &of_phone).expect("a member");
        locked.open(&daemon, &machine.id, list, now, &mut seen)
    };
    let taken = order(&list);
    println!(
        "The machine opened: {:?}",
        taken.expect("a good command").request
    );

    let signers = &[phone.id().signer][..];
    let words = None;
    let list = change(&list, Edit::Remove { signers, words });
    let refused = order(&list).expect_err("the phone was removed");
    assert_eq!(refused, Refused::UnknownDevice);
    println!("After the phone was removed: {refused}");
}
