use crate::{Config, Server};
use essorun_connection::{Client, Frame, Kind};
use essorun_core::{address::ServerAddress, keys::SigningKey};

#[tokio::test]
async fn a_locked_connection_works_on_an_ipv6_listener() {
    let folder = private_folder();
    let server = Server::bind(Config::for_tests_on(
        folder.path(),
        "[::1]:0".parse().unwrap(),
    ))
    .await
    .unwrap();
    let address = server.address().unwrap();
    let running = Running {
        address,
        task: tokio::spawn(server.run()),
    };
    let client = Client::connect(&running.address, &SigningKey::random())
        .await
        .unwrap();
    assert_eq!(client.role(), essorun_connection::Role::Unknown);
}

#[tokio::test]
async fn a_wrong_pin_is_refused_and_a_forwarded_port_works() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (pin, door) = running.address.require_keys().unwrap();
    let forwarded =
        ServerAddress::from(listener.local_addr().unwrap()).with_keys(*pin, door.clone());
    let backend = running.address.socket().unwrap();
    let proxy = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let mut server = tokio::net::TcpStream::connect(backend).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    });
    let key = SigningKey::random();
    let false_pin = essorun_core::address::ServerKey::from_bytes([4; 16]);
    let wrong = running.address.clone().with_keys(false_pin, door.clone());
    assert!(matches!(
        Client::connect(wrong, &key).await,
        Err(essorun_connection::Error::ServerKeyMismatch)
    ));
    let client = Client::connect(&forwarded, &key).await.unwrap();
    assert_eq!(client.role(), essorun_connection::Role::Unknown);
    drop(client);
    proxy.abort();
    let _ = proxy.await;
}

#[tokio::test]
async fn a_changed_record_is_refused_in_either_direction() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite},
        net::{TcpListener, TcpStream},
    };

    async fn relay(
        mut from: impl AsyncRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
        change: Arc<AtomicBool>,
    ) -> std::io::Result<()> {
        let mut header = [0; 5];
        loop {
            from.read_exact(&mut header).await?;
            let size = u16::from_be_bytes(header[3..].try_into().unwrap());
            let mut record = vec![0; usize::from(size)];
            from.read_exact(&mut record).await?;
            if header[0] == 23
                && change.swap(false, Ordering::SeqCst)
                && let Some(byte) = record.last_mut()
            {
                *byte ^= 1;
            }
            to.write_all(&header).await?;
            to.write_all(&record).await?;
        }
    }

    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    for towards_server in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (pin, door) = running.address.require_keys().unwrap();
        let address =
            ServerAddress::from(listener.local_addr().unwrap()).with_keys(*pin, door.clone());
        let backend = running.address.socket().unwrap();
        let change = Arc::new(AtomicBool::new(false));
        let each_way = [Arc::new(AtomicBool::new(false)), change.clone()];
        let proxy = tokio::spawn(async move {
            let (client, _) = listener.accept().await.unwrap();
            let (from_client, to_client) = client.into_split();
            let (from_server, to_server) = TcpStream::connect(backend).await.unwrap().into_split();
            tokio::select! {
                _ = relay(from_client, to_server, each_way[usize::from(towards_server)].clone()) => {},
                _ = relay(from_server, to_client, each_way[usize::from(!towards_server)].clone()) => {},
            }
        });
        let mut client = Client::connect(&address, &SigningKey::random())
            .await
            .unwrap();
        change.store(true, Ordering::SeqCst);
        assert!(
            tokio::time::timeout(
                Duration::from_secs(2),
                client.ask(Frame::empty(Kind::Links))
            )
            .await
            .unwrap()
            .is_err()
        );
        assert!(!change.load(Ordering::SeqCst));
        proxy.abort();
        let _ = proxy.await;
    }
}

#[tokio::test]
async fn a_tls_login_proof_cannot_be_used_on_another_connection_or_server() {
    use essorun_connection::{Reader, State, tls, write};

    let folder = private_folder();
    let first_server = Running::start(folder.path()).await;
    let other_folder = private_folder();
    let other_server = Running::start(other_folder.path()).await;
    let key = SigningKey::random();
    let mut first = repairs::lock(&first_server.address).await.unwrap();
    let connection = first.get_ref().1;
    let key_bytes = connection.peer_certificates().unwrap()[0].as_ref().to_vec();
    let original = login::Binding {
        public_key: &key_bytes,
        exporter: connection
            .export_keying_material([0; 32], tls::EXPORTER, None)
            .unwrap(),
    };
    let hello = Reader::new(&mut first).read(State::Small).await.unwrap();
    let proof = |challenge: &[u8; 32]| {
        Frame::new(
            Kind::Proof,
            [
                login::VERSION.to_be_bytes().as_slice(),
                &login::prove(&key, challenge, login::VERSION, &original),
            ]
            .concat(),
        )
    };
    let signed = proof(hello.body[2..].try_into().unwrap());
    write(&mut first, &signed).await.unwrap();
    assert_eq!(
        Reader::new(&mut first)
            .read(State::Small)
            .await
            .unwrap()
            .kind,
        Kind::Identity
    );
    for (address, replay) in [
        (&first_server.address, true),
        (&first_server.address, false),
        (&other_server.address, false),
    ] {
        let mut target = repairs::lock(address).await.unwrap();
        let hello = Reader::new(&mut target).read(State::Small).await.unwrap();
        let message = if replay {
            signed.clone()
        } else {
            proof(hello.body[2..].try_into().unwrap())
        };
        write(&mut target, &message).await.unwrap();
        assert!(Reader::new(&mut target).read(State::Small).await.is_err());
    }
}

#[tokio::test]
async fn rubbish_and_slow_or_oversized_first_messages_end() {
    use tokio::{io::AsyncReadExt, net::TcpStream};
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let target = running.address.socket().unwrap();
    for message in [
        b"GET / HTTP/1.1\r\n\r\n".as_slice(),
        b"rubbish".as_slice(),
        &[22],
        &[&[22, 3, 1, 0x40, 0], &[0; 8192][..]].concat(),
    ] {
        let mut stream = TcpStream::connect(target).await.unwrap();
        stream.write_all(message).await.unwrap();
        let mut response = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(6), stream.read_to_end(&mut response))
            .await
            .expect("a refused first message cannot hold the socket");
        assert!(!response.starts_with(&[0, 0, 0, 35, 1]));
    }
}

#[tokio::test]
async fn refuses_a_tls_twelve_client() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let output = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::process::Command::new("openssl")
            .args([
                "s_client",
                "-tls1_2",
                "-connect",
                &running.address.to_string(),
            ])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap();
    let output = match output {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("OpenSSL is unavailable for the TLS 1.2 check.");
            return;
        }
        result => result.unwrap(),
    };
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("alert protocol version"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn the_door_changes_for_connected_devices_and_a_returning_machine() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let offline = members.ready(&machine, &running.address).await;
    drop(offline);
    let stale = SigningKey::random();
    let mut guest = Client::connect(&running.address, &stale).await.unwrap();
    assert_eq!(guest.role(), essorun_connection::Role::Unknown);
    let mut local = admin(folder.path(), "new-door-key").await;
    assert!(line(&mut local).await.starts_with("Saved."));
    let mut local = admin(folder.path(), "address relay.example:8443").await;
    let mut text = zeroize::Zeroizing::new(String::new());
    local.read_line(&mut text).await.unwrap();
    let address: ServerAddress = text.trim_end().parse().unwrap();
    assert_eq!(address.host_name(), Some(("relay.example", 8443)));
    let (new_pin, new_door) = address.require_keys().unwrap();
    let (old_pin, old_door) = running.address.require_keys().unwrap();
    assert!(new_pin == old_pin && new_door != old_door);
    news(&mut owner, Kind::DoorKey).await;
    assert!(owner.door_update().unwrap().key == *new_door);
    let machine = machine.connect(&running.address).await;
    assert!(machine.door_update().unwrap().key == *new_door);
    assert!(guest.ask(Frame::empty(Kind::Begin)).await.is_err());
    assert!(Client::connect(&running.address, &stale).await.is_err());
}

#[tokio::test]
async fn a_silent_old_client_gets_an_upgrade_greeting() {
    let folder = private_folder();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let address = server.socket_address().unwrap();
    let task = tokio::spawn(server.run());
    let stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let mut reader = essorun_connection::Reader::new(stream);
    let started = tokio::time::Instant::now();
    let reply = tokio::time::timeout(
        Duration::from_secs(4),
        reader.read(essorun_connection::State::Small),
    )
    .await;
    task.abort();
    let _ = task.await;

    let greeting = reply.unwrap().unwrap();
    assert!(started.elapsed() >= Duration::from_millis(1800));
    assert_eq!(greeting.kind, Kind::Challenge);
    assert_eq!(greeting.body.len(), 34);
    assert_eq!(greeting.body[..2], login::VERSION.to_be_bytes());
}

#[tokio::test]
async fn an_old_address_asks_for_the_full_server_line() {
    let folder = private_folder();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let address = server.socket_address().unwrap();
    let task = tokio::spawn(server.run());
    let result = Client::connect(address, &SigningKey::random()).await;
    task.abort();
    let _ = task.await;

    let message = result
        .err()
        .expect("an address without keys must not log in")
        .to_string();
    assert!(message.contains("essorun-server address"), "{message}");
}

#[tokio::test]
async fn a_stranger_gets_no_data_and_the_program_refuses_public_and_wildcard_addresses() {
    let folder = private_folder();
    for host in ["0.0.0.0:0", "[::]:0", "192.0.2.1:0", "127.0.0.1:0"] {
        assert!(
            Server::bind(Config::new(folder.path(), vec![host.parse().unwrap()]))
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("private network address")
        );
    }
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let task = tokio::spawn(server.run());
    let mut client = Client::connect(address, &SigningKey::random())
        .await
        .unwrap();
    assert_eq!(client.role(), essorun_connection::Role::Unknown);
    assert_eq!(
        client.ask(Frame::empty(Kind::Links)).await.unwrap().kind,
        Kind::Error
    );
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn stranger_login_and_replies_match_before_during_and_after_approvals() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let stranger = SigningKey::random();
    let mut peer = Client::connect(&running.address, &stranger).await.unwrap();
    let wrong = StartCode::random();
    let slot = Id::random();
    let states = async |peer: &mut Client| {
        assert_eq!(peer.role(), essorun_connection::Role::Unknown);
        let proof = peer.start_proof(&wrong);
        let mut replies = Vec::new();
        for request in [
            proof,
            Frame::new(Kind::BeginStart, vec![0]),
            Frame::empty(Kind::Begin),
            Frame::empty(Kind::Start),
            Frame::empty(Kind::CatchUp),
            Frame::empty(Kind::RestoreChange),
            Frame::new(Kind::Links, 0u64.to_be_bytes().into()),
            Frame::new(Kind::WordsState, 0u64.to_be_bytes().into()),
            Frame::new(Kind::TakeWelcome, slot.as_str().as_bytes().into()),
        ] {
            replies.push(peer.ask(request).await.unwrap());
        }
        replies
    };
    let empty = states(&mut peer).await;
    assert_eq!(empty, vec![Frame::problem(Problem::Forbidden); 9]);
    let (mut local, _) = approval(folder.path(), "first-start").await;
    assert_eq!(states(&mut peer).await, empty);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), line(&mut local))
            .await
            .is_err()
    );
    local.get_mut().shutdown().await.unwrap();
    assert_eq!(line(&mut local).await, "");
    drop(local);

    let members = Members::start(folder.path(), &running).await;
    assert_eq!(states(&mut peer).await, empty);
    peer = Client::connect(&running.address, &stranger).await.unwrap();
    assert_eq!(states(&mut peer).await, empty);
    let (local, _) = approval(folder.path(), "new-start").await;
    assert_eq!(states(&mut peer).await, empty);
    drop(local);

    let mut owner = members.owner.connect(&running.address).await;
    let waiting = Person::new(MemberKind::Machine);
    let mut applicant = waiting.connect(&running.address).await;
    let pair_slot = Id::random();
    let slot_bytes = pair_slot.as_str().as_bytes().to_vec();
    let opened = tokio::spawn(async move { ask(&mut owner, Kind::TakeOffer, slot_bytes).await });
    ok(
        &mut applicant,
        Kind::PairWait,
        pair_slot.as_str().as_bytes(),
    )
    .await;
    assert_eq!(states(&mut peer).await, empty);
    problem(
        &mut peer,
        Kind::TakeWelcome,
        pair_slot.as_str().as_bytes(),
        Problem::Forbidden,
    )
    .await;
    drop(applicant);
    assert_eq!(opened.await.unwrap(), Frame::problem(Problem::Missing));

    let (_local, _) = approval(folder.path(), "restore").await;
    assert_eq!(states(&mut peer).await, empty);
    peer = Client::connect(&running.address, &stranger).await.unwrap();
    assert_eq!(states(&mut peer).await, empty);
}

use std::{path::Path, time::Duration};

use essorun_connection::{Page, Problem, login};
use essorun_core::{
    api::{Moment, Reply, Request},
    command::{Answer, Command, LockedCommand},
    devices::{DeviceList, Edit, Kind as MemberKind, Known},
    entry::{Kind as EntryKind, SealedEntry},
    envelope::SessionKey,
    id::Id,
    keys::DeviceKeys,
    members::{Change, ServerState},
    pairing::PairingCode,
    recovery::RecoveryKey,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

fn private_folder() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o700)).unwrap();
    folder
}

const TEXT: &str = "violet-otter-and-the-readable-test-words";

struct Person {
    keys: DeviceKeys,
    known: Known,
}

impl Person {
    fn new(kind: MemberKind) -> Self {
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind,
            name: essorun_core::name::Name::new(TEXT).unwrap(),
        };
        Self { keys, known }
    }

    async fn connect(&self, address: &ServerAddress) -> Client {
        Client::connect(address, &self.keys.signing).await.unwrap()
    }
}

async fn ask(peer: &mut Client, kind: Kind, body: impl Into<Vec<u8>>) -> Frame {
    peer.ask(Frame::new(kind, body.into())).await.unwrap()
}

async fn ok(peer: &mut Client, kind: Kind, body: impl Into<Vec<u8>>) -> Vec<u8> {
    let reply = ask(peer, kind, body).await;
    assert_eq!(reply.kind, Kind::Ok, "{kind:?}: {reply:?} {:?}", reply.body);
    reply.body
}

async fn problem(peer: &mut Client, kind: Kind, body: impl Into<Vec<u8>>, why: Problem) {
    assert_eq!(ask(peer, kind, body).await, Frame::problem(why), "{kind:?}");
}

async fn news(peer: &mut Client, kind: Kind) -> Frame {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let frame = peer.receive().await.unwrap();
            if frame.kind == kind {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}

async fn admin(folder: &Path, command: &str) -> BufReader<UnixStream> {
    let mut socket = BufReader::new(
        UnixStream::connect(folder.join("server.sock"))
            .await
            .unwrap(),
    );
    socket
        .get_mut()
        .write_all(format!("{command}\n").as_bytes())
        .await
        .unwrap();
    socket
}

async fn line(socket: &mut BufReader<UnixStream>) -> String {
    loop {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(3), socket.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        if !line
            .trim_end()
            .parse::<ServerAddress>()
            .is_ok_and(|address| address.keys().is_some())
        {
            return line;
        }
    }
}

use essorun_core::pairing::StartCode;

async fn approval(folder: &Path, command: &str) -> (BufReader<UnixStream>, StartCode) {
    let mut local = admin(folder, command).await;
    let code = read_start_code(&line(&mut local).await).expect("start code");
    let waiting = match command {
        "first-start" => "Waiting for a device.\n",
        "new-start" => {
            "Waiting for a device. If the server came back from a backup, run essorun setup --new-start on the computer with the latest list.\n"
        }
        _ => {
            "Waiting for a device. To open the server with the essorun tool, end this command and run new-start.\n"
        }
    };
    assert_eq!(line(&mut local).await, waiting);
    (local, code)
}

fn read_start_code(line: &str) -> Option<StartCode> {
    StartCode::from_text(line.trim().strip_prefix("Start code: ")?).ok()
}

async fn prove(peer: &mut Client, code: &StartCode) {
    let frame = peer.start_proof(code);
    assert_eq!(peer.ask(frame).await.unwrap(), Frame::empty(Kind::Ok));
}

async fn begin(peer: &mut Client, code: &StartCode) {
    prove(peer, code).await;
    ok(peer, Kind::Begin, []).await;
}

async fn exchange_offer(joining: &mut Client, device: &mut Client, slot: &[u8], offer: &[u8]) {
    let (sent, received) = tokio::join!(
        joining.offer_when_open(slot, offer),
        ask(device, Kind::TakeOffer, slot)
    );
    sent.unwrap();
    assert_eq!(received, Frame::new(Kind::Data, offer.into()));
}

struct Running {
    address: ServerAddress,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn start(folder: &Path) -> Self {
        let server = Server::bind(Config::for_tests(folder)).await.unwrap();
        Self {
            address: server.address().unwrap(),
            task: tokio::spawn(server.run()),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Members {
    owner: Person,
    words: RecoveryKey,
    saved: ServerState,
    list: DeviceList,
}

impl Members {
    async fn start(folder: &Path, server: &Running) -> Self {
        let owner = Person::new(MemberKind::Computer);
        let words = RecoveryKey::random();
        let first = DeviceList::start(&owner.known, &owner.keys.signing, &words).unwrap();
        let saved = ServerState::start(&first.to_bytes()).unwrap();
        let list = DeviceList::started(
            &first,
            None,
            &owner.keys,
            &saved.view(owner.keys.id().signer, 0),
        )
        .unwrap()
        .list;
        let (mut local, code) = approval(folder, "first-start").await;
        let mut client = owner.connect(&server.address).await;
        begin(&mut client, &code).await;
        let saved_words = RecoveryKey::from_secret_bytes(&words.to_secret_bytes());
        let proposal = tokio::spawn(async move {
            let check = login::WordCheck::new().unwrap();
            assert!(matches!(
                client
                    .start(&first, &saved_words, &check, ["wrong"; 3])
                    .await,
                Err(essorun_connection::Error::WrongWords)
            ));
            let text = saved_words.to_secret_words();
            let answers = check
                .positions()
                .map(|pos| text.split_ascii_whitespace().nth(pos - 1).unwrap());
            client.start(&first, &saved_words, &check, answers).await
        });
        let shown = line(&mut local).await;
        assert!(
            shown.contains("Computer")
                && shown.contains(&login::approval_words(saved.head().to_bytes())),
            "{shown}"
        );
        assert!(line(&mut local).await.starts_with("Type "));
        local.get_mut().write_all(b"yes\n").await.unwrap();
        assert!(line(&mut local).await.contains("Saved"));
        assert!(proposal.await.unwrap().is_err());
        Self {
            owner,
            words,
            saved,
            list,
        }
    }

    async fn change(&mut self, peer: &mut Client, change: &Change) {
        ok(peer, Kind::Change, change.to_bytes()).await;
        self.follow(change);
    }

    fn follow(&mut self, change: &Change) {
        self.saved.apply(&change.to_bytes()).unwrap();
        self.list = self
            .list
            .follow(
                &self.owner.keys,
                &self
                    .saved
                    .view(self.owner.keys.id().signer, self.list.number()),
                Some(change),
            )
            .unwrap()
            .list;
    }

    async fn add(&mut self, peer: &mut Client, person: &Person) {
        let change = self
            .list
            .change(&self.owner.keys.signing, Edit::Add(&person.known))
            .unwrap();
        self.change(peer, &change).await;
    }

    async fn ready(&self, person: &Person, address: &ServerAddress) -> Client {
        let mut peer = person.connect(address).await;
        let inventory = news(&mut peer, Kind::InventoryPage).await;
        assert_eq!(inventory.body, [0]);
        ok(
            &mut peer,
            Kind::Confirm,
            self.list.confirm(&person.known.id, &person.keys.signing),
        )
        .await;
        peer
    }
}

#[tokio::test]
async fn two_devices_two_machines_pair_relay_and_cut_off_a_removed_phone() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let phone = Person::new(MemberKind::Phone);
    let mac = Person::new(MemberKind::Machine);
    let vps = Person::new(MemberKind::Machine);
    let mut owner = members.owner.connect(&running.address).await;
    let mut new = phone.connect(&running.address).await;
    let code = PairingCode::random();
    let slot = code.slot();
    let offer = phone.known.offer(&code).unwrap();
    let slot_bytes = slot.as_str().as_bytes();
    exchange_offer(&mut new, &mut owner, slot_bytes, &offer).await;
    members.add(&mut owner, &phone).await;
    let welcome = essorun_core::pairing::Welcome::lock(&members.list, &code, &phone.known).unwrap();
    ok(
        &mut owner,
        Kind::PairWelcome,
        [slot_bytes, &welcome].concat(),
    )
    .await;
    let mut phone_peer = phone.connect(&running.address).await;
    assert_eq!(
        ask(&mut phone_peer, Kind::TakeWelcome, slot_bytes)
            .await
            .body,
        welcome
    );
    drop(phone_peer);
    let mut phone_peer = phone.connect(&running.address).await;
    assert_eq!(
        ask(&mut phone_peer, Kind::TakeWelcome, slot_bytes)
            .await
            .body,
        welcome
    );
    members.add(&mut owner, &mac).await;
    members.add(&mut owner, &vps).await;
    let mut mac_peer = members.ready(&mac, &running.address).await;
    let mut vps_peer = members.ready(&vps, &running.address).await;
    for (device, sender, machine, receiver) in [
        (&members.owner, &mut owner, &mac, &mut mac_peer),
        (&phone, &mut phone_peer, &vps, &mut vps_peer),
    ] {
        let request = Command {
            id: Id::random(),
            from: device.keys.id().signer,
            to: machine.known.id.clone(),
            sent: Moment::now(),
            lifetime_seconds: 600,
            request: Request::Status,
        };
        let locked = request
            .lock(&device.keys.signing, &members.list)
            .unwrap()
            .to_bytes();
        let route = ok(sender, Kind::Command, locked.clone()).await;
        let forwarded = news(receiver, Kind::ForwardCommand).await;
        assert_eq!(forwarded.body, [&route[..], &locked].concat());
        assert_eq!(
            LockedCommand::from_bytes(&locked).unwrap().machine(),
            &machine.known.id
        );
        let answer = Answer {
            command: request.id,
            reply: Reply::Done,
        };
        let locked = answer
            .lock(
                &machine.keys.signing,
                &members.list,
                device.keys.id().signer,
            )
            .unwrap()
            .to_bytes();
        ok(receiver, Kind::Answer, [&route[..], &locked].concat()).await;
        assert_eq!(
            news(sender, Kind::ForwardAnswer).await.body,
            [&route[..], &locked].concat()
        );
        problem(
            receiver,
            Kind::Answer,
            [&route[..], &locked].concat(),
            Problem::Missing,
        )
        .await;
    }
    let remove = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[phone.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &remove).await;
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while phone_peer.receive().await.is_ok() {}
    })
    .await;
    assert!(closed.is_ok());
    let mut removed = phone.connect(&running.address).await;
    assert_eq!(removed.role(), essorun_connection::Role::Removed);
    assert_eq!(
        ask(&mut removed, Kind::Links, 0u64.to_be_bytes())
            .await
            .kind,
        Kind::Data
    );
    problem(&mut removed, Kind::Entries, [], Problem::Forbidden).await;
}

#[tokio::test]
async fn stored_copy_is_ordered_durable_bounded_and_can_be_deleted() {
    let folder = private_folder();
    let mut running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let machine = Person::new(MemberKind::Machine);
    let mut owner = members.owner.connect(&running.address).await;
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    let place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
    ]
    .concat();
    let seal = |kind, number| {
        SealedEntry::lock(
            &key,
            kind,
            number,
            TEXT.as_bytes(),
            &members.list,
            &machine.keys.signing,
        )
        .unwrap()
        .to_bytes()
    };
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let two = seal(EntryKind::Entry, 2);
    problem(&mut writer, Kind::Entry, two.clone(), Problem::Gap).await;
    let one = seal(EntryKind::Entry, 1);
    let mut changed = one.clone();
    *changed.last_mut().unwrap() ^= 1;
    problem(&mut writer, Kind::Entry, changed, Problem::Invalid).await;
    ok(&mut writer, Kind::Entry, one.clone()).await;
    ok(&mut writer, Kind::Entry, one).await;
    ok(&mut writer, Kind::Entry, two).await;
    news(&mut owner, Kind::CopyChanged).await;
    let state = seal(EntryKind::Info, 5);
    ok(&mut writer, Kind::Entry, state.clone()).await;
    problem(
        &mut writer,
        Kind::Entry,
        seal(EntryKind::Info, 3),
        Problem::OlderState,
    )
    .await;
    assert_eq!(
        ask(&mut owner, Kind::SessionState, place.clone())
            .await
            .body,
        state
    );
    // The uploads above cover the checked, durable write path. Populate the long
    // history in one transaction so the pagination test does not time 10,000 fsyncs.
    running.task.abort();
    let _ = (&mut running.task).await;
    drop(running);
    drop(writer);
    drop(owner);
    {
        let mut db = crate::Db::open(folder.path()).unwrap();
        db.page_fixture(
            &machine.known.id,
            &session,
            key.envelope().key,
            3..=10_000,
            |number| seal(EntryKind::Entry, number),
        )
        .unwrap();
    }
    let running = Running::start(folder.path()).await;
    let mut owner = members.owner.connect(&running.address).await;
    let mut cursor = 0u64;
    loop {
        let reply = ask(
            &mut owner,
            Kind::Entries,
            [&place[..], &cursor.to_be_bytes()].concat(),
        )
        .await;
        assert_eq!(reply.kind, Kind::Data);
        assert!(reply.body.len() <= essorun_connection::limits::PAGE);
        let mut page = Page::read(&reply.body).unwrap();
        let mut count = 0;
        while let Some(row) = page.next_row().unwrap() {
            cursor += 1;
            count += 1;
            assert_eq!(SealedEntry::from_bytes(row).unwrap().number, cursor);
        }
        assert!(count <= essorun_connection::limits::PAGE_ROWS);
        if !page.more {
            break;
        }
        assert!(count > 0);
    }
    assert_eq!(cursor, 10_000);
    let mut reconnect = machine.connect(&running.address).await;
    let inventory = news(&mut reconnect, Kind::InventoryPage).await;
    assert!(
        inventory
            .body
            .windows(8)
            .any(|p| p == 10_000u64.to_be_bytes())
    );
    ok(&mut reconnect, Kind::Delete, session.as_str().as_bytes()).await;
    ok(&mut reconnect, Kind::Delete, session.as_str().as_bytes()).await;
    problem(
        &mut reconnect,
        Kind::Entry,
        seal(EntryKind::Entry, 1),
        Problem::Deleted,
    )
    .await;
    for name in ["server.db", "server.db-wal", "server.db-shm"] {
        // Read from a separate process to keep the running server's locks.
        let output = Process::new("cat")
            .arg(folder.path().join(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}");
        assert!(
            !output
                .stdout
                .windows(TEXT.len())
                .any(|part| part == TEXT.as_bytes())
        );
    }
}

#[tokio::test]
async fn roles_cannot_use_each_others_requests() {
    use essorun_connection::Role;

    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let removed = Person::new(MemberKind::Phone);
    let daemon = Person::new(MemberKind::Machine);
    let invited = Person::new(MemberKind::Computer);
    let stranger = Person::new(MemberKind::Computer);
    let mut owner = members.owner.connect(&running.address).await;
    members.add(&mut owner, &removed).await;
    members.add(&mut owner, &daemon).await;
    let remove = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[removed.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &remove).await;
    let mut words = Client::connect(&running.address, &members.words.signing())
        .await
        .unwrap();
    let (_local, code) = approval(folder.path(), "new-start").await;
    prove(&mut words, &code).await;
    let admission = members
        .saved
        .ask_to_be_let_in(&members.words, &invited.known.id, invited.keys.id().signer)
        .unwrap();
    ok(&mut words, Kind::LetIn, admission).await;
    let recover = ask(&mut words, Kind::WordsState, 0u64.to_be_bytes()).await;
    assert_eq!(recover.kind, Kind::Data);
    assert_eq!(
        ServerState::from_bytes(&recover.body[1..])
            .unwrap()
            .head()
            .name(),
        members.list.members().name()
    );
    let mut guest = invited.connect(&running.address).await;
    prove(&mut guest, &code).await;
    let list = ask(&mut guest, Kind::Links, 0u64.to_be_bytes()).await;
    assert_eq!(list.kind, Kind::Data);
    let mut machine = daemon.connect(&running.address).await;
    let another_id = Id::random();
    let place = [
        another_id.as_str().as_bytes(),
        Id::random().as_str().as_bytes(),
    ]
    .concat();
    problem(&mut machine, Kind::SessionState, place, Problem::Forbidden).await;
    let cases = [
        (
            owner,
            Role::Device,
            vec![
                Kind::WordsState,
                Kind::LetIn,
                Kind::Offer,
                Kind::Answer,
                Kind::Envelope,
                Kind::Entry,
                Kind::Delete,
            ],
        ),
        (
            machine,
            Role::Machine,
            vec![
                Kind::WordsState,
                Kind::LetIn,
                Kind::Change,
                Kind::Confirmations,
                Kind::Offer,
                Kind::TakeOffer,
                Kind::PairWelcome,
                Kind::Command,
                Kind::Forget,
            ],
        ),
        (
            words,
            Role::Unknown,
            vec![
                Kind::Links,
                Kind::Change,
                Kind::Confirm,
                Kind::Confirmations,
                Kind::Offer,
                Kind::TakeOffer,
                Kind::PairWelcome,
                Kind::TakeWelcome,
                Kind::Command,
                Kind::Answer,
                Kind::Envelope,
                Kind::Entry,
                Kind::Delete,
                Kind::Forget,
                Kind::Inventory,
                Kind::Envelopes,
                Kind::Entries,
                Kind::SessionState,
            ],
        ),
        (
            guest,
            Role::Unknown,
            vec![
                Kind::WordsState,
                Kind::LetIn,
                Kind::Change,
                Kind::Confirm,
                Kind::Offer,
                Kind::TakeOffer,
                Kind::PairWelcome,
                Kind::TakeWelcome,
                Kind::Command,
                Kind::Answer,
                Kind::Envelope,
                Kind::Entry,
                Kind::Delete,
                Kind::Forget,
            ],
        ),
        (
            removed.connect(&running.address).await,
            Role::Removed,
            vec![
                Kind::WordsState,
                Kind::LetIn,
                Kind::Change,
                Kind::Confirm,
                Kind::Confirmations,
                Kind::Offer,
                Kind::TakeOffer,
                Kind::PairWelcome,
                Kind::TakeWelcome,
                Kind::Command,
                Kind::Answer,
                Kind::Envelope,
                Kind::Entry,
                Kind::Delete,
                Kind::Forget,
                Kind::Inventory,
                Kind::Envelopes,
                Kind::Entries,
                Kind::SessionState,
            ],
        ),
        (
            stranger.connect(&running.address).await,
            Role::Unknown,
            vec![
                Kind::Links,
                Kind::WordsState,
                Kind::LetIn,
                Kind::Change,
                Kind::Confirm,
                Kind::Confirmations,
                Kind::TakeOffer,
                Kind::PairWelcome,
                Kind::Command,
                Kind::Answer,
                Kind::Envelope,
                Kind::Entry,
                Kind::Delete,
                Kind::Forget,
                Kind::Inventory,
                Kind::Envelopes,
                Kind::Entries,
                Kind::SessionState,
            ],
        ),
    ];
    for (mut peer, role, mut denied) in cases {
        assert_eq!(peer.role(), role);
        denied.extend([
            Kind::Begin,
            Kind::Start,
            Kind::CatchUp,
            Kind::RestoreChange,
            Kind::Data,
            Kind::ForwardCommand,
        ]);
        for kind in denied {
            problem(&mut peer, kind, [], Problem::Forbidden).await;
        }
    }
}

#[tokio::test]
async fn restore_stages_the_newest_list_while_every_copy_stays_closed() {
    use essorun_connection::put_part;

    let original = private_folder();
    let restored = private_folder();
    let running = Running::start(original.path()).await;
    let mut members = Members::start(original.path(), &running).await;
    let phone = Person::new(MemberKind::Phone);
    let mut owner = members.owner.connect(&running.address).await;
    members.add(&mut owner, &phone).await;
    let backed_up = members.list.number();
    let db = rusqlite::Connection::open(original.path().join("server.db")).unwrap();
    db.execute(
        "VACUUM INTO ?1",
        [restored.path().join("server.db").to_str().unwrap()],
    )
    .unwrap();
    let remove = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[phone.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &remove).await;
    let second = Person::new(MemberKind::Computer);
    members.add(&mut owner, &second).await;
    let code = PairingCode::random();
    let welcome =
        essorun_core::pairing::Welcome::lock(&members.list, &code, &second.known).unwrap();
    let second_list = essorun_core::pairing::Welcome::open(&code, &second.known, &welcome)
        .unwrap()
        .user_agreed()
        .join(
            &second.keys,
            &members.saved.view(second.keys.id().signer, 0),
            None,
        )
        .unwrap()
        .list;
    let mut staged = Vec::new();
    for link in members.list.links(backed_up) {
        put_part(&mut staged, link);
    }
    let server = Server::bind(Config::for_tests(restored.path()).restoring())
        .await
        .unwrap();
    let backup = Running {
        address: server.address().unwrap(),
        task: tokio::spawn(server.run()),
    };
    let mut open_phone = phone.connect(&backup.address).await;
    problem(&mut open_phone, Kind::Entries, [], Problem::Closed).await;
    let (mut local, code) = approval(restored.path(), "restore").await;
    assert!(
        tokio::time::timeout(Duration::from_secs(2), async {
            while open_phone.receive().await.is_ok() {}
        })
        .await
        .is_ok()
    );
    let mut removed = phone.connect(&backup.address).await;
    problem(&mut removed, Kind::Entries, [], Problem::Closed).await;
    let mut new_owner = second.connect(&backup.address).await;
    assert_eq!(new_owner.role(), essorun_connection::Role::Unknown);
    begin(&mut new_owner, &code).await;
    let mut another = members.owner.connect(&backup.address).await;
    begin(&mut another, &code).await;
    ok(&mut another, Kind::CatchUp, staged.clone()).await;
    ok(&mut new_owner, Kind::CatchUp, staged).await;
    problem(
        &mut removed,
        Kind::Links,
        0u64.to_be_bytes(),
        Problem::Closed,
    )
    .await;
    let refresh = second_list
        .change(&second.keys.signing, Edit::Refresh)
        .unwrap();
    let candidate = refresh.link().to_bytes().to_vec();
    let proposed = tokio::spawn(async move {
        new_owner
            .ask(Frame::new(Kind::RestoreChange, refresh.to_bytes()))
            .await
    });
    let text = line(&mut local).await;
    assert!(text.contains(&login::approval_words(&candidate)), "{text}");
    while !line(&mut local).await.starts_with("Type ") {}
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(proposed.await.unwrap().is_err());
    let mut removed = phone.connect(&backup.address).await;
    assert_eq!(removed.role(), essorun_connection::Role::Removed);
    problem(&mut removed, Kind::Inventory, [], Problem::Forbidden).await;
    assert_eq!(
        second.connect(&backup.address).await.role(),
        essorun_connection::Role::Device
    );
}

#[tokio::test]
async fn a_slow_machine_does_not_hold_up_other_clients_and_is_fenced_on_removal() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let slow = Person::new(MemberKind::Machine);
    let fast = Person::new(MemberKind::Machine);
    members.add(&mut owner, &slow).await;
    members.add(&mut owner, &fast).await;
    let mut slow_reader = members.ready(&slow, &running.address).await;
    let mut fast_reader = members.ready(&fast, &running.address).await;
    let request = |machine: &Person, text: String| {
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
    };
    let large = request(&slow, "x".repeat(9 * 1024 * 1024));
    let fast = request(&fast, TEXT.into());
    tokio::time::timeout(Duration::from_secs(8), async {
        // Two of them fit the share of one sender. The third did not run.
        ok(&mut owner, Kind::Command, large.clone()).await;
        ok(&mut owner, Kind::Command, large.clone()).await;
        problem(&mut owner, Kind::Command, large.clone(), Problem::Busy).await;
        assert_eq!(
            &news(&mut slow_reader, Kind::ForwardCommand).await.body[16..],
            large
        );
        let token = ok(&mut owner, Kind::Command, fast.clone()).await;
        assert_eq!(
            news(&mut fast_reader, Kind::ForwardCommand).await.body,
            [&token, &fast[..]].concat()
        );
    })
    .await
    .unwrap();

    // Keep the new machine socket's receive window below the queued command
    // size so that revocation happens with a frame still in progress.
    let tcp = tokio::net::TcpSocket::new_v4().unwrap();
    tcp.set_recv_buffer_size(16 * 1024).unwrap();
    let stream = tcp
        .connect(running.address.socket().unwrap())
        .await
        .unwrap();
    let mut slow_reader = Client::authenticate(stream, &running.address, &slow.keys.signing)
        .await
        .unwrap();
    news(&mut slow_reader, Kind::InventoryPage).await;
    ok(
        &mut slow_reader,
        Kind::Confirm,
        members.list.confirm(&slow.known.id, &slow.keys.signing),
    )
    .await;
    ok(&mut owner, Kind::Command, large).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let removal = members
        .list
        .change(
            &members.owner.keys.signing,
            Edit::Remove {
                signers: &[slow.keys.id().signer],
                words: None,
            },
        )
        .unwrap();
    members.change(&mut owner, &removal).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Ok(frame) = slow_reader.receive().await {
            assert_ne!(frame.kind, Kind::ForwardCommand);
        }
    })
    .await
    .unwrap();
}

use std::{
    fs,
    io::Write,
    net::SocketAddr,
    process::{Child, Command as Process, Stdio},
};

struct ChildServer(Child, ServerAddress);

impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn wait_for_file(path: &Path) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Ok(bytes) = fs::read(path)
                && !bytes.is_empty()
            {
                return bytes;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

impl ChildServer {
    async fn start(folder: &Path, cut: &str) -> Self {
        Self::start_with_restore(folder, cut, false).await
    }

    async fn start_with_restore(folder: &Path, cut: &str, restore: bool) -> Self {
        match fs::remove_file(folder.join("address")) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not clear the test address: {error}"),
        }
        let log = fs::File::create(folder.join("fixture.log")).unwrap();
        let child = Process::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::server_in_child",
                "--ignored",
                "--nocapture",
            ])
            .env("ESSORUN_FIXTURE_FOLDER", folder)
            .env("ESSORUN_FIXTURE_CUT", cut)
            .env(
                "ESSORUN_FIXTURE_RESTORE",
                if restore { "yes" } else { "no" },
            )
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let mut this = Self(child, SocketAddr::from(([127, 0, 0, 1], 0)).into());
        let called = wait_for_file(&folder.join("address")).await;
        this.1 = std::str::from_utf8(&called).unwrap().parse().unwrap();
        this
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "takes a separate server process and holds 64 idle connections for measurement"]
async fn measure_locked_connection() {
    use tokio::{
        io::AsyncReadExt,
        net::TcpStream,
        time::{Instant, sleep, timeout},
    };

    fn pss(pid: u32) -> u64 {
        let report = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
        report
            .lines()
            .find_map(|line| {
                line.strip_prefix("Pss:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap()
    }

    let folder = private_folder();
    let owner = Person::new(MemberKind::Computer);
    let other = Person::new(MemberKind::Computer);
    let first =
        DeviceList::start(&owner.known, &owner.keys.signing, &RecoveryKey::random()).unwrap();
    let mut saved = ServerState::start(&first.to_bytes()).unwrap();
    let list = DeviceList::started(
        &first,
        None,
        &owner.keys,
        &saved.view(owner.keys.id().signer, 0),
    )
    .unwrap()
    .list;
    let add = list
        .change(&owner.keys.signing, Edit::Add(&other.known))
        .unwrap();
    saved.apply(&add.to_bytes()).unwrap();
    {
        let mut db = crate::Db::open(folder.path()).unwrap();
        db.save_members(&saved, true, true).unwrap();
    }
    let server = ChildServer::start(folder.path(), "measure-locked").await;
    let base = pss(server.0.id());
    let login = Instant::now();
    let mut peers = vec![owner.connect(&server.1).await];
    let client = login.elapsed();
    for key in std::iter::repeat_n(&owner.keys.signing, 31)
        .chain(std::iter::repeat_n(&other.keys.signing, 32))
    {
        sleep(Duration::from_millis(70)).await;
        peers.push(Client::connect_retry(&server.1, key, 4).await.unwrap());
    }
    assert_eq!(peers.len(), 64);
    assert!(
        peers
            .iter()
            .all(|peer| peer.role() == essorun_connection::Role::Device)
    );
    sleep(Duration::from_millis(100)).await;
    let idle = pss(server.0.id());
    let target = server.1.socket().unwrap();
    let mut refused = Duration::ZERO;
    for _ in 0..200 {
        // Stay below the address rate limit so each request reaches the
        // first-message reader. Keep the wait out of the measured time.
        sleep(Duration::from_millis(65)).await;
        let start = Instant::now();
        let mut stream = TcpStream::connect(target).await.unwrap();
        stream.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
        let reply = timeout(Duration::from_secs(2), stream.read_u8())
            .await
            .unwrap();
        assert!(reply.is_err());
        refused += start.elapsed();
    }
    let refused = refused / 200;
    let logs = fs::read_to_string(folder.path().join("fixture.log")).unwrap();
    let first = logs
        .lines()
        .find(|line| line.starts_with("TLS server login:"))
        .unwrap();
    println!("{first}; TLS client login: {} µs", client.as_micros());
    println!("Server PSS: {base} KiB without clients, {idle} KiB with 64 idle clients");
    println!(
        "Mean refused HTTP first message: {} µs (200 loopback connections)",
        refused.as_micros()
    );
}

#[tokio::test]
#[ignore = "started as a separate server process by the tests below"]
async fn server_in_child() {
    let folder = std::env::var_os("ESSORUN_FIXTURE_FOLDER").unwrap();
    let folder = Path::new(&folder);
    let config = Config::for_tests(folder);
    let config = if std::env::var("ESSORUN_FIXTURE_RESTORE").as_deref() == Ok("yes") {
        config.restoring()
    } else {
        config
    };
    let server = Server::bind(config).await.unwrap();
    let address = server.address().unwrap().to_secret_text();
    fs::write(folder.join("address.tmp"), address.as_bytes()).unwrap();
    fs::rename(folder.join("address.tmp"), folder.join("address")).unwrap();
    server.run().await.unwrap();
}

fn snapshot(old: &Path, new: &Path) {
    let from = rusqlite::Connection::open(old.join("server.db")).unwrap();
    from.execute("VACUUM INTO ?1", [new.join("server.db").to_str().unwrap()])
        .unwrap();
}

#[tokio::test]
async fn fresh_keys_are_announced_only_if_the_server_already_has_devices() {
    let empty = private_folder();
    let _empty = ChildServer::start(empty.path(), "").await;
    let log = |folder: &Path| fs::read_to_string(folder.join("fixture.log")).unwrap();
    assert!(!log(empty.path()).contains("devices need the new server line"));

    let mut setup = repairs::setup().await;
    setup.running.task.abort();
    let _ = (&mut setup.running.task).await;
    let restored = private_folder();
    snapshot(setup.folder.path(), restored.path());
    let child = ChildServer::start(restored.path(), "").await;
    assert!(!child.1.same_server(&setup.running.address));
    let logs = log(restored.path());
    assert_eq!(
        logs.lines()
            .filter(|line| line.contains("server-key.db")
                && line.contains("devices need the new server line"))
            .count(),
        1,
        "{logs}"
    );
}

#[tokio::test]
async fn an_open_sqlite_writer_is_named_when_key_replacement_is_refused() {
    let area = private_folder();
    let child = ChildServer::start(area.path(), "").await;
    // The local command runs in the server process, while this SQLite
    // connection holds the write lock in the test process.
    let blocker = rusqlite::Connection::open(area.path().join("server.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut local = admin(area.path(), "new-server-key").await;
    assert!(line(&mut local).await.contains("Every device and machine"));
    assert!(line(&mut local).await.starts_with("Type yes"));
    local.get_mut().write_all(b"yes\n").await.unwrap();
    let response = line(&mut local).await;
    assert!(
        response.contains("sqlite3") && response.contains("server.db"),
        "{response}"
    );
    blocker.execute_batch("ROLLBACK").unwrap();
    assert!(
        Client::connect(child.1.clone(), &SigningKey::random())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn key_replacement_ends_an_unfinished_transfer_and_pairing() {
    use repairs::{raw, sealed, setup, with_machine};
    use tokio::time::timeout;

    let mut setup = setup().await;
    let (machine, writer, session, key) = with_machine(&mut setup).await;
    drop(writer);
    let stream = tokio::net::TcpStream::connect(setup.running.address.socket().unwrap())
        .await
        .unwrap();
    let mut partial = raw(stream, &setup.running.address, &machine.keys.signing).await;
    let entry = sealed(&setup.members, &machine, &key, 1, TEXT.as_bytes());
    let header = u32::try_from(entry.len() + 1).unwrap().to_be_bytes();
    partial.send.write_all(&header).await.unwrap();
    partial.send.write_all(&[Kind::Entry as u8]).await.unwrap();
    partial
        .send
        .write_all(&entry[..entry.len() / 2])
        .await
        .unwrap();
    partial.send.flush().await.unwrap();

    let applicant = Person::new(MemberKind::Computer);
    let code = PairingCode::random();
    let slot = code.slot();
    let slot = slot.as_str().as_bytes();
    let offer = applicant.known.offer(&code).unwrap();
    let mut joining = applicant.connect(&setup.running.address).await;
    exchange_offer(&mut joining, &mut setup.owner, slot, &offer).await;

    let mut local = admin(setup.folder.path(), "new-server-key").await;
    assert!(line(&mut local).await.contains("Every device and machine"));
    assert!(line(&mut local).await.starts_with("Type yes"));
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.starts_with("Saved."));
    let mut new_line = String::new();
    timeout(Duration::from_secs(3), local.read_line(&mut new_line))
        .await
        .unwrap()
        .unwrap();
    let new_line = new_line.trim_end().parse::<ServerAddress>().unwrap();
    timeout(Duration::from_secs(3), async {
        while partial
            .read
            .read(essorun_connection::State::Member)
            .await
            .is_ok()
        {}
    })
    .await
    .unwrap();
    assert!(
        timeout(Duration::from_secs(3), joining.receive())
            .await
            .unwrap()
            .is_err()
    );

    let mut owner = setup.members.owner.connect(&new_line).await;
    problem(&mut owner, Kind::TakeOffer, slot, Problem::Missing).await;
    let place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
        &0_u64.to_be_bytes(),
    ]
    .concat();
    let before = ask(&mut owner, Kind::Entries, place.clone()).await;
    assert!(
        Page::read(&before.body)
            .unwrap()
            .next_row()
            .unwrap()
            .is_none()
    );
    let mut writer = machine.connect(&new_line).await;
    ok(
        &mut writer,
        Kind::Confirm,
        setup
            .members
            .list
            .confirm(&machine.known.id, &machine.keys.signing),
    )
    .await;
    ok(&mut writer, Kind::Entry, entry.clone()).await;
    let reply = ask(&mut owner, Kind::Entries, place).await;
    let mut page = Page::read(&reply.body).unwrap();
    assert_eq!(page.next_row().unwrap(), Some(entry.as_slice()));
    assert!(page.next_row().unwrap().is_none());
}

#[tokio::test]
async fn killing_key_replacement_keeps_the_marker_and_both_keys_at_one_commit_point() {
    for (cut, committed) in [
        ("server-key/before-commit", false),
        ("server-key/after-commit", true),
    ] {
        let area = private_folder();
        let original = Server::bind(Config::for_tests(area.path())).await.unwrap();
        let old = original.address().unwrap();
        drop(original);
        let child = ChildServer::start(area.path(), cut).await;
        let mut local = admin(area.path(), "new-server-key").await;
        assert!(line(&mut local).await.contains("Every device and machine"));
        assert!(line(&mut local).await.starts_with("Type yes"));
        local.get_mut().write_all(b"yes\n").await.unwrap();
        assert_eq!(
            wait_for_file(&area.path().join("cut")).await,
            cut.as_bytes()
        );
        drop(child);
        let restarted = Running::start(area.path()).await;
        let (old_pin, old_door) = old.require_keys().unwrap();
        let (new_pin, new_door) = restarted.address.require_keys().unwrap();
        assert_eq!(old_pin != new_pin, committed);
        assert_eq!(old_door != new_door, committed);
    }
}

#[tokio::test]
async fn killed_changes_and_entries_have_one_durable_commit_point() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let entry = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        1,
        TEXT.as_bytes(),
        &members.list,
        &machine.keys.signing,
    )
    .unwrap()
    .to_bytes();
    let change = members
        .list
        .change(&members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    for (operation, person, kind, body) in [
        ("members", &members.owner, Kind::Change, change.to_bytes()),
        ("entry", &machine, Kind::Entry, entry.clone()),
    ] {
        for step in ["before-write", "before-commit", "after-commit"] {
            let committed = step == "after-commit";
            let area = private_folder();
            snapshot(folder.path(), area.path());
            let cut = format!("{operation}/{step}");
            let child = ChildServer::start(area.path(), &cut).await;
            let mut socket = person.connect(&child.1).await;
            let frame = Frame::new(kind, body.clone());
            let waiting = tokio::spawn(async move { socket.ask(frame).await });
            assert_eq!(
                wait_for_file(&area.path().join("cut")).await,
                cut.as_bytes()
            );
            drop(child);
            assert!(waiting.await.unwrap().is_err());
            let reopened = Running::start(area.path()).await;
            let mut reader = members.owner.connect(&reopened.address).await;
            let head = news(&mut reader, Kind::MembersChanged).await;
            let expected = if operation == "members" && committed {
                change.link()
            } else {
                members.list.members()
            };
            assert_eq!(&head.body[8..], expected.name().to_bytes().as_slice());
            let place = [
                machine.known.id.as_str().as_bytes(),
                session.as_str().as_bytes(),
                &0u64.to_be_bytes(),
            ]
            .concat();
            let entries = ask(&mut reader, Kind::Entries, place).await;
            let mut page = Page::read(&entries.body).unwrap();
            assert_eq!(
                page.next_row().unwrap(),
                (operation == "entry" && committed).then_some(entry.as_slice())
            );
            assert!(page.next_row().unwrap().is_none());
        }
    }
}

#[test]
fn a_really_full_disk() {
    let outcome = Process::new("bwrap")
        .env("ESSORUN_FULL_DISK_FIXTURE", "1")
        .args([
            "--dev-bind",
            "/",
            "/",
            "--size",
            "100000000",
            "--tmpfs",
            "/tmp",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::full_disk_in_child",
            "--ignored",
            "--nocapture",
        ])
        .output();
    let Ok(outcome) = outcome else {
        eprintln!("NOT TESTED HERE: bubblewrap could not start.");
        return;
    };
    let text = String::from_utf8_lossy(&outcome.stderr);
    if text.contains("bwrap:")
        && !String::from_utf8_lossy(&outcome.stdout).contains("running 1 test")
    {
        eprintln!("NOT TESTED HERE: {text}");
        return;
    }
    assert!(
        outcome.status.success(),
        "{}\n{text}",
        String::from_utf8_lossy(&outcome.stdout)
    );
}

#[tokio::test]
#[ignore = "runs only on the private small tmpfs"]
async fn full_disk_in_child() {
    use nix::sys::statvfs::statvfs;
    use std::os::unix::fs::PermissionsExt;

    assert_eq!(
        std::env::var("ESSORUN_FULL_DISK_FIXTURE").as_deref(),
        Ok("1")
    );
    let disk = statvfs("/tmp").unwrap();
    let block = disk.fragment_size();
    // A Mac counts blocks with a smaller type.
    #[allow(clippy::useless_conversion)]
    let blocks = u64::from(disk.blocks());
    assert_eq!(blocks, 100_000_000u64.div_ceil(block));
    let folder = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .unwrap();
    let mut running = Running::start(folder.path()).await;
    let mut members = Members::start(folder.path(), &running).await;
    let daemon = Person::new(MemberKind::Machine);
    let mut owner = members.owner.connect(&running.address).await;
    members.add(&mut owner, &daemon).await;
    let mut writer = members.ready(&daemon, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &daemon.keys.signing).unwrap();
    let entry = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        1,
        TEXT.as_bytes(),
        &members.list,
        &daemon.keys.signing,
    )
    .unwrap()
    .to_bytes();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let big = Id::random();
    let big_key = SessionKey::new(&members.list, &big, &daemon.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, big_key.envelope().to_bytes()).await;
    // Seed a 42 MiB copy in one transaction. Other tests exercise individual
    // uploads. This fixture measures deleting large blobs and reusing pages.
    running.task.abort();
    let _ = (&mut running.task).await;
    drop(running);
    drop((owner, writer));
    {
        let bytes = SealedEntry::lock(
            &big_key,
            EntryKind::Entry,
            1,
            &vec![7; 3 * 1024 * 1024],
            &members.list,
            &daemon.keys.signing,
        )
        .unwrap()
        .to_bytes();
        let mut db = crate::Db::open(folder.path()).unwrap();
        db.page_fixture(
            &daemon.known.id,
            &big,
            big_key.envelope().key,
            1..=14,
            |_| bytes.clone(),
        )
        .unwrap();
    }
    let running = Running::start(folder.path()).await;
    let mut owner = members.owner.connect(&running.address).await;
    let mut writer = daemon.connect(&running.address).await;
    let filler = folder.path().join("fill");
    let mut file = fs::File::create(&filler).unwrap();
    for size in [64 * 1024, 4096, 512, 1] {
        let data = vec![1; size];
        while file.write_all(&data).is_ok() {}
    }
    assert_eq!(statvfs("/tmp").unwrap().blocks_available(), 0);
    problem(&mut writer, Kind::Entry, entry.clone(), Problem::DiskFull).await;
    let refresh = members
        .list
        .change(&members.owner.keys.signing, Edit::Refresh)
        .unwrap();
    members.change(&mut owner, &refresh).await;
    file.set_len(file.metadata().unwrap().len() - 3 * 1024 * 1024)
        .unwrap();
    ok(&mut writer, Kind::Delete, big.as_str().as_bytes()).await;
    let free = statvfs("/tmp").unwrap();
    #[allow(clippy::useless_conversion)]
    let free = u64::from(free.blocks_available()) * free.fragment_size();
    assert!(free < crate::limits::disk_floor(blocks * block));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let answer = ask(&mut writer, Kind::Entry, entry.clone()).await;
            if answer.kind == Kind::Ok {
                break;
            }
            assert_eq!(answer, Frame::problem(Problem::DiskFull));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("background deletion must return enough pages to accept another entry");
    ok(&mut writer, Kind::Delete, session.as_str().as_bytes()).await;
    fs::remove_file(filler).unwrap();
}

#[tokio::test]
async fn readable_content_is_absent_from_wire_database_side_files_and_log() {
    use essorun_connection::State;
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite},
        net::{TcpListener, TcpStream},
    };

    type Capture = std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>;

    async fn transfer(
        mut read: impl AsyncRead + Unpin,
        mut write: impl AsyncWrite + Unpin,
        capture: Capture,
    ) {
        let lane = {
            let mut capture = capture.lock().unwrap();
            let lane = capture.len();
            capture.push(Vec::new());
            lane
        };
        let mut bytes = [0; 4096];
        while let Ok(size) = read.read(&mut bytes).await {
            if size == 0 {
                break;
            }
            capture.lock().unwrap()[lane].extend_from_slice(&bytes[..size]);
            if write.write_all(&bytes[..size]).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    }

    let original = private_folder();
    let running = Running::start(original.path()).await;
    let mut list = Members::start(original.path(), &running).await;
    let mut owner = list.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    list.add(&mut owner, &machine).await;
    let folder = private_folder();
    snapshot(original.path(), folder.path());
    let child = ChildServer::start(folder.path(), "").await;
    let address = &child.1;
    let backend = address.socket().unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_address = proxy.local_addr().unwrap();
    let (pin, door) = address.require_keys().unwrap();
    let forwarded = ServerAddress::from(proxy_address).with_keys(*pin, door.clone());
    let capture = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = capture.clone();
    let proxy = tokio::spawn(async move {
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            let (incoming, _) = proxy.accept().await.unwrap();
            let outgoing = TcpStream::connect(backend).await.unwrap();
            let (from_client, to_client) = incoming.into_split();
            let (from_server, to_server) = outgoing.into_split();
            tasks.spawn(transfer(from_client, to_server, record.clone()));
            tasks.spawn(transfer(from_server, to_client, record.clone()));
        }
    });
    let connect = async |key: &SigningKey| Client::connect(&forwarded, key).await.unwrap();
    let mut owner = connect(&list.owner.keys.signing).await;
    let stranger = Person::new(MemberKind::Phone);
    let code = PairingCode::random();
    let offer = stranger.known.offer(&code).unwrap();
    let slot = code.slot();
    let mut stranger_peer = connect(&stranger.keys.signing).await;
    exchange_offer(
        &mut stranger_peer,
        &mut owner,
        slot.as_str().as_bytes(),
        &offer,
    )
    .await;
    let mut machine_peer = connect(&machine.keys.signing).await;
    ok(
        &mut machine_peer,
        Kind::Confirm,
        list.list.confirm(&machine.known.id, &machine.keys.signing),
    )
    .await;
    let session = Id::random();
    let key = SessionKey::new(&list.list, &session, &machine.keys.signing).unwrap();
    ok(&mut machine_peer, Kind::Envelope, key.envelope().to_bytes()).await;
    let entry = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        1,
        TEXT.as_bytes(),
        &list.list,
        &machine.keys.signing,
    )
    .unwrap()
    .to_bytes();
    ok(&mut machine_peer, Kind::Entry, entry.clone()).await;
    let request = Command {
        id: Id::random(),
        from: list.owner.keys.id().signer,
        to: machine.known.id.clone(),
        sent: Moment::now(),
        lifetime_seconds: 600,
        request: Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: session.clone(),
            text: TEXT.into(),
        },
    };
    let command = request
        .lock(&list.owner.keys.signing, &list.list)
        .unwrap()
        .to_bytes();
    let mut seen = essorun_core::command::SeenInMemory::default();
    for repeated in [false, true] {
        let token = ok(&mut owner, Kind::Command, command.clone()).await;
        let forwarded = news(&mut machine_peer, Kind::ForwardCommand).await;
        let opened = LockedCommand::from_bytes(&forwarded.body[16..])
            .unwrap()
            .open(
                &machine.keys,
                &machine.known.id,
                &list.list,
                Moment::now(),
                &mut seen,
            );
        if repeated {
            assert!(matches!(opened, Err(essorun_core::Refused::Repeated(_))));
        } else {
            assert_eq!(opened.unwrap().request, request.request);
        }
        let answer = Answer {
            command: request.id.clone(),
            reply: Reply::Problem(essorun_core::api::Problem::NotFound {
                what: TEXT.into(),
                name: TEXT.into(),
            }),
        };
        let locked = answer
            .lock(
                &machine.keys.signing,
                &list.list,
                list.owner.keys.id().signer,
            )
            .unwrap()
            .to_bytes();
        if !repeated {
            // The device is still listening when the machine reconnects.
            drop(machine_peer);
            machine_peer = connect(&machine.keys.signing).await;
            ok(
                &mut machine_peer,
                Kind::Confirm,
                list.list.confirm(&machine.known.id, &machine.keys.signing),
            )
            .await;
        }
        ok(
            &mut machine_peer,
            Kind::Answer,
            [&token, &locked[..]].concat(),
        )
        .await;
        let forwarded = news(&mut owner, Kind::ForwardAnswer).await;
        let opened = essorun_core::command::LockedAnswer::from_bytes(&forwarded.body[16..])
            .open(
                &list.owner.keys.lock,
                &list.list,
                &machine.known.id,
                &request.id,
            )
            .unwrap();
        assert_eq!(opened.reply, answer.reply);
    }

    // A real TCP writer ends in the middle of a frame, after proving its role.
    let stream = TcpStream::connect(proxy_address).await.unwrap();
    let repairs::Raw { mut read, mut send } =
        repairs::raw(stream, &forwarded, &machine.keys.signing).await;
    let cut = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        2,
        TEXT.as_bytes(),
        &list.list,
        &machine.keys.signing,
    )
    .unwrap()
    .to_bytes();
    send.write_u32((cut.len() + 1) as u32).await.unwrap();
    send.write_u8(Kind::Entry as u8).await.unwrap();
    send.write_all(&cut[..cut.len() / 2]).await.unwrap();
    send.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while read.read(State::Member).await.is_ok() {}
    })
    .await
    .unwrap();
    let place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
        &0u64.to_be_bytes(),
    ]
    .concat();
    let response = ask(&mut owner, Kind::Entries, place).await;
    let mut page = Page::read(&response.body).unwrap();
    assert_eq!(page.next_row().unwrap(), Some(entry.as_slice()));
    assert!(page.next_row().unwrap().is_none());

    {
        let wire = capture.lock().unwrap();
        assert!(
            wire.iter()
                .all(|lane| !lane.windows(entry.len()).any(|bytes| bytes == entry))
        );
        assert!(wire.iter().all(|lane| {
            !lane
                .windows(TEXT.len())
                .any(|bytes| bytes == TEXT.as_bytes())
        }));
    }
    for name in ["server.db", "server.db-wal", "server.db-shm", "fixture.log"] {
        let bytes = fs::read(folder.path().join(name)).unwrap();
        assert!(
            !bytes
                .windows(TEXT.len())
                .any(|found| found == TEXT.as_bytes()),
            "{name}"
        );
        if name == "fixture.log" {
            let log = std::str::from_utf8(&bytes).unwrap();
            assert!(log.contains("Peer connected"));
            assert!(!log.contains(session.as_str()) && !log.contains(&address.to_string()));
        }
    }
    proxy.abort();
    let _ = proxy.await;
}

#[tokio::test]
async fn a_new_start_keeps_old_copies_and_their_machine_identity() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut list = Members::start(folder.path(), &running).await;
    let mut owner = list.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    list.add(&mut owner, &machine).await;
    let mut writer = list.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&list.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    let entry = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        1,
        TEXT.as_bytes(),
        &list.list,
        &machine.keys.signing,
    )
    .unwrap()
    .to_bytes();
    ok(&mut writer, Kind::Entry, entry.clone()).await;
    let mut status = admin(folder.path(), "status").await;
    assert!(line(&mut status).await.starts_with("Ready."));
    let mut first = admin(folder.path(), "first-start").await;
    assert!(line(&mut first).await.contains("empty server"));
    let (mut local, code) = approval(folder.path(), "new-start").await;
    let new_owner = Person::new(MemberKind::Computer);
    let new_words = RecoveryKey::random();
    let first = DeviceList::start(&new_owner.known, &new_owner.keys.signing, &new_words).unwrap();
    let saved = ServerState::start(&first.to_bytes()).unwrap();
    let new_list = DeviceList::started(
        &first,
        None,
        &new_owner.keys,
        &saved.view(new_owner.keys.id().signer, 0),
    )
    .unwrap()
    .list;
    let mut proposer = new_owner.connect(&running.address).await;
    begin(&mut proposer, &code).await;
    let proposed = tokio::spawn(async move {
        proposer
            .ask(Frame::new(Kind::Start, first.to_bytes()))
            .await
    });
    assert!(line(&mut local).await.contains("Computer"));
    assert!(line(&mut local).await.starts_with("Type "));
    local.get_mut().write_all(b"yes\n").await.unwrap();
    assert!(line(&mut local).await.contains("Saved"));
    assert!(proposed.await.unwrap().is_err());
    let mut owner = new_owner.connect(&running.address).await;
    let mut other = Person::new(MemberKind::Machine);
    other.known.id = machine.known.id.clone();
    let collision = new_list
        .change(&new_owner.keys.signing, Edit::Add(&other.known))
        .unwrap();
    problem(
        &mut owner,
        Kind::Change,
        collision.to_bytes(),
        Problem::Invalid,
    )
    .await;
    let mut place = [
        machine.known.id.as_str().as_bytes(),
        session.as_str().as_bytes(),
    ]
    .concat();
    place.extend_from_slice(&0u64.to_be_bytes());
    let response = ask(&mut owner, Kind::Entries, place).await;
    assert_eq!(
        Page::read(&response.body).unwrap().next_row().unwrap(),
        Some(entry.as_slice())
    );
}

#[tokio::test]
async fn only_the_words_can_recover_a_backup_during_new_start() {
    recover_during_new_start(true).await;
}

#[tokio::test]
async fn only_the_words_can_reopen_a_server_closed_by_mistake() {
    recover_during_new_start(false).await;
}

async fn words_state(peer: &mut Client) -> ServerState {
    let mut bytes = Vec::new();
    loop {
        let frame = ask(peer, Kind::WordsState, (bytes.len() as u64).to_be_bytes()).await;
        assert_eq!(frame.kind, Kind::Data, "{frame:?}");
        let (more, page) = frame.body.split_first().unwrap();
        bytes.extend(page);
        if *more == 0 {
            return ServerState::from_bytes(&bytes).unwrap();
        }
    }
}

async fn recover_during_new_start(from_backup: bool) {
    use essorun_connection::Role;
    use essorun_core::envelope::{SessionEnvelope, SessionKeys};

    let live = private_folder();
    let backup = private_folder();
    let mut running = Running::start(live.path()).await;
    let mut members = Members::start(live.path(), &running).await;
    let mut owner = members.owner.connect(&running.address).await;
    let machine = Person::new(MemberKind::Machine);
    members.add(&mut owner, &machine).await;
    let mut writer = members.ready(&machine, &running.address).await;
    let session = Id::random();
    let key = SessionKey::new(&members.list, &session, &machine.keys.signing).unwrap();
    ok(&mut writer, Kind::Envelope, key.envelope().to_bytes()).await;
    for (number, text) in [(1, TEXT), (2, "written after the backup")] {
        let entry = SealedEntry::lock(
            &key,
            EntryKind::Entry,
            number,
            text.as_bytes(),
            &members.list,
            &machine.keys.signing,
        )
        .unwrap();
        ok(&mut writer, Kind::Entry, entry.to_bytes()).await;
        if number == 1 && from_backup {
            snapshot(live.path(), backup.path());
        }
    }
    // The recovery device gets only the 24 words.
    let words = RecoveryKey::from_words(&members.words.to_secret_words()).unwrap();
    let old_owner = members.owner.keys.id().signer;
    let former_machine = machine.known.id.clone();
    let old_head = members.list.members().name();
    drop((owner, writer, members, machine, key));
    running.task.abort();
    let _ = (&mut running.task).await;
    drop(running);

    let folder = if from_backup {
        backup.path()
    } else {
        live.path()
    };
    let server = ChildServer::start_with_restore(folder, "", from_backup).await;
    let mut recovery = Client::connect(&server.1, &words.signing()).await.unwrap();
    assert_eq!(recovery.role(), Role::Unknown);
    problem(
        &mut recovery,
        Kind::WordsState,
        0u64.to_be_bytes(),
        Problem::Forbidden,
    )
    .await;
    let (restore, restore_code) = approval(folder, "restore").await;
    problem(
        &mut recovery,
        Kind::WordsState,
        0u64.to_be_bytes(),
        Problem::Forbidden,
    )
    .await;
    let restored_proof = recovery.start_proof(&restore_code);
    drop(restore);

    let new_owner = Person::new(MemberKind::Computer);
    let new_words = RecoveryKey::random();
    let mut accepted = None;
    for consent in [b"no\n".as_slice(), b"yes\n"] {
        // The abandoned restore may still be closing its local socket.
        let (mut local, code) = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let mut local = admin(folder, "new-start").await;
                let message = line(&mut local).await;
                if let Some(code) = read_start_code(&message) {
                    let waiting = line(&mut local).await;
                    assert!(waiting.contains("essorun setup --new-start"), "{waiting}");
                    break (local, code);
                }
                assert!(message.contains("already waiting"), "{message}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let mut recovery = Client::connect(&server.1, &words.signing()).await.unwrap();
        assert_eq!(
            recovery.ask(restored_proof.clone()).await.unwrap(),
            Frame::problem(Problem::Forbidden)
        );
        prove(&mut recovery, &code).await;
        let saved = words_state(&mut recovery).await;
        assert_eq!(saved.head().name(), old_head);
        for kind in [Kind::LetIn, Kind::Links, Kind::Inventory] {
            let body = if kind == Kind::Links {
                vec![0; 8]
            } else {
                Vec::new()
            };
            let refused = if kind == Kind::Links {
                Problem::Forbidden
            } else {
                Problem::Closed
            };
            problem(&mut recovery, kind, body, refused).await;
        }
        let mut stranger = Person::new(MemberKind::Computer).connect(&server.1).await;
        assert_eq!(stranger.role(), Role::Unknown);
        problem(
            &mut stranger,
            Kind::WordsState,
            0u64.to_be_bytes(),
            Problem::Forbidden,
        )
        .await;
        let old = saved.restore(&words).unwrap();
        let change = old
            .start_again(&new_owner.known, &new_owner.keys.signing, &new_words)
            .unwrap();
        let fingerprint = login::approval_words(change.link().to_bytes());
        let mut proposer = new_owner.connect(&server.1).await;
        begin(&mut proposer, &code).await;
        let body = change.to_bytes();
        let proposed =
            tokio::spawn(async move { proposer.ask(Frame::new(Kind::Start, body)).await });
        assert!(line(&mut local).await.contains(&fingerprint));
        assert!(line(&mut local).await.starts_with("Type yes"));
        local.get_mut().write_all(consent).await.unwrap();
        if consent == b"no\n" {
            assert!(line(&mut local).await.starts_with("Declined."));
            // The refused recovery connection can no longer read any page.
            assert!(
                recovery
                    .ask(Frame::new(Kind::WordsState, 1u64.to_be_bytes().into()))
                    .await
                    .is_err()
            );
            assert_eq!(
                proposed.await.unwrap().unwrap(),
                Frame::problem(Problem::Forbidden)
            );
            let mut status = admin(folder, "status").await;
            assert_eq!(line(&mut status).await, "Closed for restore.\n");
        } else {
            assert!(line(&mut local).await.starts_with("Saved."));
            assert!(proposed.await.unwrap().is_err());
            accepted = Some(change);
        }
    }
    drop(server); // SIGKILL, followed by a normal run.
    let reopened = ChildServer::start(folder, "").await;
    let mut status = admin(folder, "status").await;
    assert_eq!(
        line(&mut status).await,
        "Ready. Link 1. 1 devices, 0 machines.\n"
    );
    let mut new_recovery = Client::connect(&reopened.1, &new_words.signing())
        .await
        .unwrap();
    problem(
        &mut new_recovery,
        Kind::WordsState,
        0u64.to_be_bytes(),
        Problem::Forbidden,
    )
    .await;
    let (_local, code) = approval(folder, "new-start").await;
    prove(&mut new_recovery, &code).await;
    let saved = words_state(&mut new_recovery).await;
    assert_eq!(
        saved.role(old_owner),
        Some(essorun_core::members::Role::Removed)
    );
    let recovered = DeviceList::started(
        &accepted.unwrap(),
        None,
        &new_owner.keys,
        &saved.view(new_owner.keys.id().signer, 0),
    )
    .unwrap()
    .list;
    let mut owner = new_owner.connect(&reopened.1).await;
    assert_eq!(owner.role(), Role::Device);
    let place = [
        former_machine.as_str().as_bytes(),
        session.as_str().as_bytes(),
    ]
    .concat();
    let envelopes = ask(&mut owner, Kind::Envelopes, place.clone()).await;
    let mut envelopes = Page::read(&envelopes.body).unwrap();
    let envelope = SessionEnvelope::from_bytes(envelopes.next_row().unwrap().unwrap()).unwrap();
    let keys = SessionKeys::new(&recovered, &former_machine, &session, &[envelope]).unwrap();
    let entries = ask(
        &mut owner,
        Kind::Entries,
        [place.as_slice(), &[0; 8]].concat(),
    )
    .await;
    let mut entries = Page::read(&entries.body).unwrap();
    let mut read = |number| {
        entries.next_row().unwrap().map(|bytes| {
            let sealed = SealedEntry::from_bytes(bytes).unwrap();
            keys.open_entry(&sealed, number, &mut None).unwrap()
        })
    };
    assert_eq!(read(1).unwrap(), TEXT.as_bytes());
    assert_eq!(
        read(2).as_deref(),
        (!from_backup).then_some(b"written after the backup".as_slice())
    );
    assert!(read(3).is_none());
}

mod hostile;

mod listeners;

mod repairs;

mod second_review;

mod third_review;

#[tokio::test]
async fn a_stale_line_gets_a_login_refusal_and_a_status_count() {
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let (pin, _) = running.address.require_keys().unwrap();
    let stale = running
        .address
        .clone()
        .with_keys(*pin, essorun_core::address::DoorKey::random());
    let failure = Client::connect(&stale, &SigningKey::random())
        .await
        .err()
        .unwrap();
    let text = failure.to_string();
    assert!(text.contains("The server refused this login"), "{text}");
    assert!(text.contains("essorun-server address"), "{text}");
    let status = admin(folder.path(), "status").await;
    let mut status = status;
    let mut text = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut status, &mut text)
        .await
        .unwrap();
    assert!(text.contains("Without a valid door token: 1"), "{text}");
}

#[tokio::test]
async fn a_repeated_token_takes_the_no_door_path_on_real_connections() {
    use essorun_connection::{Reader, State, login};
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let (pin, door) = running.address.require_keys().unwrap();
    let name = essorun_connection::door::new_token(door).unwrap();
    let signing = SigningKey::random();
    for first in [true, false] {
        let tcp = tokio::net::TcpStream::connect(running.address.socket().unwrap())
            .await
            .unwrap();
        let mut tls = repairs::lock_named(tcp, *pin, name.clone()).await.unwrap();
        let session = tls.get_ref().1;
        let public = session.peer_certificates().unwrap()[0].as_ref().to_vec();
        let binding = login::Binding {
            public_key: &public,
            exporter: session
                .export_keying_material([0; 32], essorun_connection::tls::EXPORTER, None)
                .unwrap(),
        };
        let challenge = Reader::new(&mut tls).read(State::Small).await.unwrap();
        let mut proof = login::VERSION.to_be_bytes().to_vec();
        proof.extend_from_slice(&login::prove(
            &signing,
            &challenge.body[2..].try_into().unwrap(),
            login::VERSION,
            &binding,
        ));
        essorun_connection::write(&mut tls, &Frame::new(Kind::Proof, proof))
            .await
            .unwrap();
        let reply = Reader::new(&mut tls).read(State::Small).await;
        if first {
            assert_eq!(reply.unwrap().kind, Kind::Identity);
        } else {
            assert!(reply.is_err());
        }
    }
}

#[tokio::test]
async fn an_unfinished_large_hello_is_cut_at_the_byte_limit() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        time::timeout,
    };
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let mut tcp = TcpStream::connect(running.address.socket().unwrap())
        .await
        .unwrap();
    // A complete 9 KiB TLS record containing the beginning of a 10 KiB
    // ClientHello. It cannot be parsed or rejected as a complete message yet.
    let mut record = vec![22, 3, 1, 0x24, 0, 1, 0, 0x28, 0];
    record.resize(5 + 9 * 1024, 0);
    tcp.write_all(&record).await.unwrap();
    let result = timeout(Duration::from_secs(2), tcp.read_u8())
        .await
        .unwrap();
    assert!(result.is_err());
}

#[tokio::test]
async fn a_no_door_handshake_cannot_hold_an_unanswered_login() {
    use essorun_connection::{Reader, State};
    let folder = private_folder();
    let running = Running::start(folder.path()).await;
    let (pin, _) = running.address.require_keys().unwrap();
    let tcp = tokio::net::TcpStream::connect(running.address.socket().unwrap())
        .await
        .unwrap();
    let mut tls = repairs::lock_named(tcp, *pin, "example.invalid".into())
        .await
        .unwrap();
    let mut read = Reader::new(&mut tls);
    assert_eq!(read.read(State::Small).await.unwrap().kind, Kind::Challenge);
    assert!(
        tokio::time::timeout(Duration::from_secs(4), read.read(State::Small))
            .await
            .unwrap()
            .is_err()
    );
}

#[tokio::test]
async fn the_task_cap_includes_sockets_that_are_still_closing() {
    use tokio::{
        net::{TcpListener, TcpStream},
        sync::watch,
        task::JoinSet,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (closing, open) = watch::channel(());
    let mut tasks = JoinSet::new();
    for _ in 0..2000 {
        let client = TcpStream::connect(address).await.unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        drop(client);
        if crate::remote_room(&tasks) {
            let mut open = open.clone();
            tasks.spawn(async move {
                let _ = open.changed().await;
                drop(socket);
            });
        }
    }
    assert_eq!(tasks.len(), 684);
    drop(closing);
    // Closed workers still occupy their places until the accept loop joins them.
    assert!(!crate::remote_room(&tasks));
    tasks.join_next().await.unwrap().unwrap();
    assert!(crate::remote_room(&tasks));
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
}
