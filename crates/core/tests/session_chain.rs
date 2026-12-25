use essorun_core::{
    Refused,
    devices::{DeviceList, Edit, Kind, Known},
    entry::{Context, Kind as Content, SealedEntry},
    envelope::{KeyFor, SessionEnvelope, SessionKeys},
    id::Id,
    keys::DeviceKeys,
    members::{Change, ServerState},
    name::Name,
    recovery::RecoveryKey,
};

fn fixture() -> (DeviceList, DeviceKeys, Id, Id) {
    let owner = DeviceKeys::random();
    let daemon = DeviceKeys::random();
    let known = |keys: &DeviceKeys| Known {
        id: Id::random(),
        device: keys.id(),
        name: Name::new("known").unwrap(),
    };
    let first = Change::start(known(&owner), &owner.signing, &RecoveryKey::random()).unwrap();
    let mut server = ServerState::start(&first.to_bytes()).unwrap();
    let list = first.accepted(server.head().name()).unwrap();
    let machine = known(&daemon);
    let id = machine.id.clone();
    let change = Change::new(&list, &owner.signing, Edit::Add(Kind::Machine, machine)).unwrap();
    let head = server.apply(&change.to_bytes()).unwrap();
    (change.accepted(head).unwrap(), daemon, id, Id::random())
}

#[test]
fn f07_a_fork_only_closes_entries_from_its_first_boundary() {
    let (list, daemon, machine, session) = fixture();
    let make = |entry| {
        SessionEnvelope::new_key(
            &list.for_machine(),
            &session,
            &machine,
            &daemon.signing,
            entry,
        )
        .unwrap()
    };
    let (key, first) = make(KeyFor::New);
    let (_, a) = make(KeyFor::Continue {
        last: &first,
        first_entry: 5,
    });
    let (_, b) = make(KeyFor::Continue {
        last: &first,
        first_entry: 7,
    });
    let fork = Some(first.key);
    let keys = SessionKeys::new(&list, &machine, &session, &[a, first, b]).unwrap();
    let lock = |number| {
        SealedEntry::lock(
            &Context {
                session: session.clone(),
                number,
                kind: Content::Entry,
            },
            b"hello",
            &key,
            &list.main(),
            &daemon.signing,
        )
        .unwrap()
    };
    assert_eq!(
        keys.open_entry(&lock(4), 4, &mut None),
        Ok(b"hello".to_vec())
    );
    assert_eq!(
        keys.open_entry(&lock(5), 5, &mut None),
        Err(Refused::TwoKeys(fork))
    );
}

#[test]
fn f07b_entries_follow_the_signed_boundary_and_parent() {
    let (list, daemon, machine, session) = fixture();
    let make = |entry| {
        SessionEnvelope::new_key(
            &list.for_machine(),
            &session,
            &machine,
            &daemon.signing,
            entry,
        )
        .unwrap()
    };
    let (key, first) = make(KeyFor::New);
    let (next_key, next) = make(KeyFor::Continue {
        last: &first,
        first_entry: 5,
    });
    let reread = SessionEnvelope::from_bytes(&next.to_bytes()).unwrap();
    let keys = SessionKeys::new(&list, &machine, &session, &[next, first, reread]).unwrap();
    let place = Context {
        session,
        number: 5,
        kind: Content::Entry,
    };
    let old = SealedEntry::lock(&place, b"old", &key, &list.main(), &daemon.signing).unwrap();
    let new = SealedEntry::lock(&place, b"new", &next_key, &list.main(), &daemon.signing).unwrap();
    assert_eq!(keys.open_entry(&old, 5, &mut None), Err(Refused::OtherKey));
    assert_eq!(keys.open_entry(&new, 5, &mut None), Ok(b"new".to_vec()));
}
