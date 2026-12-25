//! Check the normal command path with a local phone and machine.

use essorun_core::{
    CannotLock, Refused,
    api::{Moment, Request},
    command::{Command, SeenInMemory},
    devices::{DeviceList, Kind, Known},
    id::Id,
    keys::DeviceKeys,
    members::{Change, ServerState},
    name::Name,
    pairing::{Offer, PairingCode, Welcome},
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
    let (owner, phone, daemon) = (
        DeviceKeys::random(),
        DeviceKeys::random(),
        DeviceKeys::random(),
    );
    let machine = known(&daemon, "Machine");
    let words = RecoveryKey::random();
    let mut list = DeviceList::first(known(&owner, "Owner"), &words);
    let first = Change::start(&mut list, &owner.signing, &words).unwrap();
    let mut server = ServerState::start(&first.to_bytes()).unwrap();
    for (kind, who) in [
        (Kind::Device, known(&phone, "Phone")),
        (Kind::Machine, machine.clone()),
    ] {
        let checked = list.check_members(server.view(&[])).unwrap();
        let mut next = list.with(kind, who, &checked).unwrap();
        let change = Change::new(&mut next, &checked, &owner.signing, None).unwrap();
        server.apply(&change.to_bytes()).unwrap();
        list = next;
    }
    let offer = Offer {
        id: machine.id.clone(),
        device: machine.device,
        kind: Kind::Machine,
        name: machine.name,
    };
    let code = PairingCode::random();
    let locked = Welcome::lock(&owner.id().signer, &list, &code, &offer).unwrap();
    let daemon_list = Welcome::open(&code, &offer, &daemon.lock, &locked)
        .unwrap()
        .user_agreed()
        .list;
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
    assert_eq!(
        locked.open(&daemon, &machine.id, &daemon_list, now, &mut seen),
        Ok(command.clone())
    );
    assert!(matches!(
        locked.open(&daemon, &machine.id, &daemon_list, now, &mut seen),
        Err(Refused::Repeated(_))
    ));
    assert_eq!(
        command.lock(&DeviceKeys::random().signing, &list),
        Err(CannotLock::OtherSigner)
    );

    let checked = list.check_members(server.view(&[])).unwrap();
    let mut next = list.without(&phone.id().signer, &checked).unwrap();
    let change = Change::new(&mut next, &checked, &owner.signing, None).unwrap();
    server.apply(&change.to_bytes()).unwrap();
    let checked = daemon_list.check_members(server.view(&[])).unwrap();
    let (daemon_list, _) = daemon_list
        .open_next(&daemon, &checked, change.list_for(&machine.id).unwrap())
        .unwrap();
    assert_eq!(
        locked.open(&daemon, &machine.id, &daemon_list, now, &mut seen),
        Err(Refused::UnknownDevice)
    );
    println!(
        "The command ran once. The removed phone can no longer send commands to this machine."
    );
}
