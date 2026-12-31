use super::*;
use essorun_connection::{Reader, State, put_part, write};
use essorun_core::sign::Label;
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use tokio::net::TcpSocket;
use tokio::net::TcpStream;

fn labelled(label: &str, bytes: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update([label.len() as u8]);
    hash.update(label);
    hash.update(bytes);
    hash.finalize().into()
}

/// What a phone with a changed app can send: its own good link, but with any copy.
fn with_copy(change: &Change, by: &SigningKey, copy: &[u8]) -> Vec<u8> {
    let all = change.to_bytes();
    let mut link = change.link().to_bytes().to_vec();
    let place = link.len() - 32 * change.link().devices().len() - 64;
    link[place..place + 32].copy_from_slice(&labelled("essorun/change-part/1", copy));
    let signature = by.sign(Label::new("essorun/members/1"), &link[97..]);
    link[33..97].copy_from_slice(&signature.to_bytes());
    let rest = 1 + 4 + link.len() + 4 + change.copy().len();
    let mut out = vec![1];
    put_part(&mut out, &link);
    put_part(&mut out, copy);
    out.extend_from_slice(&all[rest..]);
    out
}

fn joined(members: &Members, person: &Person) -> DeviceList {
    let code = PairingCode::random();
    let welcome =
        essorun_core::pairing::Welcome::lock(&members.list, &code, &person.known).unwrap();
    essorun_core::pairing::Welcome::open(&code, &person.known, &welcome)
        .unwrap()
        .user_agreed()
        .join(
            &person.keys,
            &members.saved.view(person.keys.id().signer, 0),
            None,
        )
        .unwrap()
        .list
}

type Locked = tokio_rustls::client::TlsStream<TcpStream>;

pub(super) struct Raw {
    pub read: Reader<tokio::io::ReadHalf<Locked>>,
    pub send: tokio::io::WriteHalf<Locked>,
}

pub(super) async fn lock_stream(
    stream: TcpStream,
    address: &ServerAddress,
) -> std::io::Result<Locked> {
    let (pin, door) = address.require_keys().unwrap();
    let token = essorun_connection::door::new_token(door).unwrap();
    lock_named(stream, *pin, token).await
}

pub(super) async fn lock_named(
    stream: TcpStream,
    pin: essorun_core::address::ServerKey,
    token: String,
) -> std::io::Result<Locked> {
    tokio_rustls::TlsConnector::from(essorun_connection::tls::client_config(pin).unwrap())
        .connect(
            rustls::pki_types::ServerName::try_from(token).unwrap(),
            stream,
        )
        .await
}

pub(super) async fn lock(address: &ServerAddress) -> std::io::Result<Locked> {
    lock_stream(
        TcpStream::connect(address.socket().unwrap()).await?,
        address,
    )
    .await
}

pub(super) async fn raw(stream: TcpStream, address: &ServerAddress, key: &SigningKey) -> Raw {
    let stream = lock_stream(stream, address).await.unwrap();
    let session = stream.get_ref().1;
    let public = session.peer_certificates().unwrap()[0].as_ref().to_vec();
    let exporter = session
        .export_keying_material([0; 32], essorun_connection::tls::EXPORTER, None)
        .unwrap();
    let binding = login::Binding {
        public_key: &public,
        exporter,
    };
    let (read, mut send) = tokio::io::split(stream);
    let mut read = Reader::new(read);
    let hello = read.read(State::Small).await.unwrap();
    let proof = login::prove(
        key,
        hello.body[2..].try_into().unwrap(),
        login::VERSION,
        &binding,
    );
    let body = [&hello.body[..2], &proof].concat();
    write(&mut send, &Frame::new(Kind::Proof, body))
        .await
        .unwrap();
    assert_eq!(read.read(State::Small).await.unwrap().kind, Kind::Identity);
    Raw { read, send }
}

#[cfg(target_os = "linux")]
pub(super) async fn from_address(last: u8, address: &ServerAddress) -> std::io::Result<TcpStream> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from(([127, 0, 0, last], 0)))?;
    socket.connect(address.socket().unwrap()).await
}

pub(super) struct Setup {
    pub(super) folder: tempfile::TempDir,
    pub(super) running: Running,
    pub(super) members: Members,
    pub(super) owner: Client,
}

pub(super) async fn setup() -> Setup {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let members = Members::start(folder.path(), &running).await;
    let owner = members.owner.connect(&running.address).await;
    Setup {
        folder,
        running,
        members,
        owner,
    }
}

pub(super) fn sealed(
    members: &Members,
    machine: &Person,
    key: &SessionKey,
    number: u64,
    text: &[u8],
) -> Vec<u8> {
    let signing = &machine.keys.signing;
    SealedEntry::lock(key, EntryKind::Entry, number, text, &members.list, signing)
        .unwrap()
        .to_bytes()
}

pub(super) async fn with_machine(s: &mut Setup) -> (Person, Client, Id, SessionKey) {
    let machine = Person::new(MemberKind::Machine);
    s.members.add(&mut s.owner, &machine).await;
    let mut writer = s.members.ready(&machine, &s.running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&s.members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    (machine, writer, session, key)
}

#[tokio::test]
async fn phone_can_repair_recovery_data_but_not_fill_the_chain() {
    let mut s = setup().await;
    let phone = Person::new(MemberKind::Phone);
    s.members.add(&mut s.owner, &phone).await;
    let mut list = joined(&s.members, &phone);
    let mut peer = phone.connect(&s.running.address).await;
    for _ in 0..3 {
        let change = list.change(&phone.keys.signing, Edit::Refresh).unwrap();
        ok(&mut peer, Kind::Change, change.to_bytes()).await;
        s.members.follow(&change);
        list = list
            .follow(
                &phone.keys,
                &s.members.saved.view(phone.keys.id().signer, list.number()),
                Some(&change),
            )
            .unwrap()
            .list;
    }
    let extra = list.change(&phone.keys.signing, Edit::Refresh).unwrap();
    s.running.task.abort();
    assert!(matches!((&mut s.running.task).await, Err(error) if error.is_cancelled()));
    let running = Running::start(s.folder.path()).await;
    let mut peer = phone.connect(&running.address).await;
    problem(
        &mut peer,
        Kind::Change,
        extra.to_bytes(),
        Problem::PhoneRefreshLimit,
    )
    .await;
}

#[tokio::test]
async fn large_private_parts_leave_a_readable_final_link() {
    let mut s = setup().await;
    let phone = Person::new(MemberKind::Phone);
    s.members.add(&mut s.owner, &phone).await;
    let mut list = joined(&s.members, &phone);
    let mut saved = s.members.saved.clone();
    let mut peer = phone.connect(&s.running.address).await;
    for _ in 0..3 {
        let new = Person::new(MemberKind::Machine);
        let change = list
            .change(&phone.keys.signing, Edit::Add(&new.known))
            .unwrap();
        ok(&mut peer, Kind::Change, change.to_bytes()).await;
        saved.apply(&change.to_bytes()).unwrap();
        list = list
            .follow(
                &phone.keys,
                &saved.view(phone.keys.id().signer, list.number()),
                Some(&change),
            )
            .unwrap()
            .list;
    }
    let new = Person::new(MemberKind::Machine);
    let change = list
        .change(&phone.keys.signing, Edit::Add(&new.known))
        .unwrap();
    let overhead = change.to_bytes().len() - change.copy().len();
    let too_large = with_copy(
        &change,
        &phone.keys.signing,
        &vec![7; 4 * 1024 * 1024 - overhead],
    );
    problem(&mut peer, Kind::Change, too_large, Problem::Invalid).await;
    let copy = vec![7; 4 * 1024 * 1024 - overhead - 768];
    let bytes = with_copy(&change, &phone.keys.signing, &copy);
    ok(&mut peer, Kind::Change, bytes.clone()).await;
    saved.apply(&bytes).unwrap();
    let mut number = 0u64;
    let mut pages = 0;
    loop {
        let response = ask(&mut s.owner, Kind::Links, number.to_be_bytes()).await;
        assert_eq!(response.kind, Kind::Data);
        let mut fields = essorun_connection::Fields::new(&response.body[1..]);
        fields.part().unwrap();
        let private = fields.part().unwrap();
        fields.part().unwrap();
        let mut last = &[][..];
        while !fields.rest().is_empty() {
            last = fields.part().unwrap();
            number += 1;
        }
        pages += 1;
        if response.body[0] == 0 {
            assert_eq!(private, copy);
            assert_eq!(last, saved.head().to_bytes());
            break;
        }
        assert!(!last.is_empty() && pages < 10 && private.is_empty());
    }
    assert!(pages > 1);
    assert_eq!(number, saved.head().number());
}

fn first_link(person: &Person) -> Change {
    DeviceList::start(&person.known, &person.keys.signing, &RecoveryKey::random()).unwrap()
}

async fn proposal(
    person: &Person,
    address: &ServerAddress,
) -> tokio::task::JoinHandle<Result<Frame, essorun_connection::Error>> {
    let mut peer = person.connect(address).await;
    ok(&mut peer, Kind::Begin, []).await;
    let first = first_link(person);
    tokio::spawn(async move { peer.ask(Frame::new(Kind::Start, first.to_bytes())).await })
}

#[tokio::test]
async fn declined_signer_cannot_take_the_same_terminal_again() {
    let s = setup().await;
    let mut local = admin(s.folder.path(), "new-start").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let first = Person::new(MemberKind::Computer);
    let asked = proposal(&first, &s.running.address).await;
    assert!(line(&mut local).await.contains("Compare"));
    assert!(line(&mut local).await.starts_with("Type "));
    local.get_mut().write_all(b"no\n").await.unwrap();
    assert!(line(&mut local).await.contains("Declined"));
    assert_eq!(
        asked.await.unwrap().unwrap(),
        Frame::problem(Problem::Forbidden)
    );
    let mut retry = first.connect(&s.running.address).await;
    problem(&mut retry, Kind::Begin, [], Problem::Forbidden).await;
    let next = Person::new(MemberKind::Computer);
    let asked = proposal(&next, &s.running.address).await;
    assert!(line(&mut local).await.contains("Compare"));
    assert!(line(&mut local).await.starts_with("Type "));
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
}

#[tokio::test]
async fn a_visible_proposal_freezes_membership_edits() {
    let mut s = setup().await;
    let mut local = admin(s.folder.path(), "new-start").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let asked = proposal(&Person::new(MemberKind::Computer), &s.running.address).await;
    assert!(line(&mut local).await.contains("Compare"));
    assert!(line(&mut local).await.starts_with("Type "));
    let refresh = s
        .members
        .list
        .change(&s.members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    problem(
        &mut s.owner,
        Kind::Change,
        refresh.to_bytes(),
        Problem::Busy,
    )
    .await;
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
}

#[tokio::test]
async fn an_invalid_proof_does_not_spend_the_words_window() {
    let s = setup().await;
    let (read, mut send) = tokio::io::split(lock(&s.running.address).await.unwrap());
    let mut read = Reader::new(read);
    let hello = read.read(State::Small).await.unwrap();
    let signer = s.members.words.public().signer.to_bytes();
    let proof = [&hello.body[..2], &signer, &[0; 64]].concat();
    write(&mut send, &Frame::new(Kind::Proof, proof))
        .await
        .unwrap();
    assert!(read.read(State::Small).await.is_err());
    let first = Client::connect(&s.running.address, &s.members.words.signing())
        .await
        .unwrap();
    assert_eq!(first.role(), essorun_connection::Role::Words);
    let error = Client::connect(&s.running.address, &s.members.words.signing())
        .await
        .err()
        .unwrap();
    assert_eq!(error.to_string(), Problem::Busy.text());
}

#[tokio::test]
async fn failed_proofs_slow_the_claimed_owner_without_locking_out_the_owner() {
    let folder = private_folder();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let service = server.service.clone();
    let address = server.address().unwrap();
    let running = Running {
        address: address.clone(),
        task: tokio::spawn(server.run()),
    };
    let members = Members::start(folder.path(), &running).await;
    let owner = members.owner.keys.id().signer;

    let pause = || {
        tokio::time::pause();
        let mut service = service.lock().unwrap();
        let (id, _) = service.accept(address.socket().unwrap().ip()).unwrap();
        let delay = service.proof_delay(id, Some(owner));
        service.disconnect(id);
        tokio::time::resume();
        delay
    };
    assert_eq!(pause(), Some(Duration::ZERO));
    for failed in 1..=2 {
        let (read, mut send) = tokio::io::split(lock(&address).await.unwrap());
        let mut read = Reader::new(read);
        let hello = read.read(State::Small).await.unwrap();
        let proof = [&hello.body[..2], &owner.to_bytes(), &[0; 64]].concat();
        write(&mut send, &Frame::new(Kind::Proof, proof))
            .await
            .unwrap();
        assert!(read.read(State::Small).await.is_err());
        assert_eq!(pause(), Some(crate::limits::STRANGER_PAUSE * failed));
    }
    assert_eq!(
        members.owner.connect(&address).await.role(),
        essorun_connection::Role::Device
    );
}

#[tokio::test(start_paused = true)]
async fn a_pairing_slot_has_one_device_and_addresses_have_a_share() {
    use crate::{Db, peers::Outbox, service::Service};

    let folder = private_folder();
    let owner = Person::new(MemberKind::Computer);
    let other = Person::new(MemberKind::Computer);
    let words = RecoveryKey::random();
    let first = DeviceList::start(&owner.known, &owner.keys.signing, &words).unwrap();
    let mut saved = ServerState::start(&first.to_bytes()).unwrap();
    let list = DeviceList::started(
        &first,
        None,
        &owner.keys,
        &saved.view(owner.keys.id().signer, 0),
    )
    .unwrap()
    .list;
    let added = list
        .change(&owner.keys.signing, Edit::Add(&other.known))
        .unwrap();
    saved.apply(&added.to_bytes()).unwrap();
    let mut db = Db::open(folder.path()).unwrap();
    db.save_members(&saved, true, true).unwrap();
    let mut service = Service::load(db).unwrap();
    // Use real address groups at the service boundary. All TCP loopback
    // addresses are deliberately treated as a single machine.
    let mut ask = |person: &Person, host: u8, kind, body| {
        let (peer, _socket) = service.accept([10, 0, 0, host].into()).unwrap();
        let (out, mut reply) = Outbox::recorded();
        service.attach(peer, person.keys.id().signer, out).unwrap();
        assert!(service.handle(peer, Frame::new(kind, body)));
        let answer = reply().unwrap();
        service.disconnect(peer);
        answer
    };

    let mut offer = |host, expected| {
        let person = Person::new(MemberKind::Phone);
        let code = PairingCode::random();
        let slot = code.slot().as_str().as_bytes().to_vec();
        let offer = person.known.offer(&code).unwrap();
        assert_eq!(
            ask(&person, host, Kind::Offer, [&slot, &offer[..]].concat()),
            expected,
        );
        (slot, offer)
    };
    let ok = Frame::empty(Kind::Ok);
    let (slot, bytes) = offer(1, ok.clone());
    for number in 1..crate::limits::PAIRS {
        if number.is_multiple_of(16) {
            tokio::time::advance(Duration::from_millis(250)).await;
        }
        offer(1 + (number / 4) as u8, ok.clone());
    }
    assert_eq!(
        ask(&owner, 101, Kind::TakeOffer, slot.clone()),
        Frame::new(Kind::Data, bytes.clone())
    );
    assert_eq!(
        ask(&other, 102, Kind::TakeOffer, slot.clone()),
        Frame::problem(Problem::Missing)
    );
    let newcomer = Person::new(MemberKind::Phone);
    let code = PairingCode::random();
    assert_eq!(
        ask(
            &newcomer,
            100,
            Kind::Offer,
            [
                code.slot().as_str().as_bytes(),
                &newcomer.known.offer(&code).unwrap(),
            ]
            .concat()
        ),
        ok,
    );
    assert_eq!(
        ask(&owner, 101, Kind::TakeOffer, slot),
        Frame::new(Kind::Data, bytes)
    );
}

// A Mac has only one address of its own at first, and this needs several.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_silent_crowd_leaves_room_for_a_known_device() {
    let s = setup().await;
    let mut silent = Vec::new();
    for number in 0..64 {
        silent.push(
            from_address(2 + number / 8, &s.running.address)
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        s.members.owner.connect(&s.running.address).await.role(),
        essorun_connection::Role::Device
    );
}

#[tokio::test]
async fn many_news_leave_the_request_and_connection_alive() {
    let mut s = setup().await;
    let (machine, mut writer, _, key) = with_machine(&mut s).await;
    for number in 1..=40 {
        ok(
            &mut writer,
            Kind::Entry,
            sealed(&s.members, &machine, &key, number, b"x"),
        )
        .await;
    }
    assert_eq!(
        ask(&mut s.owner, Kind::Links, 0u64.to_be_bytes())
            .await
            .kind,
        Kind::Data
    );
    assert_eq!(
        news(&mut s.owner, Kind::CopyChanged).await.kind,
        Kind::CopyChanged
    );
}

pub(super) fn say(members: &Members, machine: &Person, text: String) -> Vec<u8> {
    Command {
        id: Id::random(),
        from: members.owner.keys.id().signer,
        to: machine.known.id.clone(),
        sent: Moment::now(),
        lifetime_seconds: 600,
        request: Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: Id::random(),
            text,
        },
    }
    .lock(&members.owner.keys.signing, &members.list)
    .unwrap()
    .to_bytes()
}

#[tokio::test]
async fn routes_are_limited_across_connections_of_one_signer() {
    let mut s = setup().await;
    let (machine, mut writer, _, _) = with_machine(&mut s).await;
    let mut second = s.members.owner.connect(&s.running.address).await;
    let body = say(&s.members, &machine, "hello".into());
    for _ in 0..crate::limits::COMMANDS_PER_DEVICE {
        ok(&mut s.owner, Kind::Command, body.clone()).await;
        news(&mut writer, Kind::ForwardCommand).await;
    }
    problem(&mut second, Kind::Command, body, Problem::Busy).await;
}

#[tokio::test]
async fn a_large_entry_gets_a_page_by_itself() {
    let mut s = setup().await;
    let (machine, mut writer, session, key) = with_machine(&mut s).await;
    let bytes = sealed(&s.members, &machine, &key, 1, &vec![7; 3 * 1024 * 1024]);
    ok(&mut writer, Kind::Entry, bytes.clone()).await;
    ok(
        &mut writer,
        Kind::Entry,
        sealed(&s.members, &machine, &key, 2, b"x"),
    )
    .await;
    let request = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
        &0u64.to_be_bytes(),
    ]
    .concat();
    let reply = ask(&mut s.owner, Kind::Entries, request).await;
    let mut page = Page::read(&reply.body).unwrap();
    assert!(page.more);
    assert_eq!(page.next_row().unwrap(), Some(bytes.as_slice()));
    assert!(page.next_row().unwrap().is_none());
}

#[test]
fn the_live_database_uses_full_synchronous_writes() {
    let folder = private_folder();
    let db = crate::Db::open(folder.path()).unwrap();
    assert_eq!(db.synchronous_for_test(), 2);
}

#[tokio::test]
async fn machine_must_confirm_the_current_link_and_present_copies_cannot_be_forgotten() {
    let mut s = setup().await;
    let (machine, _confirmed, session, _) = with_machine(&mut s).await;
    let stream = TcpStream::connect(s.running.address.socket().unwrap())
        .await
        .unwrap();
    let mut unconfirmed = raw(stream, &s.running.address, &machine.keys.signing).await;
    while unconfirmed.read.read(State::Member).await.unwrap().kind != Kind::InventoryPage {}
    problem(
        &mut s.owner,
        Kind::Command,
        say(&s.members, &machine, "hello".into()),
        Problem::ListChanged,
    )
    .await;
    let place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
    ]
    .concat();
    problem(&mut s.owner, Kind::Forget, place, Problem::Forbidden).await;
    // The replacement still has its socket and can send a confirmation.
    write(
        &mut unconfirmed.send,
        &Frame::new(
            Kind::Confirm,
            s.members
                .list
                .confirm(&machine.known.id, &machine.keys.signing),
        ),
    )
    .await
    .unwrap();
    loop {
        let reply = unconfirmed.read.read(State::Member).await.unwrap();
        if reply.kind.is_reply() {
            assert_eq!(reply.kind, Kind::Ok);
            break;
        }
    }
}

#[tokio::test]
async fn strangers_are_eventually_blocked_but_the_owner_can_still_connect() {
    let s = setup().await;
    let key = SigningKey::random();
    let ip = &s.running.address;
    // The first setup already spent one try from this address.
    for _ in 1..crate::limits::STRANGER_TRIES {
        assert_eq!(
            Client::connect(ip, &key).await.unwrap().role(),
            essorun_connection::Role::Unknown
        );
    }
    assert!(Client::connect(ip, &key).await.is_err());
    assert_eq!(
        s.members.owner.connect(ip).await.role(),
        essorun_connection::Role::Device
    );
}

#[tokio::test]
async fn a_signer_has_a_share_of_membership_changes() {
    let mut s = setup().await;
    let phone = Person::new(MemberKind::Phone);
    s.members.add(&mut s.owner, &phone).await;
    for _ in 1..crate::limits::CHANGES_PER_SIGNER {
        let refresh = s
            .members
            .list
            .change(&s.members.owner.keys.signing, Edit::Refresh)
            .unwrap();
        s.members.change(&mut s.owner, &refresh).await;
    }
    let refresh = s
        .members
        .list
        .change(&s.members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    problem(
        &mut s.owner,
        Kind::Change,
        refresh.to_bytes(),
        Problem::Busy,
    )
    .await;
    let list = joined(&s.members, &phone);
    let refresh = list.change(&phone.keys.signing, Edit::Refresh).unwrap();
    ok(
        &mut phone.connect(&s.running.address).await,
        Kind::Change,
        refresh.to_bytes(),
    )
    .await;
}

#[tokio::test]
async fn admission_and_a_replaced_machine_cut_old_connections() {
    async fn closed(client: &mut Client) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while client.receive().await.is_ok() {}
        })
        .await
        .unwrap();
    }
    let mut s = setup().await;
    let (machine, mut writer, _, _) = with_machine(&mut s).await;
    let _next = machine.connect(&s.running.address).await;
    closed(&mut writer).await;
    let guest = Person::new(MemberKind::Computer);
    let mut guest_peer = guest.connect(&s.running.address).await;
    let mut words = Client::connect(&s.running.address, &s.members.words.signing())
        .await
        .unwrap();
    let invite = s
        .members
        .saved
        .ask_to_be_let_in(&s.members.words, &guest.known.id, guest.keys.id().signer)
        .unwrap();
    ok(&mut words, Kind::LetIn, invite).await;
    closed(&mut guest_peer).await;
    assert_eq!(
        guest.connect(&s.running.address).await.role(),
        essorun_connection::Role::LetIn
    );
}

// A Mac has only one address of its own at first, and this needs several.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_loopback_pairing_slot_has_one_owner_and_one_answering_device() {
    let mut s = setup().await;
    let other = Person::new(MemberKind::Computer);
    s.members.add(&mut s.owner, &other).await;
    let mut other = other.connect(&s.running.address).await;
    for number in 0..5 {
        let person = Person::new(MemberKind::Phone);
        let code = PairingCode::random();
        let slot = code.slot().as_str().as_bytes().to_vec();
        let key = &person.keys.signing;
        // One machine has many loopback addresses, and they count as one.
        let stream = from_address(2 + number as u8, &s.running.address)
            .await
            .unwrap();
        let mut peer = Client::authenticate(stream, &s.running.address, key)
            .await
            .unwrap();
        let offer = person.known.offer(&code).unwrap();
        let body = [&slot, &offer[..]].concat();
        ok(&mut peer, Kind::Offer, body).await;
        if number == 0 {
            assert_eq!(
                ask(&mut s.owner, Kind::TakeOffer, slot.clone()).await.body,
                offer
            );
            problem(&mut other, Kind::TakeOffer, slot, Problem::Missing).await;
            let second = PairingCode::random();
            problem(
                &mut peer,
                Kind::Offer,
                [
                    second.slot().as_str().as_bytes(),
                    &person.known.offer(&second).unwrap(),
                ]
                .concat(),
                Problem::Busy,
            )
            .await;
        }
    }
}

#[tokio::test]
async fn restore_requires_the_signer_and_explicit_phone_consent() {
    let mut s = setup().await;
    let phone = Person::new(MemberKind::Phone);
    s.members.add(&mut s.owner, &phone).await;
    let phone_list = joined(&s.members, &phone);
    let mut local = admin(s.folder.path(), "restore").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let mut guest = Person::new(MemberKind::Computer)
        .connect(&s.running.address)
        .await;
    ok(&mut guest, Kind::Begin, []).await;
    let response = ask(&mut guest, Kind::Links, 0u64.to_be_bytes()).await;
    assert_eq!(response.kind, Kind::Data);
    assert_eq!(
        response.body,
        [
            s.members.list.number().to_be_bytes().as_slice(),
            &s.members.list.members().name().to_bytes()
        ]
        .concat()
    );

    let refresh = s
        .members
        .list
        .change(&s.members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    let mut caller = phone.connect(&s.running.address).await;
    ok(&mut caller, Kind::Begin, []).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        problem(
            &mut caller,
            Kind::RestoreChange,
            refresh.to_bytes(),
            Problem::Forbidden,
        )
        .await;
    })
    .await
    .unwrap();
    let change = phone_list
        .change(&phone.keys.signing, Edit::Refresh)
        .unwrap();
    let asked = tokio::spawn(async move {
        caller
            .ask(Frame::new(Kind::RestoreChange, change.to_bytes()))
            .await
    });
    assert!(line(&mut local).await.contains("Phone"));
    while !line(&mut local).await.starts_with("Type yes phone") {}
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Declined"));
    assert_eq!(
        asked.await.unwrap().unwrap(),
        Frame::problem(Problem::Forbidden)
    );

    // The computer can proceed in the same terminal.
    let mut caller = s.members.owner.connect(&s.running.address).await;
    ok(&mut caller, Kind::Begin, []).await;
    s.members.follow(&refresh);
    let asked = tokio::spawn(async move {
        caller
            .ask(Frame::new(Kind::RestoreChange, refresh.to_bytes()))
            .await
    });
    assert!(line(&mut local).await.contains("Computer"));
    while !line(&mut local).await.starts_with("Type ") {}
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());

    let mut local = admin(s.folder.path(), "restore").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let mut caller = phone.connect(&s.running.address).await;
    ok(&mut caller, Kind::Begin, []).await;
    let change = joined(&s.members, &phone)
        .change(&phone.keys.signing, Edit::Refresh)
        .unwrap();
    let asked = tokio::spawn(async move {
        caller
            .ask(Frame::new(Kind::RestoreChange, change.to_bytes()))
            .await
    });
    assert!(line(&mut local).await.contains("Phone"));
    while !line(&mut local).await.starts_with("Type yes phone") {}
    local.get_mut().write_all(b"yes phone\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(asked.await.unwrap().is_err());
}

#[tokio::test(start_paused = true)]
async fn tentative_connections_are_bounded_by_address_and_in_total() {
    let folder = private_folder();
    let mut service = crate::Service::load(crate::Db::open(folder.path()).unwrap()).unwrap();
    let mut sockets = Vec::new();
    for host in 1..=32 {
        tokio::time::advance(crate::limits::LOGIN_GRACE).await;
        let first = sockets.len();
        for _ in 0..crate::limits::UNKNOWN_PER_ADDRESS + 1 {
            let address = std::net::IpAddr::from([10, 0, 0, host]);
            if let Some((_, socket)) = service.accept(address) {
                sockets.push(socket);
            }
        }
        let live_from_here = sockets[first..]
            .iter()
            .filter(|socket| socket.has_changed().is_ok())
            .count();
        assert!(live_from_here <= crate::limits::UNKNOWN_PER_ADDRESS);
        if host == 1 {
            assert_eq!(live_from_here, crate::limits::UNKNOWN_PER_ADDRESS);
        }
    }
    assert_eq!(
        sockets
            .iter()
            .filter(|socket| socket.has_changed().is_ok())
            .count(),
        crate::limits::UNKNOWN
    );
}

// A Mac has only one address of its own at first, and this needs several.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn local_listener_survives_an_unwritable_log_and_tcp_accept_recovers() {
    async fn child(folder: &Path, stderr: Stdio, limited: bool) -> ChildServer {
        let exe = std::env::current_exe().unwrap();
        let profile =
            "ulimit -n 20; exec \"$0\" --exact tests::server_in_child --ignored --nocapture";
        let mut command = if limited {
            let mut command = Process::new("bash");
            command.args(["-c", profile]).arg(&exe);
            command
        } else {
            let mut command = Process::new(&exe);
            command.args([
                "--exact",
                "tests::server_in_child",
                "--ignored",
                "--nocapture",
            ]);
            command
        };
        let child = command
            .env("ESSORUN_FIXTURE_FOLDER", folder)
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .unwrap();
        let mut child = ChildServer(child, SocketAddr::from(([127, 0, 0, 1], 0)).into());
        let address = wait_for_file(&folder.join("address")).await;
        child.1 = std::str::from_utf8(&address).unwrap().parse().unwrap();
        child
    }

    let s = setup().await;
    let folder = private_folder();
    let log_file = folder.path().join("accept.log");
    snapshot(s.folder.path(), folder.path());
    let limited = child(
        folder.path(),
        fs::File::create(&log_file).unwrap().into(),
        true,
    )
    .await;
    let mut held = Vec::new();
    for _ in 0..crate::limits::COMPUTER_CONNECTIONS {
        let mut stream = TcpStream::connect(limited.1.socket().unwrap())
            .await
            .unwrap();
        // Keep the accepted file open while the server waits for a ClientHello.
        // This fixture tests accept recovery, independently of TLS login time.
        stream.write_all(&[22]).await.unwrap();
        held.push(stream);
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while !fs::read_to_string(&log_file)
            .unwrap()
            .contains("accept failed")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(held);
    assert_eq!(
        Client::connect_retry(&limited.1, &s.members.owner.keys.signing, 4)
            .await
            .unwrap()
            .role(),
        essorun_connection::Role::Device
    );
    let mut status = admin(folder.path(), "status").await;
    assert!(line(&mut status).await.starts_with("Ready."));
    drop(limited);

    if let Ok(full) = fs::OpenOptions::new().write(true).open("/dev/full") {
        let folder = private_folder();
        let _child = child(folder.path(), full.into(), false).await;
        let mut status = admin(folder.path(), "status").await;
        assert!(line(&mut status).await.starts_with("Empty."));
    }
}

#[tokio::test]
async fn a_phone_cannot_forget_a_former_copy() {
    let mut s = setup().await;
    let (machine, _, session, _) = with_machine(&mut s).await;
    let phone = Person::new(MemberKind::Phone);
    s.members.add(&mut s.owner, &phone).await;
    let remove = s
        .members
        .list
        .change(
            &s.members.owner.keys.signing,
            Edit::Remove {
                signers: &[machine.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    s.members.change(&mut s.owner, &remove).await;
    let place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
    ]
    .concat();
    problem(
        &mut phone.connect(&s.running.address).await,
        Kind::Forget,
        place.clone(),
        Problem::Forbidden,
    )
    .await;
    ok(&mut s.owner, Kind::Forget, place).await;
}

#[tokio::test]
async fn relays_and_envelopes_stay_with_the_named_machine() {
    let mut s = setup().await;
    let machine = Person::new(MemberKind::Machine);
    let other = Person::new(MemberKind::Machine);
    s.members.add(&mut s.owner, &machine).await;
    s.members.add(&mut s.owner, &other).await;
    let mut writer = s.members.ready(&machine, &s.running.address).await;
    let mut wrong = s.members.ready(&other, &s.running.address).await;
    let key = SessionKey::new(&s.members.list, &Id::random(), &machine.keys.signing).unwrap();
    let mut envelope = key.envelope().to_bytes();
    envelope[17..33].copy_from_slice(other.known.id.as_str().as_bytes());
    let signature = machine.keys.signing.sign(
        Label::new("essorun/envelope/1"),
        &[&envelope[1..81], &envelope[145..]].concat(),
    );
    envelope[81..145].copy_from_slice(&signature.to_bytes());
    problem(&mut writer, Kind::Envelope, envelope, Problem::Invalid).await;

    let token = ok(
        &mut s.owner,
        Kind::Command,
        say(&s.members, &machine, "hello".into()),
    )
    .await;
    let answer = Answer {
        command: Id::random(),
        reply: Reply::Done,
    };
    let other_bytes = answer
        .lock(
            &other.keys.signing,
            &s.members.list,
            s.members.owner.keys.id().signer,
        )
        .unwrap()
        .to_bytes();
    problem(
        &mut wrong,
        Kind::Answer,
        [&token, &other_bytes[..]].concat(),
        Problem::Missing,
    )
    .await;
    let bytes = answer
        .lock(
            &machine.keys.signing,
            &s.members.list,
            s.members.owner.keys.id().signer,
        )
        .unwrap()
        .to_bytes();
    ok(&mut writer, Kind::Answer, [&token, &bytes[..]].concat()).await;
    assert_eq!(
        news(&mut s.owner, Kind::ForwardAnswer).await.body,
        [&token, &bytes[..]].concat()
    );
}

#[tokio::test]
async fn a_first_link_must_belong_to_the_device_on_the_line() {
    let s = setup().await;
    let mut local = admin(s.folder.path(), "new-start").await;
    assert!(line(&mut local).await.contains("Waiting"));
    let applicant = Person::new(MemberKind::Computer);
    let another = Person::new(MemberKind::Computer);
    let mut peer = applicant.connect(&s.running.address).await;
    ok(&mut peer, Kind::Begin, []).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        problem(
            &mut peer,
            Kind::Start,
            first_link(&another).to_bytes(),
            Problem::Forbidden,
        )
        .await;
    })
    .await
    .unwrap();
}
