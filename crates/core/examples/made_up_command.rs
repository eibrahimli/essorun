//! Check the command path with a local phone and machine.

use essorun_core::{
    Refused,
    api::{Moment, Request},
    command::{Command, SeenInMemory},
    devices::{Edit, Kind, Known},
    id::Id,
    keys::DeviceKeys,
    members::{Change, ServerState},
    name::Name,
    recovery::RecoveryKey,
};

fn known(keys: &DeviceKeys, name: &str) -> Known {
    Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new(name).unwrap(),
    }
}

fn main() {
    let [owner, phone, daemon] = std::array::from_fn(|_| DeviceKeys::random());
    let machine = known(&daemon, "Machine");
    let start = Change::start(
        known(&owner, "Owner"),
        &owner.signing,
        &RecoveryKey::random(),
    )
    .unwrap();
    let mut server = ServerState::start(&start.to_bytes()).unwrap();
    let mut list = start.accepted(server.head().name()).unwrap();
    for (kind, who) in [
        (Kind::Device, known(&phone, "Phone")),
        (Kind::Machine, machine.clone()),
    ] {
        let change = Change::new(&list, &owner.signing, Edit::Add(kind, who)).unwrap();
        let name = server.apply(&change.to_bytes()).unwrap();
        list = change.accepted(name).unwrap();
    }
    let now = Moment::now();
    let command = Command {
        id: Id::random(),
        from: phone.id().signer,
        to: machine.id.clone(),
        sent: now,
        request: Request::Status,
    };
    let locked = command.lock(&phone.signing, &list).unwrap();
    let mut seen = SeenInMemory::default();
    let machine_list = list.for_machine();
    assert_eq!(
        locked.open(&daemon, &machine.id, &machine_list, now, &mut seen),
        Ok(command)
    );
    let change = Change::new(
        &list,
        &owner.signing,
        Edit::Remove {
            signers: &[phone.id().signer],
            words: None,
        },
    )
    .unwrap();
    server.apply(&change.to_bytes()).unwrap();
    let checked = machine_list
        .check_members(server.view(machine_list.number()))
        .unwrap();
    let (machine_list, _) = machine_list.follow(&daemon, &checked, None, None).unwrap();
    assert_eq!(
        locked.open(&daemon, &machine.id, &machine_list, now, &mut seen),
        Err(Refused::UnknownDevice)
    );
}
