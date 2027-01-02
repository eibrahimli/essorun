use super::*;
use essorun_core::{
    devices::{DeviceList, Edit, Known},
    keys::{DeviceKeys, SigningKey},
    name::Name,
    pairing::{PairingCode, Welcome},
    recovery::RecoveryKey,
};

fn member(kind: MemberKind) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new("Test").unwrap(),
    };
    (keys, known)
}

fn group(host: u16) -> IpAddr {
    let [high, low] = host.to_be_bytes();
    [10, 0, high, low].into()
}

fn setup() -> (
    tempfile::TempDir,
    Service,
    [Signer; 6],
    DeviceKeys,
    DeviceList,
) {
    let folder = tempfile::tempdir().unwrap();
    let mut db = Db::open(folder.path()).unwrap();
    let (keys, owner) = member(MemberKind::Computer);
    let (_, machine) = member(MemberKind::Machine);
    let (_, phone) = member(MemberKind::Phone);
    let (_, removed) = member(MemberKind::Phone);
    let (_, guest) = member(MemberKind::Computer);
    let words = RecoveryKey::random();
    let first = DeviceList::start(&owner, &keys.signing, &words).unwrap();
    let mut saved = ServerState::start(&first.to_bytes()).unwrap();
    let signer = keys.id().signer;
    let mut list = DeviceList::started(&first, None, &keys, &saved.view(signer, 0))
        .unwrap()
        .list;
    for edit in [
        Edit::Add(&machine),
        Edit::Add(&phone),
        Edit::Add(&removed),
        Edit::Remove {
            signers: &[removed.device.signer],
            words: None,
        },
    ] {
        let change = list.change(&keys.signing, edit).unwrap();
        saved.apply(&change.to_bytes()).unwrap();
        list = list
            .follow(&keys, &saved.view(signer, list.number()), Some(&change))
            .unwrap()
            .list;
    }
    let let_in = saved
        .ask_to_be_let_in(&words, &guest.id, guest.device.signer)
        .unwrap();
    saved.let_in(&let_in).unwrap();
    db.save_members(&saved, true, true).unwrap();
    let server = Service::load(db).unwrap();
    (
        folder,
        server,
        [
            signer,
            machine.device.signer,
            phone.device.signer,
            removed.device.signer,
            guest.device.signer,
            words.public().signer,
        ],
        keys,
        list,
    )
}

fn offer() -> (Id, Vec<u8>) {
    let slot = Id::random();
    let body = [slot.as_str().as_bytes(), &[1; 42]].concat();
    (slot, body)
}

#[test]
fn a_command_refused_for_outgoing_space_has_no_route() {
    use essorun_core::{
        api::{Moment, Request},
        command::Command,
    };

    let (_folder, mut service, [owner, machine, ..], keys, list) = setup();
    let (writer, _) = service.accept(group(1)).unwrap();
    let (out, _machine_reply) = Outbox::recorded();
    let Access::Machine(to) = service.attach(writer, machine, out).unwrap() else {
        panic!("the machine is listed");
    };
    let head = service.head();
    service.peers.get_mut(&writer).unwrap().confirmed = head;
    let (device, _) = service.accept(group(2)).unwrap();
    let (out, mut reply) = Outbox::recorded_with_room(0);
    service.attach(device, owner, out).unwrap();
    let order = Command {
        id: Id::random(),
        from: owner,
        to,
        sent: Moment::now(),
        lifetime_seconds: 60,
        request: Request::Say {
            queue: false,
            id: Id::random(),
            session: Id::random(),
            text: "a".repeat(limits::UNGUARDED_OUTGOING_BYTES),
            files: Vec::new(),
        },
    };
    let locked = order.lock(&keys.signing, &list).unwrap().to_bytes();
    assert!(service.handle(device, Frame::new(Kind::Command, locked)));
    assert_eq!(reply(), Some(Frame::problem(Problem::Busy)));
    assert!(service.routes.is_empty());
    assert!(service.peers.contains_key(&writer));
}

/// One phone with two connections, the owner and a machine share the real rooms.
struct Crowd {
    _folder: tempfile::TempDir,
    service: Service,
    machine: u64,
    phone: u64,
    owner: u64,
    /// The phone and the owner each wait for an answer.
    routes: [Vec<u8>; 2],
    held: Outbox,
}

type Replies = Box<dyn FnMut() -> Option<Frame>>;

/// The order of the replies is machine, phone and owner.
fn with_a_full_phone() -> (Crowd, [Replies; 3]) {
    let (folder, mut service, signers, ..) = setup();
    let [owner, machine, phone, ..] = signers;
    let memory = service.frame_memory.clone();
    let mut replies: Vec<Replies> = Vec::new();
    let mut ids = Vec::new();
    for (host, signer) in [(1, machine), (2, phone), (3, owner)] {
        let (id, _) = service.accept(group(host)).unwrap();
        let (out, reply) = memory.recorded(signer);
        service.attach(id, signer, out).unwrap();
        ids.push(id);
        replies.push(Box::new(reply));
    }
    let Access::Machine(to) = service.peers[&ids[0]].access.clone() else {
        panic!("the machine is listed");
    };
    service.peers.get_mut(&ids[0]).unwrap().confirmed = service.head();
    for reply in &mut replies {
        while reply().is_some() {}
    }
    let order = [&[1], to.as_str().as_bytes(), &[1; 60]].concat();
    let routes = [1, 2].map(|who| {
        let order = Frame::new(Kind::Command, order.clone());
        assert!(service.handle(ids[who], order));
        let reply = replies[who]().unwrap();
        assert_eq!(reply.kind, Kind::Ok);
        reply.body
    });
    while replies[0]().is_some() {}
    // The phone has answers on another connection that it does not read.
    let (held, unread) = memory.recorded(phone);
    std::mem::forget(unread);
    let largest = wire::COMMAND + 4;
    for size in [
        largest,
        limits::OUTGOING_BYTES_PER_SIGNER - largest,
        limits::OWN_OUTGOING_BYTES,
    ] {
        let answer = Frame::new(Kind::ForwardAnswer, vec![1; size - 5]);
        held.send(answer, false).unwrap();
    }
    // It cannot order more now, and that is no harm to anybody.
    assert!(service.handle(ids[1], Frame::new(Kind::Command, order)));
    assert_eq!(replies[1](), Some(Frame::problem(Problem::Busy)));
    let full = Crowd {
        _folder: folder,
        service,
        machine: ids[0],
        phone: ids[1],
        owner: ids[2],
        routes,
        held,
    };
    (full, replies.try_into().ok().unwrap())
}

impl Crowd {
    fn answer(&mut self, route: &[u8], size: usize) {
        let mut answer = route.to_vec();
        answer.resize(size, 1);
        let answer = Frame::new(Kind::Answer, answer);
        assert!(self.service.handle(self.machine, answer));
    }
}

#[test]
fn a_device_with_a_full_share_is_cut_and_the_machine_hears_missing() {
    let (mut s, [mut to_machine, _phone, _owner]) = with_a_full_phone();
    let [phone, owner] = s.routes.clone();
    s.answer(&phone, 6000);
    assert_eq!(to_machine(), Some(Frame::problem(Problem::Missing)));
    assert!(!s.service.peers.contains_key(&s.phone));
    assert!(s.service.peers.contains_key(&s.machine));

    s.answer(&owner, 6000);
    assert_eq!(to_machine(), Some(Frame::empty(Kind::Ok)));
    drop(s.held);
}

#[test]
fn only_a_full_common_room_is_busy_and_the_same_answer_can_come_again() {
    let (mut s, [mut to_machine, _phone, _owner]) = with_a_full_phone();
    let [_, route] = s.routes.clone();
    let memory = s.service.frame_memory.clone();
    let mut others = Vec::new();
    while let left @ 1.. = memory.left()[1] {
        let (out, unread) = memory.recorded(essorun_core::keys::SigningKey::random().signer());
        let size = left.min(wire::COMMAND + 4);
        let answer = Frame::new(Kind::ForwardAnswer, vec![1; size - 5]);
        out.send(answer, false).unwrap();
        others.push((out, unread));
    }
    let large = limits::OWN_OUTGOING_BYTES + 1;
    s.answer(&route, large);
    assert_eq!(to_machine(), Some(Frame::problem(Problem::Busy)));
    assert!(s.service.peers.contains_key(&s.owner));
    let token: [u8; 16] = route[..].try_into().unwrap();
    assert!(s.service.routes.contains_key(&token));

    drop(others);
    s.answer(&route, large);
    assert_eq!(to_machine(), Some(Frame::empty(Kind::Ok)));
    assert!(!s.service.routes.contains_key(&token));
    s.answer(&route, large);
    assert_eq!(to_machine(), Some(Frame::problem(Problem::Missing)));
}

#[test]
fn first_hello_socket_budget_leaves_room_for_the_database() {
    let first = limits::FIRST_MESSAGES + limits::FIRST_RECENT;
    let tcp = first
        + limits::UNKNOWN
        + limits::RECENT
        + limits::NO_DOOR
        + limits::NO_DOOR_RECENT
        + limits::KNOWN_CONNECTIONS;
    // The remote listeners, the local one, and one socket being accepted before it gets a place.
    assert_eq!(
        tcp + limits::CLOSING_CONNECTIONS,
        limits::REMOTE_CONNECTIONS
    );
    let sockets =
        limits::REMOTE_CONNECTIONS + limits::ADMIN_CONNECTIONS + limits::LISTENERS + 1 + 1;
    assert!(first <= 512, "{first} first-message places");
    assert_eq!(sockets, 694);
}

#[tokio::test(start_paused = true)]
async fn first_hello_leaves_room_for_a_cold_address_in_the_same_private_prefix() {
    let (_folder, mut service, ..) = setup();
    for (first, next) in [("fd00::1", "fd00::2"), ("fe80::1", "fe80::2")] {
        let held: Vec<_> = (0..32)
            .map(|_| service.begin_hello(first.parse().unwrap()).unwrap())
            .collect();
        let other = service.begin_hello(next.parse().unwrap()).unwrap();
        service.end_hello(&other);
        for place in held {
            service.end_hello(&place);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn first_hello_limits_one_home_to_forty_eight_below_half_full() {
    let (_folder, mut service, ..) = setup();
    let address = group(1);
    // Fifteen following terminals use two sockets each. Two other
    // actions use the rest of the address bucket's initial burst.
    let mut held: Vec<_> = (0..32)
        .map(|_| service.begin_hello(address).unwrap())
        .collect();
    tokio::time::advance(Duration::from_secs(2)).await;
    held.extend((32..48).map(|_| service.begin_hello(address).unwrap()));
    assert!(service.begin_hello(address).is_none());
    for place in held {
        service.end_hello(&place);
    }
}

#[tokio::test(start_paused = true)]
async fn first_hello_bounds_ipv6_aliases_within_each_prefix() {
    use std::net::Ipv6Addr;

    let (_folder, mut service, ..) = setup();
    for (first, ceiling) in [(0x2001, 32), (0xfd00, 128)] {
        let address = |host, network| Ipv6Addr::new(first, network, 0, 0, 0, 0, 0, host).into();
        let held: Vec<_> = (1..=ceiling)
            .map(|host| service.begin_hello(address(host, 1)).unwrap())
            .collect();
        assert!(service.begin_hello(address(ceiling + 1, 1)).is_none());
        let other = service.begin_hello(address(1, 2)).unwrap();
        service.end_hello(&other);
        for place in held {
            service.end_hello(&place);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn first_hello_keeps_sixteen_separate_places_for_remembered_addresses() {
    let (_folder, mut service, [owner, machine, phone, ..], ..) = setup();
    for (host, signer) in [(600, owner), (601, machine), (602, phone)] {
        service.admission.remember(signer, group(host));
    }
    let held: Vec<_> = (1..=496)
        .map(|host| service.begin_hello(group(host)).unwrap())
        .collect();
    let replacement = service.begin_hello(group(497)).unwrap();
    assert!(held[0].gone.has_changed().is_err());
    assert!(!service.end_hello(&held[0]));
    let recent: Vec<_> = [600, 601]
        .into_iter()
        .flat_map(|host| std::iter::repeat_n(group(host), 8))
        .map(|address| service.begin_hello(address).unwrap())
        .collect();
    let overflowing = service.begin_hello(group(600)).unwrap();
    assert!(!overflowing.reserved);
    let recent_replacement = service.begin_hello(group(602)).unwrap();
    assert!(recent_replacement.reserved);
    assert!(recent[0].gone.has_changed().is_err());
    assert!(!service.end_hello(&recent[0]));
    for place in
        held.into_iter()
            .chain(recent)
            .chain([replacement, overflowing, recent_replacement])
    {
        service.end_hello(&place);
    }
}

fn hello_without_door(
    service: &mut Service,
    address: IpAddr,
) -> Option<(u64, watch::Receiver<()>, bool)> {
    let place = service.begin_hello(address)?;
    service.end_hello(&place);
    service.accept_hello(address, None, place.reserved)
}

#[tokio::test(start_paused = true)]
async fn first_hello_churn_from_one_group_without_door_tokens_is_rate_limited() {
    let (_folder, mut service, [owner, ..], ..) = setup();
    let address = group(1);
    let mut started = 0;
    for _ in 0..10 {
        for _ in 0..1_000 {
            if let Some(place) = service.begin_hello(address) {
                started += 1;
                service.end_hello(&place);
            }
        }
        tokio::time::advance(Duration::from_millis(100)).await;
    }
    assert_eq!(started, 46);
    let other = service.begin_hello(group(2)).unwrap();
    service.end_hello(&other);

    // At one second the address has earned 16 extra tokens in all.
    for _ in 0..2 {
        let place = service.begin_hello(address).unwrap();
        service.end_hello(&place);
    }
    assert!(service.begin_hello(address).is_none());
    service.admission.remember(owner, address);
    let recent: Vec<_> = (0..8)
        .map(|_| service.begin_hello(address).unwrap())
        .collect();
    assert!(service.begin_hello(address).is_none());
    for place in recent {
        service.end_hello(&place);
    }
}

#[tokio::test(start_paused = true)]
async fn first_hello_charges_each_group_once_and_only_good_tokens_use_shared_credit() {
    let (_folder, mut service, ..) = setup();
    let key = service.door_updates().borrow().key.clone();
    for host in 1..=64 {
        for _ in 0..32 {
            if let Some((id, _, good)) = hello_without_door(&mut service, group(host)) {
                assert!(!good);
                service.disconnect(id);
            }
        }
        assert!(service.begin_hello(group(host)).is_none());
    }
    for _ in 0..32 {
        let address = group(100);
        let place = service.begin_hello(address).unwrap();
        service.end_hello(&place);
        let name = door::new_token(&key).unwrap();
        let (id, _, good) = service
            .accept_hello(address, Some(&name), place.reserved)
            .unwrap();
        assert!(good);
        service.disconnect(id);
    }
    assert!(service.begin_hello(group(100)).is_none());
    // Every one of the shared bucket's remaining places must be available.
    // This catches a shared debit even if only successful no-door logins pay it.
    for host in 101..=100 + (limits::SHARED_OPENS_PER_SECOND as u16 - 32) {
        let address = group(host);
        let place = service.begin_hello(address).unwrap();
        service.end_hello(&place);
        let name = door::new_token(&key).unwrap();
        let (id, _, good) = service
            .accept_hello(address, Some(&name), place.reserved)
            .unwrap();
        assert!(good);
        service.disconnect(id);
    }
}

#[tokio::test(start_paused = true)]
async fn sixty_four_groups_without_the_door_cannot_use_shared_login_places() {
    let (_folder, mut service, [owner, machine, _, removed, guest, words], ..) = setup();
    let door = service.door_updates().borrow().key.clone();
    let mut reading = Vec::new();
    for host in 1..=64 {
        let address = group(host);
        if let Some((id, _, good)) = hello_without_door(&mut service, address) {
            assert!(!good);
            assert!(service.proof_delay(id, Some(guest)).is_none());
            assert!(service.proof_delay(id, Some(words)).is_none());
            assert_eq!(service.proof_delay(id, Some(removed)), Some(Duration::ZERO));
        }
    }
    assert_eq!(service.sockets.len(), limits::NO_DOOR);
    let (&id, _) = service.sockets.iter().next().unwrap();
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(id, removed, out),
        Err(Problem::Removed)
    ));
    // Concentrate the first half in six groups. This leaves the other
    // 58 groups each able to take four places after the threshold.
    for host in 1..=5 {
        for _ in 0..31 {
            reading.push(service.begin_hello(group(host)).unwrap());
        }
    }
    for _ in 0..16 {
        reading.push(service.begin_hello(group(6)).unwrap());
    }
    tokio::time::advance(Duration::from_secs(2)).await;
    for host in 1..=5 {
        for _ in 0..17 {
            reading.push(service.begin_hello(group(host)).unwrap());
        }
    }
    for host in 7..=64 {
        for _ in 0..4 {
            reading.push(service.begin_hello(group(host)).unwrap());
        }
    }
    assert_eq!(reading.len(), 488);
    // Keep the earliest incomplete messages open almost to their deadline.
    tokio::time::advance(Duration::from_secs(2)).await;
    for host in 1..=64 {
        assert!(service.begin_hello(group(host)).is_none());
    }
    for (index, signer) in [owner, machine, SigningKey::random().signer()]
        .into_iter()
        .enumerate()
    {
        let address = group(100 + index as u16);
        let first = service.begin_hello(address).unwrap();
        service.end_hello(&first);
        let token = essorun_connection::door::new_token(&door).unwrap();
        let (id, _, good) = service
            .accept_hello(address, Some(&token), first.reserved)
            .unwrap();
        assert!(good);
        assert!(service.proof_delay(id, Some(signer)).is_some());
        let (out, _reply) = Outbox::recorded();
        let access = service.attach(id, signer, out).unwrap();
        assert_eq!(
            access.role(),
            [Role::Device, Role::Machine, Role::Unknown][index]
        );
    }
    for place in reading {
        service.end_hello(&place);
    }
}

#[tokio::test(start_paused = true)]
async fn untrusted_roles_share_attempt_limits_and_recovery_roles_are_hidden() {
    let (_folder, mut service, [_, _, _, removed, guest, words], ..) = setup();
    let address = group(1);
    for (index, signer) in [removed, guest, words].into_iter().enumerate() {
        let (peer, _) = service.accept(address).unwrap();
        assert_eq!(
            service.proof_delay(peer, Some(signer)),
            Some(limits::STRANGER_PAUSE * index as u32)
        );
        let (out, _reply) = Outbox::recorded();
        let role = service.attach(peer, signer, out).unwrap().role();
        assert_eq!(role, [Role::Removed, Role::Unknown, Role::Unknown][index]);
        service.disconnect(peer);
    }
}

#[tokio::test(start_paused = true)]
async fn the_failed_proof_pause_is_local_bounded_and_expires() {
    let (_folder, mut service, [owner, ..], ..) = setup();
    let (id, _) = service.accept(group(1)).unwrap();
    for _ in 0..=limits::STRANGER_TRIES {
        service.failed_proof(id);
    }
    assert_eq!(
        service.proof_delay(id, Some(owner)),
        Some(limits::STRANGER_MAX_PAUSE)
    );
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(id, owner, out),
        Ok(Access::Device(_))
    ));
    let (other, _) = service.accept(group(2)).unwrap();
    assert_eq!(
        service.proof_delay(other, Some(owner)),
        Some(Duration::ZERO)
    );
    tokio::time::advance(limits::STRANGER_WINDOW).await;
    let (fresh, _) = service.accept(group(1)).unwrap();
    assert_eq!(
        service.proof_delay(fresh, Some(owner)),
        Some(Duration::ZERO)
    );
}

#[test]
fn v6_groups_and_mapped_v4_share_only_stranger_limits() {
    for prefix in ["fd00:ab", "fc00:ab", "fe80:ab"] {
        let first = format!("{prefix}::1").parse().unwrap();
        let other = format!("{prefix}::2").parse().unwrap();
        assert_eq!(address_group(first), first);
        assert_ne!(address_group(first), address_group(other));
    }
    assert_eq!(
        address_group("2001:db8::5".parse().unwrap()),
        address_group("2001:db8::8:0:0:9".parse().unwrap())
    );
    assert_ne!(
        address_group("2001:db8:0:1::1".parse().unwrap()),
        address_group("2001:db8::1".parse().unwrap())
    );
    assert_eq!(address_group("::ffff:10.0.0.7".parse().unwrap()), group(7));

    let (_folder, mut service, [owner, machine, phone, ..], ..) = setup();
    for host in 1..=16 {
        let address = format!("fd00:ab::{host:x}").parse().unwrap();
        let (id, _) = service.accept(address).unwrap();
        let (out, _reply) = Outbox::recorded();
        service.attach(id, owner, out).unwrap();
    }
    for (host, signer) in [(50, machine), (51, phone)] {
        let (id, _) = service
            .accept(format!("fd00:ab::{host}").parse().unwrap())
            .unwrap();
        let (out, _reply) = Outbox::recorded();
        service.attach(id, signer, out).unwrap();
    }
    assert_eq!(service.peers.len(), 18);
}

#[tokio::test(start_paused = true)]
async fn shared_login_reserves_four_places_outside_one_global_v6_network() {
    let (_folder, mut service, ..) = setup();
    for subnet in 0..4 {
        let address = format!("2001:db8:1:{subnet}::1").parse().unwrap();
        for _ in 0..4 {
            let _ = service.accept(address);
        }
    }
    assert_eq!(service.sockets.len(), 12);
    for _ in 0..4 {
        assert!(service.accept("2001:db8:2::1".parse().unwrap()).is_some());
    }
    assert_eq!(service.sockets.len(), 16);
}

#[tokio::test(start_paused = true)]
async fn one_signer_replaces_its_oldest_connection_across_addresses() {
    let (_folder, mut service, [owner, machine, phone, ..], ..) = setup();
    let (kept, _) = service.accept(group(1)).unwrap();
    let (out, _reply) = Outbox::recorded();
    service.attach(kept, owner, out).unwrap();
    let mut opened = Vec::new();
    for host in 2..=17 {
        let (id, close) = service.accept(group(host)).unwrap();
        let (out, _reply) = Outbox::recorded();
        service.attach(id, phone, out).unwrap();
        opened.push((id, close));
    }
    tokio::time::advance(wire::HEARTBEAT).await;
    for (index, (id, _)) in opened.iter().enumerate() {
        if index != 1 {
            assert!(service.handle(*id, Frame::empty(Kind::Pong)));
        }
    }
    tokio::time::advance(wire::IDLE - wire::HEARTBEAT - Duration::from_secs(1)).await;
    let (fresh, _) = service.accept(group(18)).unwrap();
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(fresh, phone, out),
        Ok(Access::Device(_))
    ));
    assert!(opened[1].1.has_changed().is_err());
    assert!(
        opened
            .iter()
            .enumerate()
            .all(|(index, (id, _))| { index == 1 || service.peers.contains_key(id) })
    );
    assert!(service.peers.contains_key(&kept));
    let (id, _) = service.accept(group(19)).unwrap();
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(id, machine, out),
        Ok(Access::Machine(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_full_address_table_replaces_a_lightly_used_group() {
    let folder = tempfile::tempdir().unwrap();
    let mut service = Service::load(Db::open(folder.path()).unwrap()).unwrap();
    let blocked = group(1);
    for _ in 0..limits::STRANGER_TRIES {
        let (peer, _) = service.accept(blocked).unwrap();
        assert!(service.proof_delay(peer, None).is_some());
        service.disconnect(peer);
    }
    for host in 2..=limits::ADDRESSES as u16 {
        if host.is_multiple_of(16) {
            tokio::time::advance(Duration::from_millis(250)).await;
        }
        let (peer, _) = service.accept(group(host)).unwrap();
        assert!(service.proof_delay(peer, None).is_some());
        service.disconnect(peer);
    }
    let (new, _) = service.accept(group(2000)).unwrap();
    assert!(service.proof_delay(new, None).is_some());
    let (old, _) = service.accept(blocked).unwrap();
    assert_eq!(service.proof_delay(old, None), None);
    assert_eq!(service.admission.address_count(), limits::ADDRESSES);
}

#[tokio::test(start_paused = true)]
async fn connection_bursts_are_bounded_by_group_and_in_total() {
    let (_folder, mut service, ..) = setup();
    for _ in 0..32 {
        let (id, _) = service.accept(group(1)).unwrap();
        service.disconnect(id);
    }
    assert!(service.accept(group(1)).is_none());
    for host in 2..=1 + (limits::SHARED_OPENS_PER_SECOND as u16 - 32) {
        let (id, _) = service.accept(group(host)).unwrap();
        service.disconnect(id);
    }
    assert!(service.accept(group(1000)).is_none());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(service.accept(group(1000)).is_some());
}

#[tokio::test(start_paused = true)]
async fn a_flood_does_not_keep_the_owner_or_machine_out_or_stop_computer_pairing() {
    pairing_during_a_flood(MemberKind::Computer).await;
}

#[tokio::test(start_paused = true)]
async fn a_flood_does_not_keep_the_owner_or_machine_out_or_stop_machine_pairing() {
    pairing_during_a_flood(MemberKind::Machine).await;
}

async fn pairing_during_a_flood(kind: MemberKind) {
    let (_folder, mut service, [owner, machine, _, removed, ..], owner_keys, owner_list) = setup();
    let login = |service: &mut Service, address, signer| {
        let (id, close) = service.accept(address).unwrap();
        assert!(service.proof_delay(id, Some(signer)).is_some());
        let (out, reply) = Outbox::recorded();
        let access = service.attach(id, signer, out).unwrap();
        (id, close, reply, access)
    };
    let (owner_id, owner_socket, mut owner_reply, _) = login(&mut service, group(1), owner);
    let (machine_id, machine_socket, _, _) = login(&mut service, group(2), machine);
    let (removed_id, removed_socket, mut removed_reply, role) =
        login(&mut service, group(3), removed);
    assert_eq!(role, Access::Removed);
    assert!(service.handle(
        removed_id,
        Frame::new(Kind::Links, 0u64.to_be_bytes().to_vec())
    ));
    assert_eq!(removed_reply().unwrap().kind, Kind::Data);

    let flood = |service: &mut Service, hosts: std::ops::Range<u16>| {
        for host in hosts {
            if let Some((id, _)) = service.accept(group(host)) {
                let key = if host.is_multiple_of(2) {
                    removed
                } else {
                    SigningKey::random().signer()
                };
                if service.proof_delay(id, Some(key)).is_some() {
                    let (out, _reply) = Outbox::recorded();
                    if service.attach(id, key, out) == Ok(Access::Unknown) {
                        let (slot, _) = offer();
                        assert!(service.handle(
                            id,
                            Frame::new(Kind::PairWait, slot.as_str().as_bytes().into())
                        ));
                    }
                }
            }
        }
    };
    flood(&mut service, 10..110);
    tokio::time::advance(Duration::from_secs(2)).await;
    flood(&mut service, 110..170);
    assert!(removed_socket.has_changed().is_err());
    assert!(owner_socket.has_changed().is_ok());
    assert!(machine_socket.has_changed().is_ok());

    let (pending, waiting) = service.accept(group(1)).unwrap();
    flood(&mut service, 170..240);
    assert!(waiting.has_changed().is_ok());
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(pending, owner, out),
        Ok(Access::Device(_))
    ));
    assert!(service.peers.contains_key(&machine_id));

    tokio::time::advance(Duration::from_secs(2)).await;
    let (moved, waiting) = service.accept(group(4)).unwrap();
    flood(&mut service, 240..340);
    assert!(waiting.has_changed().is_ok());
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(moved, machine, out),
        Ok(Access::Machine(_))
    ));

    tokio::time::advance(Duration::from_secs(2)).await;
    let (_, newcomer) = member(kind);
    let code = PairingCode::random();
    let slot = code.slot();
    let slot_bytes = slot.as_str().as_bytes();
    let their_offer = newcomer.offer(&code).unwrap();
    let (join, join_socket, mut join_reply, _) =
        login(&mut service, group(5), newcomer.device.signer);
    assert!(service.handle(join, Frame::new(Kind::PairWait, slot_bytes.to_vec())));
    assert!(join_reply().is_none());
    assert!(service.handle(owner_id, Frame::new(Kind::TakeOffer, slot_bytes.to_vec())));
    assert_eq!(join_reply(), Some(Frame::empty(Kind::Ok)));
    // Let the login grace end so the invitation itself has to protect this peer.
    tokio::time::advance(limits::LOGIN_GRACE).await;
    for host in 600..700 {
        let Some((peer, _)) = service.accept(group(host)) else {
            continue;
        };
        let (out, mut reply) = Outbox::recorded();
        service
            .attach(peer, SigningKey::random().signer(), out)
            .unwrap();
        let (other, _) = offer();
        assert!(service.handle(
            peer,
            Frame::new(Kind::PairWait, other.as_str().as_bytes().into())
        ));
        assert!(reply().is_none());
    }
    assert_eq!(
        service
            .peers
            .values()
            .filter(|peer| peer.waiting_for_pair.is_some())
            .count(),
        limits::UNKNOWN
    );
    assert!(join_socket.has_changed().is_ok());
    assert!(service.handle(
        join,
        Frame::new(Kind::Offer, [slot_bytes, &their_offer].concat())
    ));
    assert_eq!(join_reply(), Some(Frame::empty(Kind::Ok)));
    assert_eq!(owner_reply(), Some(Frame::new(Kind::Data, their_offer)));

    let change = owner_list
        .change(&owner_keys.signing, Edit::Add(&newcomer))
        .unwrap();
    assert!(service.handle(owner_id, Frame::new(Kind::Change, change.to_bytes())));
    assert_eq!(owner_reply(), Some(Frame::empty(Kind::Ok)));
    let view = service
        .members
        .as_ref()
        .unwrap()
        .view(owner, owner_list.number());
    let list = owner_list
        .follow(&owner_keys, &view, Some(&change))
        .unwrap()
        .list;
    let welcome = Welcome::lock(&list, &code, &newcomer).unwrap();
    assert!(service.handle(
        owner_id,
        Frame::new(Kind::PairWelcome, [slot_bytes, &welcome].concat())
    ));
    assert_eq!(owner_reply(), Some(Frame::empty(Kind::Ok)));

    tokio::time::advance(limits::LOGIN_GRACE).await;
    let (joined, _, mut joined_reply, role) = login(&mut service, group(5), newcomer.device.signer);
    let expected = if kind == MemberKind::Machine {
        Access::Machine(newcomer.id)
    } else {
        Access::Device(newcomer.id)
    };
    assert_eq!(role, expected);
    assert!(service.handle(joined, Frame::new(Kind::TakeWelcome, slot_bytes.to_vec())));
    assert_eq!(joined_reply(), Some(Frame::new(Kind::Data, welcome)));
    assert!(service.peers.contains_key(&moved));
    assert!(!service.status().contains("10.0."));
    assert!(service.status().contains("Refused connections"));
}

#[tokio::test(start_paused = true)]
async fn time_limits_keep_pairing_and_proposals_but_stop_idle_strangers() {
    let (_folder, mut service, [owner, _, _, removed, guest, words], ..) = setup();
    let (keys, candidate) = member(MemberKind::Computer);
    let add = |service: &mut Service, host, signer| {
        let (id, close) = service.accept(group(host)).unwrap();
        let (out, reply) = Outbox::recorded();
        service.attach(id, signer, out).unwrap();
        (id, close, reply)
    };
    let (owner_peer, owner_socket, _owner_reply) = add(&mut service, 1, owner);
    let (removed_id, removed_socket, _) = add(&mut service, 2, removed);
    let (_, let_in_socket, _) = add(&mut service, 3, guest);
    let (_, words_socket, _) = add(&mut service, 4, words);
    let (offerer, _, mut offer_reply) = add(&mut service, 5, SigningKey::random().signer());
    let (slot, body) = offer();
    let slot_bytes = slot.as_str().as_bytes();
    assert!(service.handle(owner_peer, Frame::new(Kind::TakeOffer, slot_bytes.into())));
    assert!(service.handle(offerer, Frame::new(Kind::PairWait, slot_bytes.into())));
    assert_eq!(offer_reply(), Some(Frame::empty(Kind::Ok)));
    assert!(service.handle(offerer, Frame::new(Kind::Offer, body)));
    assert_eq!(offer_reply(), Some(Frame::empty(Kind::Ok)));

    let (ticket, _prompts, _) = service.open_approval(StartMode::New).unwrap();
    let (proposer, proposer_socket, _) = add(&mut service, 6, candidate.device.signer);
    let first = DeviceList::start(&candidate, &keys.signing, &RecoveryKey::random()).unwrap();
    service
        .show_proposal(
            proposer,
            ServerState::start(&first.to_bytes()).unwrap(),
            MemberKind::Computer,
        )
        .unwrap();
    assert!(service.handle(removed_id, Frame::empty(Kind::Ping)));
    tokio::time::advance(Duration::from_secs(181)).await;
    service.maintain().unwrap();
    for socket in [removed_socket, words_socket, let_in_socket] {
        assert!(socket.has_changed().is_err());
    }
    assert!(service.peers.contains_key(&offerer));
    assert!(proposer_socket.has_changed().is_ok());

    tokio::time::advance(wire::APPROVAL - Duration::from_secs(182)).await;
    service.maintain().unwrap();
    assert!(service.handle(
        offerer,
        Frame::new(Kind::TakeWelcome, slot.as_str().as_bytes().to_vec())
    ));
    assert!(proposer_socket.has_changed().is_ok());
    tokio::time::advance(Duration::from_secs(2)).await;
    service.cancel_approval(ticket);
    service.maintain().unwrap();
    assert!(proposer_socket.has_changed().is_err());
    assert!(!service.peers.contains_key(&offerer));
    assert!(owner_socket.has_changed().is_ok());
}

#[tokio::test(start_paused = true)]
async fn status_counts_refused_and_displaced_connections() {
    let folder = tempfile::tempdir().unwrap();
    let mut service = Service::load(Db::open(folder.path()).unwrap()).unwrap();
    for host in 1..=limits::UNKNOWN as u16 {
        assert!(service.accept(group(host)).is_some());
    }
    assert!(service.accept(group(100)).is_none());
    tokio::time::advance(Duration::from_secs(2)).await;
    assert!(service.accept(group(100)).is_some());
    assert_eq!(
        service.status(),
        "Empty. Waiting for the first start.\nRefused connections: 1. Pushed out connections: 1. Without a valid door token: 0.\nRefused start proofs: 0.\n"
    );
}

#[tokio::test(start_paused = true)]
async fn connection_reports_use_deltas_at_most_once_a_minute() {
    let (_folder, mut service, ..) = setup();
    service.admission.counts.refused = 3;
    service.admission.counts.pushed_out = 7;
    let first = Instant::now() + limits::STRANGER_REPORT;
    assert!(service.admission.report(Instant::now()).is_none());
    tokio::time::advance(limits::STRANGER_REPORT).await;
    let report = service.admission.report(first).unwrap();
    assert_eq!((report.refused, report.pushed_out), (3, 7));
    service.admission.counts.refused += 1;
    assert!(service.admission.report(first).is_none());
    let report = service
        .admission
        .report(first + limits::STRANGER_REPORT)
        .unwrap();
    assert_eq!((report.refused, report.pushed_out), (1, 0));
    assert!(
        service
            .status()
            .contains("Refused connections: 4. Pushed out connections: 7.")
    );
}

#[tokio::test(start_paused = true)]
async fn moving_addresses_does_not_give_a_known_signer_more_reserved_places() {
    let (_folder, mut service, [owner, _, phone, ..], ..) = setup();
    let attach = |service: &mut Service, host, signer| {
        let (id, _) = service.accept(group(host)).unwrap();
        let (out, _reply) = Outbox::recorded();
        service.attach(id, signer, out).unwrap();
    };
    attach(&mut service, 1, owner);
    for host in 10..20 {
        attach(&mut service, host, phone);
        let (id, _) = service.accept(group(host)).unwrap();
        let reserved = host - 10 < limits::RECENT_PER_SIGNER as u16;
        assert_eq!(
            matches!(service.sockets[&id].pool, Pool::Recent(_)),
            reserved
        );
    }
    let (id, _) = service.accept(group(1)).unwrap();
    assert!(matches!(service.sockets[&id].pool, Pool::Recent(signer) if signer == owner));
    tokio::time::advance(limits::RECENT_LIFE).await;
    let (id, _) = service.accept(group(19)).unwrap();
    assert!(matches!(service.sockets[&id].pool, Pool::Recent(signer) if signer == phone));
}

#[tokio::test(start_paused = true)]
async fn recovery_and_a_removed_device_can_sign_in_after_eight_shared_attempts() {
    let (_folder, mut service, [_, _, _, removed, _, words], ..) = setup();
    let address = group(1);
    for _ in 0..8 {
        let (id, _) = service.accept(address).unwrap();
        assert!(service.proof_delay(id, None).is_some());
        service.disconnect(id);
    }
    for (signer, role) in [(words, Role::Unknown), (removed, Role::Removed)] {
        let (id, _) = service.accept(address).unwrap();
        let pause = service.proof_delay(id, Some(signer)).unwrap();
        assert!(pause <= limits::STRANGER_MAX_PAUSE);
        assert!(pause < limits::LOGIN_GRACE);
        let (out, _reply) = Outbox::recorded();
        assert_eq!(service.attach(id, signer, out).unwrap().role(), role);
        service.disconnect(id);
    }
}

#[tokio::test(start_paused = true)]
async fn one_group_cannot_spend_the_shared_budget_by_flooding() {
    let (_folder, mut service, [owner, ..], ..) = setup();
    for _ in 0..400 {
        if let Some((id, _)) = service.accept(group(1)) {
            service.disconnect(id);
        }
    }

    let (stranger, _) = service.accept(group(2)).expect("another group can pair");
    let (out, _reply) = Outbox::recorded();
    assert_eq!(
        service.attach(stranger, SigningKey::random().signer(), out),
        Ok(Access::Unknown)
    );
    let (device, _) = service.accept(group(3)).expect("a known device can move");
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(device, owner, out),
        Ok(Access::Device(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn reserved_places_survive_a_flood_from_the_same_address_group() {
    let (_folder, mut service, [owner, ..], ..) = setup();
    let address = group(1);
    let (id, _) = service.accept(address).unwrap();
    let (out, _reply) = Outbox::recorded();
    service.attach(id, owner, out).unwrap();

    let pending = (0..limits::RECENT_PER_SIGNER)
        .map(|_| service.accept(address).unwrap().0)
        .collect::<Vec<_>>();
    for _ in 0..400 {
        if let Some((id, _)) = service.accept(address) {
            assert!(matches!(service.sockets[&id].pool, Pool::Stranger));
            service.disconnect(id);
        }
    }
    assert!(service.accept(group(2)).is_some());
    for id in pending {
        service.disconnect(id);
    }
    let (id, _) = service.accept(address).expect("a reserved place is free");
    assert!(matches!(service.sockets[&id].pool, Pool::Recent(signer) if signer == owner));
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(id, owner, out),
        Ok(Access::Device(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_machine_can_reconnect_after_a_day_and_a_removed_device_loses_its_reservation() {
    let (_folder, mut service, [owner, machine, phone, ..], owner_keys, owner_list) = setup();
    let mut connect = |host, signer| {
        let (id, _) = service.accept(group(host)).unwrap();
        let (out, reply) = Outbox::recorded();
        service.attach(id, signer, out).unwrap();
        (id, reply)
    };
    let (owner_id, mut owner_reply) = connect(1, owner);
    let (machine_id, _) = connect(2, machine);
    let (phone_id, _) = connect(3, phone);

    tokio::time::advance(Duration::from_secs(24 * 60 * 60)).await;
    for host in 10..110 {
        let _ = service.accept(group(host));
    }
    assert!(service.accept(group(120)).is_none());

    let (pending, _) = service.accept(group(3)).unwrap();
    assert!(matches!(service.sockets[&pending].pool, Pool::Recent(signer) if signer == phone));
    service.disconnect(pending);

    let remove = owner_list
        .change(
            &owner_keys.signing,
            Edit::Remove {
                signers: &[phone],
                words: None,
            },
        )
        .unwrap();
    assert!(service.handle(owner_id, Frame::new(Kind::Change, remove.to_bytes())));
    assert_eq!(owner_reply(), Some(Frame::empty(Kind::Ok)));
    assert!(!service.peers.contains_key(&phone_id));
    service.disconnect(phone_id);
    assert!(service.accept(group(3)).is_none());

    service.disconnect(machine_id);
    let (id, _) = service
        .accept(group(2))
        .expect("the machine can reconnect immediately");
    assert!(matches!(service.sockets[&id].pool, Pool::Recent(signer) if signer == machine));
    let (out, _reply) = Outbox::recorded();
    assert!(matches!(
        service.attach(id, machine, out),
        Ok(Access::Machine(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn live_addresses_stay_in_a_full_recent_table() {
    let (_folder, mut service, [_, machine, ..], ..) = setup();
    let (id, _) = service.accept(group(1)).unwrap();
    let (out, _reply) = Outbox::recorded();
    service.attach(id, machine, out).unwrap();
    tokio::time::advance(Duration::from_secs(1)).await;

    for host in 2..=limits::RECENT_ADDRESSES as u16 + 1 {
        let signer = SigningKey::random().signer();
        service.admission.remember(signer, group(host));
        service.admission.ended(signer, None, Instant::now());
    }

    let still_remembered = (1..=limits::RECENT_ADDRESSES as u16 + 1)
        .filter(|&host| {
            service
                .admission
                .recent_signers(group(host), Instant::now())
                .next()
                .is_some()
        })
        .count();
    assert_eq!(still_remembered, limits::RECENT_ADDRESSES);
    let (id, _) = service.accept(group(1)).unwrap();
    assert!(matches!(service.sockets[&id].pool, Pool::Recent(signer) if signer == machine));
}

#[tokio::test(start_paused = true)]
async fn the_last_connection_starts_the_recent_window() {
    let (_folder, mut service, [owner, ..], ..) = setup();
    let mut connect = |host| {
        let (id, _) = service.accept(group(host)).unwrap();
        let (out, _reply) = Outbox::recorded();
        service.attach(id, owner, out).unwrap();
        id
    };
    let first = connect(1);
    let last = connect(2);
    service.disconnect(last);
    tokio::time::advance(limits::RECENT_LIFE).await;

    let (pending, _) = service.accept(group(1)).unwrap();
    assert!(matches!(service.sockets[&pending].pool, Pool::Recent(signer) if signer == owner));
    service.disconnect(pending);
    service.disconnect(first);

    let second = Duration::from_secs(1);
    tokio::time::advance(limits::RECENT_LIFE - second).await;
    let (pending, _) = service.accept(group(1)).unwrap();
    assert!(matches!(service.sockets[&pending].pool, Pool::Recent(signer) if signer == owner));
    service.disconnect(pending);
    tokio::time::advance(second).await;
    let (id, _) = service.accept(group(1)).unwrap();
    assert!(matches!(service.sockets[&id].pool, Pool::Stranger));
}

mod login_and_admission {
    use super::*;
    use essorun_connection::put_part;
    use tokio::time::advance;

    type Login<R> = (u64, watch::Receiver<()>, R, Access);

    fn attempted(
        service: &mut Service,
        address: IpAddr,
        signer: Signer,
    ) -> Option<Login<impl FnMut() -> Option<Frame> + use<>>> {
        let (id, close) = service.accept(address)?;
        service.proof_delay(id, Some(signer))?;
        let (out, reply) = Outbox::recorded();
        let role = service.attach(id, signer, out).ok()?;
        Some((id, close, reply, role))
    }

    fn extend(service: &mut Service, list: &mut DeviceList, keys: &DeviceKeys, edit: Edit<'_>) {
        let change = list.change(&keys.signing, edit).unwrap();
        let state = service.members.as_mut().unwrap();
        state.apply(&change.to_bytes()).unwrap();
        let view = state.view(keys.id().signer, list.number());
        *list = list.follow(keys, &view, Some(&change)).unwrap().list;
    }

    fn pair(
        service: &mut Service,
        owner: u64,
        mut reply: impl FnMut() -> Option<Frame>,
        list: &DeviceList,
        keys: &DeviceKeys,
        address: IpAddr,
    ) {
        let (_, new) = member(MemberKind::Computer);
        let code = PairingCode::random();
        let slot = code.slot();
        let slot = slot.as_str().as_bytes();
        let (id, _, mut new_reply, access) =
            attempted(service, address, new.device.signer).unwrap();
        assert_eq!(access, Access::Unknown);
        let offer = new.offer(&code).unwrap();
        assert!(service.handle(owner, Frame::new(Kind::TakeOffer, slot.to_vec())));
        assert!(service.handle(id, Frame::new(Kind::PairWait, slot.to_vec())));
        assert_eq!(new_reply(), Some(Frame::empty(Kind::Ok)));
        assert!(service.handle(id, Frame::new(Kind::Offer, [slot, &offer].concat())));
        assert_eq!(new_reply(), Some(Frame::empty(Kind::Ok)));
        assert_eq!(reply(), Some(Frame::new(Kind::Data, offer)));
        let change = list.change(&keys.signing, Edit::Add(&new)).unwrap();
        assert!(service.handle(owner, Frame::new(Kind::Change, change.to_bytes())));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        let view = service
            .members
            .as_ref()
            .unwrap()
            .view(keys.id().signer, list.number());
        let next = list.follow(keys, &view, Some(&change)).unwrap().list;
        let welcome = Welcome::lock(&next, &code, &new).unwrap();
        assert!(service.handle(
            owner,
            Frame::new(Kind::PairWelcome, [slot, &welcome].concat())
        ));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        // A fenced login's worker drops the socket before reconnecting.
        service.disconnect(id);
        let (joined, _, mut new_reply, access) =
            attempted(service, address, new.device.signer).unwrap();
        assert_eq!(access, Access::Device(new.id));
        assert!(service.handle(joined, Frame::new(Kind::TakeWelcome, slot.to_vec())));
        assert_eq!(new_reply(), Some(Frame::new(Kind::Data, welcome)));
    }

    fn flood_open(service: &mut Service, address: IpAddr, with_door: bool) -> Option<u64> {
        if with_door {
            service.accept(address).map(|(id, _)| id)
        } else {
            hello_without_door(service, address).map(|(id, _, _)| id)
        }
    }

    async fn four_groups_keep_opening(restart: bool, with_door: bool) {
        let (folder, mut service, [owner, machine, ..], keys, list) = setup();
        for (host, signer) in [(1, owner), (2, machine)] {
            let (id, ..) = attempted(&mut service, group(host), signer).unwrap();
            service.disconnect(id);
        }
        if restart {
            drop(service);
            service = Service::load(Db::open(folder.path()).unwrap()).unwrap();
            for host in 1..=2 {
                assert!(
                    service
                        .admission
                        .recent_signers(group(host), Instant::now())
                        .next()
                        .is_none()
                );
            }
        }
        let mut got = [0; 3];
        let mut attempts = 0;
        for tick in 0..1200u16 {
            if tick.is_multiple_of(40) {
                for host in 10..14 {
                    for _ in 0..limits::UNKNOWN_PER_ADDRESS {
                        let _ = flood_open(&mut service, group(host), with_door);
                    }
                }
            }
            if tick % 20 == 4 {
                attempts += 1;
                let base = if restart && attempts == 1 {
                    1
                } else {
                    100 + 3 * attempts
                };
                let logins = [
                    (owner, base),
                    (machine, base + 1),
                    (SigningKey::random().signer(), base + 2),
                ];
                let pending = logins.map(|(signer, host)| (signer, service.accept(group(host))));
                advance(Duration::from_millis(50)).await;
                for (index, (signer, pending)) in pending.into_iter().enumerate() {
                    if let Some((id, close)) = pending
                        && close.has_changed().is_ok()
                    {
                        if restart && attempts == 1 {
                            assert!(matches!(service.sockets[&id].pool, Pool::Stranger));
                        }
                        let (out, _reply) = Outbox::recorded();
                        if service.attach(id, signer, out).is_ok() {
                            got[index] += 1;
                        }
                        service.disconnect(id);
                    }
                }
            } else {
                advance(Duration::from_millis(50)).await;
            }
        }
        eprintln!(
            "restart={restart}, flood with door={with_door}: {got:?} of {attempts} each (computer, machine, pairing)"
        );
        assert!(got.iter().all(|count| count * 100 >= attempts * 95));
        for host in 10..14 {
            for _ in 0..limits::UNKNOWN_PER_ADDRESS {
                let _ = flood_open(&mut service, group(host), with_door);
            }
        }
        let (id, _, reply, _) = attempted(&mut service, group(400), owner).unwrap();
        assert!(attempted(&mut service, group(401), machine).is_some());
        pair(&mut service, id, reply, &list, &keys, group(402));
    }

    #[tokio::test(start_paused = true)]
    async fn four_groups_renew_for_a_minute() {
        four_groups_keep_opening(false, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn four_groups_renew_for_a_minute_after_restart() {
        four_groups_keep_opening(true, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn four_groups_without_door_tokens_renew_for_a_minute_after_restart() {
        four_groups_keep_opening(true, false).await;
    }

    async fn groups_open_and_close_for_a_minute(groups: u16, with_door: bool) {
        let (_folder, mut service, [owner, machine, ..], keys, list) = setup();
        let flood = |service: &mut Service| {
            for host in 10..10 + groups {
                if let Some(id) = flood_open(service, group(host), with_door) {
                    service.disconnect(id);
                }
            }
        };
        let mut got = [0; 3];
        let mut pending = None;
        for tick in 0..6000u16 {
            flood(&mut service);
            if tick % 100 == 10 {
                // A fresh address on each attempt keeps all probes in the shared pool.
                let base = 100 + 3 * (tick / 100);
                pending = Some(
                    [
                        (owner, base),
                        (machine, base + 1),
                        (SigningKey::random().signer(), base + 2),
                    ]
                    .map(|(signer, host)| (signer, service.accept(group(host)))),
                );
            }
            if tick % 100 == 15 {
                for (index, (signer, socket)) in pending.take().unwrap().into_iter().enumerate() {
                    let Some((id, close)) = socket else { continue };
                    assert!(matches!(service.sockets[&id].pool, Pool::Stranger));
                    assert!(close.has_changed().is_ok());
                    if service.proof_delay(id, Some(signer)).is_some() {
                        let (out, mut reply) = Outbox::recorded();
                        if let Ok(access) = service.attach(id, signer, out) {
                            match access {
                                Access::Device(_) => assert_eq!(index, 0),
                                Access::Machine(_) => assert_eq!(index, 1),
                                Access::Unknown => {
                                    assert_eq!(index, 2);
                                    let (slot, _) = offer();
                                    assert!(service.handle(
                                        id,
                                        Frame::new(Kind::PairWait, slot.as_str().as_bytes().into())
                                    ));
                                    assert!(reply().is_none());
                                }
                                _ => panic!("unexpected role {access:?}"),
                            }
                            got[index] += 1;
                        }
                    }
                    service.disconnect(id);
                }
            }
            advance(Duration::from_millis(10)).await;
        }
        eprintln!(
            "{groups} groups opening and closing, flood with door={with_door}: {got:?} of 60 each (computer, machine, pairing offer)"
        );
        assert!(got.iter().all(|count| *count >= 57));

        flood(&mut service);
        let (id, _, reply, _) = attempted(&mut service, group(400), owner).unwrap();
        assert!(attempted(&mut service, group(401), machine).is_some());
        pair(&mut service, id, reply, &list, &keys, group(402));
    }

    #[tokio::test(start_paused = true)]
    async fn five_groups_opening_and_closing_leave_room_for_newcomers() {
        groups_open_and_close_for_a_minute(5, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn eight_groups_opening_and_closing_leave_room_for_newcomers() {
        groups_open_and_close_for_a_minute(8, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn eight_groups_without_door_tokens_opening_and_closing_leave_room_for_newcomers() {
        groups_open_and_close_for_a_minute(8, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn refusing_a_connection_for_lack_of_a_place_leaves_shared_credit() {
        let (_folder, mut service, ..) = setup();
        let mut held = Vec::new();
        for host in 10..14 {
            for _ in 0..limits::UNKNOWN_PER_ADDRESS {
                held.push(service.accept(group(host)).unwrap().0);
            }
        }
        for _ in 0..100 {
            for host in 10..14 {
                assert!(service.accept(group(host)).is_none());
            }
        }
        // Free a place without refilling either bucket, so the outcome no
        // longer depends on whether the login grace permits eviction.
        service.disconnect(held[0]);
        assert!(service.accept(group(100)).is_some());
    }

    fn ula(host: u16) -> IpAddr {
        format!("fd00:ab::{host:x}").parse().unwrap()
    }

    async fn private_ipv6_flood_leaves_room_for_a_new_address(addresses: u16) {
        let (_folder, mut service, [owner, machine, _, removed, ..], keys, list) = setup();
        for _ in 0..40 {
            for host in 10..10 + addresses {
                if let Some((id, _)) = service.accept(ula(host)) {
                    if service.proof_delay(id, Some(removed)).is_some() {
                        let (out, _reply) = Outbox::recorded();
                        assert_eq!(service.attach(id, removed, out), Ok(Access::Removed));
                    }
                    service.disconnect(id);
                }
            }
        }
        advance(Duration::from_secs(1)).await;
        for _ in 0..limits::UNKNOWN_PER_ADDRESS {
            for host in 10..10 + addresses {
                let _ = service.accept(ula(host));
            }
        }

        let held = service.sockets.len();
        assert_eq!(
            held,
            (usize::from(addresses) * limits::UNKNOWN_PER_ADDRESS).min(limits::UNKNOWN_PER_PREFIX)
        );
        let (id, close, reply, _) = attempted(&mut service, ula(1), owner)
            .expect("a cold computer can connect from a different private IPv6 address");
        assert!(attempted(&mut service, ula(2), machine).is_some());
        pair(&mut service, id, reply, &list, &keys, ula(3));
        assert!(close.has_changed().is_ok());
        eprintln!(
            "{addresses} private IPv6 groups held {held} places. Computer, machine and pairing got in."
        );
    }

    #[tokio::test(start_paused = true)]
    async fn one_private_ipv6_address_cannot_stop_a_cold_login_or_pairing() {
        private_ipv6_flood_leaves_room_for_a_new_address(1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn eight_private_ipv6_addresses_cannot_stop_a_cold_login_or_pairing() {
        private_ipv6_flood_leaves_room_for_a_new_address(8).await;
    }

    #[tokio::test(start_paused = true)]
    async fn global_ipv6_addresses_share_places_and_proof_attempts_by_prefix() {
        let (_folder, mut service, ..) = setup();
        let address = |host| format!("2001:db8::{host:x}").parse().unwrap();
        for host in 1..=4 {
            let (id, _) = service.accept(address(host)).unwrap();
            assert_eq!(
                service.proof_delay(id, None),
                Some(limits::STRANGER_PAUSE * (host - 1))
            );
        }
        assert!(service.accept(address(5)).is_none());
        assert!(service.accept("2001:db8:0:1::1".parse().unwrap()).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_flood_inside_the_owners_ipv6_network_cannot_take_reserved_places() {
        let (_folder, mut service, [owner, machine, ..], keys, list) = setup();
        for (address, signer) in [(ula(1), owner), (ula(2), machine)] {
            let (id, ..) = attempted(&mut service, address, signer).unwrap();
            service.disconnect(id);
        }
        let (alias, _) = service.accept(ula(4)).unwrap();
        let independent = matches!(service.sockets[&alias].pool, Pool::Stranger);
        service.disconnect(alias);
        let mut got = [0; 2];
        for tick in 0..200 {
            let _ = service.accept(ula(3));
            if tick % 20 == 19 {
                for (index, (address, signer)) in
                    [(ula(1), owner), (ula(2), machine)].into_iter().enumerate()
                {
                    if let Some((id, _, _, _)) = attempted(&mut service, address, signer) {
                        got[index] += 1;
                        service.disconnect(id);
                    }
                }
            }
            advance(Duration::from_millis(20)).await;
        }
        eprintln!("one IPv6 /64: {got:?} of 10 each (computer, machine)");
        assert_eq!(got, [10, 10]);
        assert!(independent);
        let (id, _, reply, _) = attempted(&mut service, ula(1), owner).unwrap();
        assert!(attempted(&mut service, ula(2), machine).is_some());
        pair(&mut service, id, reply, &list, &keys, group(80));
    }

    #[tokio::test(start_paused = true)]
    async fn remembered_ipv6_addresses_have_separate_reserved_places() {
        let (_folder, mut service, [owner, machine, phone, ..], ..) = setup();
        for (host, signer) in [(1, owner), (2, machine), (3, phone)] {
            let (id, ..) = attempted(&mut service, ula(host), signer).unwrap();
            service.disconnect(id);
        }
        for (host, signer) in [(1, owner), (2, machine), (3, phone)] {
            for _ in 0..limits::RECENT_PER_SIGNER {
                let (id, _) = service.accept(ula(host)).unwrap();
                assert!(
                    matches!(service.sockets[&id].pool, Pool::Recent(saved) if saved == signer)
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn four_phones_cannot_fill_all_known_places_against_the_owner_and_machine() {
        let (_folder, mut service, [owner, machine, ..], owner_keys, mut owner_list) = setup();
        let (stolen_keys, stolen) = member(MemberKind::Phone);
        extend(
            &mut service,
            &mut owner_list,
            &owner_keys,
            Edit::Add(&stolen),
        );
        let code = PairingCode::random();
        let welcome = Welcome::lock(&owner_list, &code, &stolen).unwrap();
        let state = service.members.as_ref().unwrap();
        let view = state.view(stolen.device.signer, 0);
        let mut stolen_list = Welcome::open(&code, &stolen, &welcome)
            .unwrap()
            .user_agreed()
            .join(&stolen_keys, &view, None)
            .unwrap()
            .list;
        let mut phones = vec![stolen.device.signer];
        for _ in 0..3 {
            let (_, added) = member(MemberKind::Phone);
            extend(
                &mut service,
                &mut stolen_list,
                &stolen_keys,
                Edit::Add(&added),
            );
            phones.push(added.device.signer);
        }
        let view = service
            .members
            .as_ref()
            .unwrap()
            .view(owner, owner_list.number());
        owner_list = owner_list.follow(&owner_keys, &view, None).unwrap().list;

        let mut first = Vec::new();
        for (index, signer) in phones.into_iter().enumerate() {
            for socket in 0..16 {
                let (id, ..) =
                    attempted(&mut service, group(10 + 16 * index as u16 + socket), signer)
                        .unwrap();
                if socket == 0 {
                    first.push(id);
                }
            }
        }
        assert_eq!(service.peers.len(), 64);
        let (id, _, reply, _) =
            attempted(&mut service, group(100), owner).expect("owner can displace a phone");
        assert!(attempted(&mut service, group(101), machine).is_some());
        assert_eq!(
            first
                .iter()
                .filter(|id| !service.peers.contains_key(id))
                .count(),
            2
        );
        assert!(service.peers.contains_key(&id));
        pair(
            &mut service,
            id,
            reply,
            &owner_list,
            &owner_keys,
            group(102),
        );
        eprintln!("64 occupied known places: owner, machine and new pairing got in");
    }

    #[tokio::test(start_paused = true)]
    async fn known_place_ties_use_the_signed_member_kind() {
        let (_folder, mut service, [owner, machine, phone, ..], keys, mut list) = setup();
        let (_, guest_phone) = member(MemberKind::Phone);
        extend(&mut service, &mut list, &keys, Edit::Add(&guest_phone));
        let (_, guest_machine) = member(MemberKind::Machine);
        extend(&mut service, &mut list, &keys, Edit::Add(&guest_machine));
        let oldest_machine = attempted(&mut service, group(1), machine).unwrap().0;
        let old_phone = attempted(&mut service, group(2), phone).unwrap().0;
        for host in 3..=64 {
            let (_, machine) = member(MemberKind::Machine);
            extend(&mut service, &mut list, &keys, Edit::Add(&machine));
            assert!(attempted(&mut service, group(host), machine.device.signer).is_some());
        }
        assert!(attempted(&mut service, group(65), guest_phone.device.signer).is_none());
        assert!(service.peers.contains_key(&old_phone));
        assert!(attempted(&mut service, group(66), guest_machine.device.signer).is_some());
        assert!(!service.peers.contains_key(&old_phone));
        assert!(service.peers.contains_key(&oldest_machine));
        assert!(attempted(&mut service, group(67), owner).is_some());
        assert!(!service.peers.contains_key(&oldest_machine));
    }

    #[tokio::test(start_paused = true)]
    async fn computers_can_keep_thirty_two_connections_for_following_terminals() {
        let (_folder, mut service, [owner, machine, ..], ..) = setup();
        let mut live = Vec::new();
        for host in 1..=32 {
            let (id, close, _, _) = attempted(&mut service, group(host), owner).unwrap();
            live.push((id, close));
        }
        advance(wire::HEARTBEAT).await;
        for (id, _) in &live {
            assert!(service.handle(*id, Frame::empty(Kind::Pong)));
        }
        advance(wire::HEARTBEAT).await;
        assert!(attempted(&mut service, group(33), owner).is_none());
        assert!(
            live.iter().all(|(id, close)| {
                service.peers.contains_key(id) && close.has_changed().is_ok()
            })
        );
        assert!(attempted(&mut service, group(34), machine).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_returning_from_sleep_can_replace_its_silent_connections() {
        let (_folder, mut service, [owner, ..], ..) = setup();
        let old: Vec<_> = (1..=32)
            .map(|host| attempted(&mut service, group(host), owner).unwrap().1)
            .collect();
        advance(wire::IDLE - Duration::from_secs(1)).await;
        for _ in 0..32 {
            assert!(attempted(&mut service, group(40), owner).is_some());
        }
        assert!(old.iter().all(|close| close.has_changed().is_err()));
        assert_eq!(service.peers.len(), 32);
    }

    #[tokio::test(start_paused = true)]
    async fn a_restore_stage_survives_three_minutes_and_ends_with_the_approval() {
        let (_folder, mut service, [_, ..], owner_keys, mut list) = setup();
        let (_, new) = member(MemberKind::Computer);
        let change = list.change(&owner_keys.signing, Edit::Add(&new)).unwrap();
        let mut newer = service.members.as_ref().unwrap().clone();
        newer.apply(&change.to_bytes()).unwrap();
        let view = newer.view(owner_keys.id().signer, list.number());
        list = list.follow(&owner_keys, &view, Some(&change)).unwrap().list;
        let second = list.change(&owner_keys.signing, Edit::Refresh).unwrap();
        let (_, _prompts, _) = service.open_approval(StartMode::Restore).unwrap();
        let (id, close, mut reply, role) =
            attempted(&mut service, group(1), new.device.signer).unwrap();
        assert_eq!(role, Access::Unknown);
        super::super::start_tests::prove_current(&mut service, id);
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        assert!(service.handle(id, Frame::empty(Kind::Begin)));
        assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
        for (index, link) in [change.link(), second.link()].into_iter().enumerate() {
            let mut body = Vec::new();
            put_part(&mut body, link.to_bytes());
            assert!(close.has_changed().is_ok());
            assert!(service.handle(id, Frame::new(Kind::CatchUp, body)));
            assert_eq!(reply(), Some(Frame::empty(Kind::Ok)));
            if index == 0 {
                advance(limits::STRANGER_LIFE + Duration::from_secs(1)).await;
                service.maintain().unwrap();
                for _ in 0..limits::UNKNOWN_PER_ADDRESS {
                    let _ = service.accept(group(1));
                }
            }
        }
        advance(wire::APPROVAL - limits::STRANGER_LIFE).await;
        service.maintain().unwrap();
        assert!(close.has_changed().is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn newcomers_survive_a_sustained_first_message_flood() {
    first_message_newcomers(6).await;
}

#[tokio::test(start_paused = true)]
#[ignore = "one-minute first-message fairness measurement"]
async fn measure_newcomers_during_a_minute_of_first_messages() {
    first_message_newcomers(60).await;
}

async fn first_message_newcomers(seconds: u32) {
    use std::{collections::VecDeque, net::Ipv6Addr};
    use tokio::time::advance;

    for one_prefix in [true, false] {
        let (_folder, mut service, ..) = setup();
        let mut held = VecDeque::new();
        let mut successes = 0;
        let mut newcomer = None;
        for tick in 0..seconds * 2000 {
            if tick >= 10_000 {
                while held.front().is_some_and(|(until, _)| *until <= tick) {
                    let (_, place) = held.pop_front().unwrap();
                    service.end_hello(&place);
                }
            }
            let network = (tick % 256) as u16;
            let source = if one_prefix {
                Ipv6Addr::new(0x2001, 0xdb8, 0, network, 0, 0, 0, 1)
            } else {
                Ipv6Addr::new(0x2001, 0xdb8, network, 0, 0, 0, 0, 1)
            };
            if let Some(place) = service.begin_hello(source.into()) {
                held.push_back((tick + 10_000, place));
            }
            if tick % 2000 == 0 {
                newcomer = service.begin_hello(group(1000));
            }
            if tick % 2000 == 300
                && let Some(place) = newcomer.take()
                && service.end_hello(&place)
            {
                successes += 1;
            }
            advance(Duration::from_micros(500)).await;
        }
        eprintln!("2000/s for {seconds} s, one /56={one_prefix}: {successes}/{seconds}");
        assert!(
            successes >= seconds - u32::from(seconds == 60),
            "only {successes} newcomers got in"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_cold_machine_can_login_with_an_old_door_during_a_flood() {
    for groups in [2, 8] {
        let (_folder, mut service, [_, machine, ..], ..) = setup();
        let mut held = VecDeque::new();
        let mut successes = 0;
        for tick in 0..800 {
            while held.front().is_some_and(|(until, _)| *until <= tick) {
                let (_, id) = held.pop_front().unwrap();
                service.disconnect(id);
            }
            for host in 1..=groups {
                if let Some((id, _, _)) = hello_without_door(&mut service, group(host)) {
                    held.push_back((tick + 60, id));
                }
            }
            if tick % 20 == 5
                && let Some((id, _, _)) = hello_without_door(&mut service, group(1000))
            {
                let (out, _reply) = Outbox::recorded();
                assert!(matches!(
                    service.attach(id, machine, out),
                    Ok(Access::Machine(_))
                ));
                service.disconnect(id);
                // Simulate another cold source on the machine's next attempt.
                service.admission.retain_known(|_| false);
                successes += 1;
            }
            tokio::time::advance(Duration::from_millis(50)).await;
        }
        eprintln!("{groups} no-door flood groups: {successes}/40");
        assert_eq!(successes, 40);
    }
}

#[tokio::test(start_paused = true)]
async fn one_group_cannot_fill_the_door_table() {
    let (_folder, mut service, ..) = setup();
    let key = service.door_updates().borrow().key.clone();
    let address = group(1);
    for _ in 0..1024 {
        let label = door::new_token(&key).unwrap();
        if let Some((id, _, _)) = service.accept_hello(address, Some(&label), false) {
            service.disconnect(id);
        }
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    let label = door::new_token(&key).unwrap();
    let (id, _, good) = service.accept_hello(address, Some(&label), false).unwrap();
    assert!(!good);
    service.disconnect(id);
    let label = door::new_token(&key).unwrap();
    assert!(
        service
            .accept_hello(group(2), Some(&label), false)
            .unwrap()
            .2
    );
}

#[tokio::test(start_paused = true)]
async fn the_global_first_message_prefix_uses_only_a_quarter_of_its_lane() {
    use std::net::Ipv6Addr;
    let (_folder, mut service, ..) = setup();
    let address = |network| Ipv6Addr::new(0x2001, 0xdb8, 0, network, 0, 0, 0, 1).into();
    let held = (0..256)
        .filter_map(|network| service.begin_hello(address(network)))
        .collect::<Vec<_>>();
    assert_eq!(held.len(), limits::FIRST_MESSAGES / 4);
    assert!(service.begin_hello(address(256)).is_some());
    for place in held {
        service.end_hello(&place);
    }
}

#[tokio::test(start_paused = true)]
async fn no_door_login_survives_a_sustained_flood() {
    use std::net::Ipv6Addr;
    for groups in [8, 16, 32, 256] {
        let results = no_door_trials(200, 8, |step| {
            let host = (step % groups) as u16;
            if groups == 256 {
                Ipv6Addr::new(0x2001, 0xdb8, 0, host, 0, 0, 0, 1).into()
            } else {
                group(host + 1)
            }
        })
        .await;
        assert_eq!(results, [8; 3], "{groups} source groups");
    }
}

#[tokio::test(start_paused = true)]
async fn no_door_login_survives_many_subnets_of_one_ipv6_network() {
    assert_eq!(no_door_ipv6_table(5).await, [[5; 3]; 2]);
}

#[tokio::test(start_paused = true)]
#[ignore = "long no-door login fairness measurement"]
async fn measure_no_door_login_from_outside_a_busy_ipv6_network() {
    assert_eq!(no_door_ipv6_table(40).await, [[40; 3]; 2]);
}

async fn no_door_ipv6_table(trials: u32) -> [[usize; 3]; 2] {
    use std::net::Ipv6Addr;

    let mut table = [[0; 3]; 2];
    for (row, rate) in table.iter_mut().zip([200, 2000]) {
        *row = no_door_trials(rate, trials, |step| {
            let subnet = ((step % 256) as u16) << 8;
            Ipv6Addr::new(0x2001, 0xdb8, 0, subnet, 0, 0, 0, 1).into()
        })
        .await;
        eprintln!("256 /56s in one /48 at {rate}/s, 0/200/400 ms: {row:?}/{trials}");
    }
    table
}

async fn no_door_trials(rate: u32, trials: u32, source: impl Fn(u32) -> IpAddr) -> [usize; 3] {
    let mut results = [0; 3];
    for (got, delay) in results.iter_mut().zip([0, 200, 400]) {
        let (_folder, mut service, [_, machine, ..], ..) = setup();
        let mut held = VecDeque::new();
        let mut pending = None;
        for step in 0..trials * rate {
            while held.front().is_some_and(|(until, _)| *until <= step) {
                let (_, id) = held.pop_front().unwrap();
                service.disconnect(id);
            }
            if let Some((id, _, _)) = hello_without_door(&mut service, source(step)) {
                held.push_back((step + 3 * rate, id));
            }
            if step % rate == 19 {
                pending = hello_without_door(&mut service, group(1000));
            }
            if step % rate == 19 + rate * delay / 1000
                && let Some((id, _, _)) = pending.take()
            {
                let (out, _reply) = Outbox::recorded();
                *got += usize::from(matches!(
                    service.attach(id, machine, out),
                    Ok(Access::Machine(_))
                ));
                service.disconnect(id);
                service.admission.retain_known(|_| false);
            }
            tokio::time::advance(Duration::from_micros(1_000_000 / u64::from(rate))).await;
        }
    }
    results
}

#[tokio::test(start_paused = true)]
async fn first_messages_survive_one_busy_ipv6_network() {
    assert_eq!(first_message_trials(8000, true, 1, 2000).await, 4);
}

#[tokio::test(start_paused = true)]
#[ignore = "long first-message fairness measurement"]
async fn measure_first_message_fairness_at_several_flood_rates() {
    let mut results = Vec::new();
    for (rate, ipv6) in [
        (2000, true),
        (4000, true),
        (8000, true),
        (2000, false),
        (4000, false),
    ] {
        let got = first_message_trials(rate, ipv6, 48, rate).await;
        eprintln!("first messages, IPv6={ipv6}, {rate}/s: {got}/48");
        results.push(got);
    }
    assert!(results[..4].iter().all(|&got| got >= 47), "{results:?}");
}

async fn first_message_trials(rate: u32, ipv6: bool, seconds: u32, interval: u32) -> usize {
    use std::net::Ipv6Addr;
    let (_folder, mut service, ..) = setup();
    let mut held = VecDeque::new();
    let mut pending = None;
    let mut got = 0;
    for step in 0..seconds * rate {
        while held
            .front()
            .is_some_and(|(until, _): &(u32, _)| *until <= step)
        {
            let (_, place) = held.pop_front().unwrap();
            service.end_hello(&place);
        }
        let source = if ipv6 {
            // Spread consecutive arrivals over all 256 /56s of one /48.
            let network = (step as u16).rotate_left(8);
            Ipv6Addr::new(0x2001, 0xdb8, 0, network, 0, 0, 0, 1).into()
        } else {
            group(1 + (step % 1000) as u16)
        };
        if let Some(place) = service.begin_hello(source) {
            held.push_back((step + 5 * rate, place));
        }
        if step % interval == 19 {
            pending = service.begin_hello(group(2000));
        }
        if step % interval == 19 + rate * 150 / 1000
            && let Some(place) = pending.take()
            && service.end_hello(&place)
        {
            got += 1;
        }
        tokio::time::advance(Duration::from_micros(1_000_000 / u64::from(rate))).await;
    }
    got
}
