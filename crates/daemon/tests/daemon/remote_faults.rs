use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
};

use tokio::{
    io::{AsyncReadExt, ReadHalf, WriteHalf},
    net::TcpListener,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

use super::*;

pub struct Relay {
    pub address: SocketAddr,
    faults: Arc<Faults>,
    task: JoinHandle<()>,
}

#[derive(Default)]
struct Faults {
    /// The connection ends before this message, once.
    cut: AtomicU8,
    /// The server has no space for this message of the machine.
    full: AtomicU8,
    /// The server has no room for this message with this start.
    busy: Mutex<Option<(Kind, Vec<u8>)>>,
    busy_times: Mutex<Vec<std::time::Instant>>,
    /// Commands for the machine wait so long on the way, in milliseconds.
    slow_commands: AtomicU64,
    /// The server shows a list that a newer version made.
    newer_list: AtomicBool,
    quiet_members: AtomicBool,
    offline: AtomicBool,
    oversized: AtomicU8,
    closed: AtomicU8,
    lose_ack: AtomicU8,
    ack_lost: AtomicBool,
    hold_door: AtomicU8,
    /// Everything that the machine sent.
    wire: Mutex<Vec<u8>>,
}

impl Relay {
    pub async fn new(folder: &Path, server: SocketAddr) -> Self {
        let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listen.local_addr().unwrap();
        let faults = Arc::new(Faults::default());
        let all = faults.clone();
        let folder = folder.to_owned();
        let task = tokio::spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listen.accept() => {
                        let (client, _) = accepted.unwrap();
                        if all.offline.load(Ordering::SeqCst) {
                            continue;
                        }
                        let faults = all.clone();
                        let folder = folder.clone();
                        peers.spawn(async move {
                            let _ = essorun_server::test_frames::relay(&folder, client, server, async move |client, server| {
                            let (from_client, to_client) = tokio::io::split(client);
                            let (from_server, to_server) = tokio::io::split(server);
                            let to_client = tokio::sync::Mutex::new(to_client);
                            let lose_ack = AtomicBool::new(false);
                            tokio::select! {
                                _ = from_machine(from_client, to_server, &to_client, &faults, &lose_ack) => {},
                                _ = from_server_to(&to_client, from_server, &faults, &lose_ack) => {},
                            }
                            }).await;
                        });
                    }
                    _ = peers.join_next(), if !peers.is_empty() => {}
                }
            }
        });
        Self {
            address,
            faults,
            task,
        }
    }

    pub fn cut_at(&self, before: Kind) {
        self.faults.cut.store(before as u8, Ordering::SeqCst);
    }

    pub fn full_for(&self, kind: Option<Kind>) {
        let kind = kind.map_or(0, |kind| kind as u8);
        self.faults.full.store(kind, Ordering::SeqCst);
    }

    pub fn busy_for(&self, message: Option<(Kind, &[u8])>) {
        let message = message.map(|(kind, start)| (kind, start.to_vec()));
        *self.faults.busy.lock().unwrap() = message;
    }

    pub fn busy_times(&self) -> Vec<std::time::Instant> {
        self.faults.busy_times.lock().unwrap().clone()
    }

    pub fn slow_commands(&self, wait: Duration) {
        let wait = wait.as_millis() as u64;
        self.faults.slow_commands.store(wait, Ordering::SeqCst);
    }

    pub fn show_newer_list(&self, newer: bool) {
        self.faults.newer_list.store(newer, Ordering::SeqCst);
    }

    pub fn quiet_members(&self, quiet: bool) {
        self.faults.quiet_members.store(quiet, Ordering::SeqCst);
    }

    pub fn offline(&self, offline: bool) {
        self.faults.offline.store(offline, Ordering::SeqCst);
    }

    pub fn oversized(&self, kind: Kind) {
        self.faults.oversized.store(kind as u8, Ordering::SeqCst);
    }

    pub fn close_for(&self, kind: Option<Kind>) {
        self.faults
            .closed
            .store(kind.map_or(0, |kind| kind as u8), Ordering::SeqCst);
    }

    pub fn lose_ack_for(&self, kind: Kind) {
        self.faults.lose_ack.store(kind as u8, Ordering::SeqCst);
    }

    pub fn lost_ack(&self) -> bool {
        self.faults.ack_lost.load(Ordering::SeqCst)
    }

    pub fn count(&self, kind: Kind) -> usize {
        let captured = self.faults.wire.lock().unwrap();
        let mut frames = captured.as_slice();
        let mut count = 0;
        while !frames.is_empty() {
            let size = u32::from_be_bytes(frames[..4].try_into().unwrap()) as usize;
            count += usize::from(frames[4] == kind as u8);
            frames = &frames[4 + size..];
        }
        count
    }

    pub async fn cut_happened(&self) {
        timeout(WAIT, async {
            while self.faults.cut.load(Ordering::SeqCst) != 0 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    pub fn contains(&self, text: &str) -> bool {
        self.faults
            .wire
            .lock()
            .unwrap()
            .windows(text.len())
            .any(|bytes| bytes == text.as_bytes())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn frame_of(read: &mut ReadHalf<UnixStream>) -> std::io::Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    read.read_exact(&mut frame).await?;
    let size = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
    assert!((1..=essorun_connection::limits::COMMAND).contains(&size));
    frame.resize(4 + size, 0);
    read.read_exact(&mut frame[4..]).await?;
    Ok(frame)
}

impl Faults {
    fn cuts(&self, frame: &[u8]) -> bool {
        self.cut
            .compare_exchange(frame[4], 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn is_busy(&self, frame: &[u8]) -> bool {
        let message = self.busy.lock().unwrap();
        let busy = message
            .as_ref()
            .is_some_and(|(kind, start)| frame[4] == *kind as u8 && frame[5..].starts_with(start));
        if busy {
            let now = std::time::Instant::now();
            self.busy_times.lock().unwrap().push(now);
        }
        busy
    }
}

async fn from_machine(
    mut read: ReadHalf<UnixStream>,
    mut write: WriteHalf<UnixStream>,
    back: &tokio::sync::Mutex<WriteHalf<UnixStream>>,
    faults: &Faults,
    lose_ack: &AtomicBool,
) -> std::io::Result<()> {
    loop {
        let frame = frame_of(&mut read).await?;
        faults.wire.lock().unwrap().extend_from_slice(&frame);
        if faults.cuts(&frame) {
            return Ok(());
        }
        if faults.oversized.load(Ordering::SeqCst) == frame[4] {
            oversized_page(back, &frame).await?;
        } else if faults.closed.load(Ordering::SeqCst) == frame[4] {
            let closed = [0, 0, 0, 2, Kind::Error as u8, Problem::Closed as u8];
            back.lock().await.write_all(&closed).await?;
        } else if faults.is_busy(&frame) {
            let busy = [0, 0, 0, 2, Kind::Error as u8, Problem::Busy as u8];
            back.lock().await.write_all(&busy).await?;
        } else if faults.full.load(Ordering::SeqCst) == frame[4] {
            let full = [0, 0, 0, 2, Kind::Error as u8, Problem::DiskFull as u8];
            back.lock().await.write_all(&full).await?;
        } else {
            if faults
                .lose_ack
                .compare_exchange(frame[4], 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                lose_ack.store(true, Ordering::SeqCst);
            }
            write.write_all(&frame).await?;
        }
    }
}

// A finite reply fixture, even when the daemon misses its limit.
async fn oversized_page(
    back: &tokio::sync::Mutex<WriteHalf<UnixStream>>,
    request: &[u8],
) -> std::io::Result<()> {
    let cursor = &request[5..];
    let mut page;
    if request[4] == Kind::Links as u8 {
        let after = u64::from_be_bytes(cursor.try_into().unwrap());
        page = vec![u8::from(after < 18)];
        page.extend([0; 12]);
        essorun_connection::put_part(&mut page, &vec![0; 1024 * 1024]);
    } else {
        assert_eq!(request[4], Kind::Inventory as u8);
        let after = std::str::from_utf8(cursor).unwrap().parse().unwrap_or(0);
        let end = after + 1_000;
        page = vec![u8::from(end < 101_000)];
        for number in after + 1..=end {
            let mut row = format!("{number:016}").into_bytes();
            row.extend([0; 64]);
            essorun_connection::put_part(&mut page, &row);
        }
    }
    let mut reply = ((page.len() + 1) as u32).to_be_bytes().to_vec();
    reply.push(Kind::Data as u8);
    reply.extend(page);
    back.lock().await.write_all(&reply).await
}

async fn from_server_to(
    write: &tokio::sync::Mutex<WriteHalf<UnixStream>>,
    mut read: ReadHalf<UnixStream>,
    faults: &Faults,
    lose_ack: &AtomicBool,
) -> std::io::Result<()> {
    loop {
        let mut frame = frame_of(&mut read).await?;
        if frame[4] == Kind::MembersChanged as u8 && faults.quiet_members.load(Ordering::SeqCst) {
            continue;
        }
        if frame[4] == Kind::ForwardCommand as u8 {
            let wait = faults.slow_commands.load(Ordering::SeqCst);
            sleep(Duration::from_millis(wait)).await;
        }
        if frame[4] == Kind::Ok as u8 && lose_ack.swap(false, Ordering::SeqCst) {
            faults.ack_lost.store(true, Ordering::SeqCst);
            return Ok(());
        }
        if frame[4] == Kind::DoorKey as u8
            && faults
                .hold_door
                .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            while faults.hold_door.load(Ordering::SeqCst) == 2 {
                sleep(Duration::from_millis(10)).await;
            }
        }
        if faults.cuts(&frame) {
            return Ok(());
        }
        // A page of links for a machine: a mark, three empty parts, the size of
        // the first link, and its version.
        if faults.newer_list.load(Ordering::SeqCst)
            && frame[4] == Kind::Data as u8
            && frame.len() > 23
            && frame[6..18] == [0; 12]
        {
            assert_eq!(frame[22], 1);
            frame[22] = 2;
        }
        write.lock().await.write_all(&frame).await?;
    }
}

#[tokio::test]
async fn breaks_before_dispatch_and_before_reply_preserve_at_most_once() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;

    let order = device.command(
        &daemon,
        Moment::now(),
        Request::Start(machine.new_session(PRIVATE_TEXT)),
    );
    relay.cut_at(Kind::ForwardCommand);
    let route = device.dispatch(&order).await;
    relay.cut_happened().await;
    assert!(
        timeout(Duration::from_millis(150), device.answer(&order, &route))
            .await
            .is_err()
    );
    assert!(machine.messages().is_empty());
    online(&socket).await;

    relay.cut_at(Kind::Answer);
    let route = device.dispatch(&order).await;
    relay.cut_happened().await;
    assert!(matches!(
        timeout(WAIT, device.answer(&order, &route)).await.unwrap(),
        Reply::Session(_)
    ));
    let Reply::Problem(repeated) = device.send(&order).await else {
        panic!("command ran twice")
    };
    assert!(repeated.to_string().contains("already received"));
    timeout(WAIT, async {
        while machine.messages().is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);
    assert!(!relay.contains(PRIVATE_TEXT));
    assert!(!relay.contains("my-app"));
    assert!(!relay.contains(machine.project().to_str().unwrap()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_on_either_side_of_a_move_commit_leaves_one_paired_address() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let (pin, door) = address.require_keys().unwrap();
    let moved = ServerAddress::from(relay.address).with_keys(*pin, door.clone());
    let mut machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    for (point, expected) in [
        ("remote/move-before-save", &address),
        ("remote/move-during-save", &address),
        ("remote/move-after-save", &moved),
    ] {
        machine.kill();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        online(&socket).await;
        let current = local(&socket, json!("move-source")).await;
        let source = &current["move-source"]["source"];
        let bytes =
            serde_json::to_vec(&json!({"move": {"source": source, "server": &moved}})).unwrap();
        let mut writer = UnixStream::connect(&socket).await.unwrap();
        use tokio::io::AsyncWriteExt as _;
        writer.write_all(&bytes).await.unwrap();
        writer.write_all(b"\n").await.unwrap();
        machine.wait_until_dead();
        drop(writer);

        machine.start();
        online(&socket).await;
        let status = local(&socket, json!("status")).await;
        assert_eq!(status["status"]["server"]["address"], expected.to_string());
        let current = local(&socket, json!("move-source")).await;
        assert_eq!(current["move-source"]["source"]["machine"], daemon.as_str());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kills_at_command_receipt_and_dispatch_do_not_replay() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (mut server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    for (point, runs) in [
        ("remote/command-saved", false),
        ("remote/request-done", true),
    ] {
        machine.kill();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        online(&socket).await;
        let new = machine.new_session(PRIVATE_TEXT);
        let id = new.id.clone();
        let order = device.command(&daemon, Moment::now(), Request::Start(new));
        let _ = device.dispatch(&order).await;
        machine.wait_until_dead();
        machine.start();
        online(&socket).await;
        let status = local(&socket, json!("status")).await;
        assert!(
            status["status"]["warnings"]
                .to_string()
                .contains("lost their receipt")
        );
        let Reply::Problem(refused) = device.send(&order).await else {
            panic!("the command ran again")
        };
        assert!(refused.to_string().contains("already received"));
        if runs {
            machine.wait_for(&id, SessionState::Ready);
        }
        assert_eq!(machine.messages().len(), usize::from(runs));
    }

    for (cut, text) in [
        (Kind::ForwardCommand, "server died before dispatch"),
        (Kind::Answer, "server died before answer"),
    ] {
        let new = machine.new_session(text);
        let session = new.id.clone();
        let order = device.command(&daemon, Moment::now(), Request::Start(new));
        relay.cut_at(cut);
        let _ = device.dispatch(&order).await;
        relay.cut_happened().await;
        drop(server);
        (server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
        device.reconnect(&address).await;
        online(&socket).await;
        match (cut, device.send(&order).await) {
            (Kind::ForwardCommand, Reply::Session(_)) => {}
            (Kind::Answer, Reply::Problem(reason)) => {
                assert!(reason.to_string().contains("already received"))
            }
            (_, reply) => panic!("unexpected reply after {cut:?}: {reply:?}"),
        }
        machine.wait_for(&session, SessionState::Ready);
        assert_eq!(
            machine
                .messages()
                .iter()
                .filter(|message| *message == text)
                .count(),
            1
        );
    }
    assert_eq!(machine.messages().len(), 3);
}

#[tokio::test]
async fn a_removed_device_gets_no_answer_and_cannot_relay_an_old_command() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let phone = person(MemberKind::Phone);
    device.change(Edit::Add(&phone.1)).await;
    let mut peer = Client::connect(&address, &phone.0.signing).await.unwrap();
    let order = |now, request| Order {
        id: Id::random(),
        from: phone.0.id().signer,
        to: daemon.clone(),
        sent: now,
        lifetime_seconds: 30,
        request,
    };
    let stale = order(
        Moment::now(),
        Request::Start(machine.new_session("a removed device")),
    );
    let stale = stale
        .lock(&phone.0.signing, &device.list)
        .unwrap()
        .to_bytes();
    let first = order(
        Moment::now(),
        Request::Start(machine.new_session(PRIVATE_TEXT)),
    );
    let locked = first
        .lock(&phone.0.signing, &device.list)
        .unwrap()
        .to_bytes();
    relay.cut_at(Kind::Answer);
    timeout(WAIT, async {
        loop {
            let response = frame(&mut peer, Kind::Command, locked.clone()).await;
            if response.kind == Kind::Ok {
                break;
            }
            assert_eq!(response, Frame::problem(Problem::ListChanged));
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    relay.cut_happened().await;
    device
        .change(Edit::Remove {
            signers: &[phone.0.id().signer],
            words: None,
        })
        .await;
    timeout(WAIT, async {
        while let Ok(message) = peer.receive().await {
            assert_ne!(message.kind, Kind::ForwardAnswer);
        }
    })
    .await
    .unwrap();
    online(&socket).await;

    // The server can forward these bytes even without the removed device online.
    let route = ok(&mut device.client, Kind::Command, stale).await;
    assert_no_answer(&mut device, &route).await;

    // A forged letter and a genuine letter addressed to a different machine
    // both get past the relay's outer framing.
    let imaginary = person(MemberKind::Machine);
    device.change(Edit::Add(&imaginary.1)).await;
    device.ready(&daemon).await;
    let order = device.command(
        &imaginary.1.id,
        Moment::now(),
        Request::Start(machine.new_session("another machine")),
    );
    let mut locked = order
        .lock(&device.keys.signing, &device.list)
        .unwrap()
        .to_bytes();
    locked[1..17].copy_from_slice(daemon.as_str().as_bytes());
    let route = ok(&mut device.client, Kind::Command, locked).await;
    assert_no_answer(&mut device, &route).await;
    let order = device.command(
        &daemon,
        Moment::now(),
        Request::Start(machine.new_session("made up by the server")),
    );
    let mut locked = order
        .lock(&device.keys.signing, &device.list)
        .unwrap()
        .to_bytes();
    *locked.last_mut().unwrap() ^= 1;
    let route = ok(&mut device.client, Kind::Command, locked).await;
    assert_no_answer(&mut device, &route).await;
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);
}

fn person(kind: MemberKind) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new(PRIVATE_TEXT).unwrap(),
    };
    (keys, known)
}

async fn assert_no_answer(device: &mut Device, route: &[u8]) {
    assert!(
        timeout(Duration::from_millis(200), async {
            loop {
                let event = device.client.receive().await.unwrap();
                if event.kind == Kind::ForwardAnswer && event.body.starts_with(route) {
                    break;
                }
            }
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_late_door_update_from_before_a_move_cannot_replace_the_new_line() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let backup = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let (pin, door) = address.require_keys().unwrap();
    let through = ServerAddress::from(relay.address).with_keys(*pin, door.clone());
    let machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let db = machine.folder().join("private/daemon.db");
    let mut device = Device::start(&address, folder.path()).await;
    device.pair(&socket, &through).await;
    drop(server);
    copy_stopped_server(folder.path(), backup.path());
    let (_server, _) = server_on(folder.path(), address.socket()).await;
    online(&socket).await;
    let (restored, next) = server_on(backup.path(), None).await;

    let rotate = async || {
        use tokio::io::AsyncWriteExt as _;
        let mut local = BufReader::new(
            UnixStream::connect(folder.path().join("server.sock"))
                .await
                .unwrap(),
        );
        local.write_all(b"new-door-key\n").await.unwrap();
        let mut reply = String::new();
        timeout(WAIT, local.read_line(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert!(reply.starts_with("Saved."));
    };
    let saved = || {
        let db = rusqlite::Connection::open(&db).unwrap();
        db.query_row(
            "SELECT server, door_revision FROM remote_pairing",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?.parse::<ServerAddress>().unwrap(),
                    row.get::<_, i64>(1)?,
                ))
            },
        )
        .unwrap()
    };
    rotate().await;
    timeout(WAIT, async {
        while saved().1 != 2 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    relay.faults.hold_door.store(1, Ordering::SeqCst);
    rotate().await;
    timeout(WAIT, async {
        while relay.faults.hold_door.load(Ordering::SeqCst) != 2 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    assert_eq!(
        local(
            &socket,
            json!({"move": {"source": source, "server": &next}})
        )
        .await,
        json!("done")
    );
    relay.faults.hold_door.store(3, Ordering::SeqCst);
    online(&socket).await;
    assert_eq!(saved(), (next, 1));
    drop(restored);
}

#[tokio::test]
async fn move_refuses_other_older_and_removed_lists_without_leaving_the_current_server() {
    let machine = Machine::running();
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let other = tempfile::tempdir_in("/tmp").unwrap();
    let older = tempfile::tempdir_in("/tmp").unwrap();
    let removed = tempfile::tempdir_in("/tmp").unwrap();
    let forked = tempfile::tempdir_in("/tmp").unwrap();
    let wrong_key = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    drop(server);
    copy_stopped_server(folder.path(), other.path());
    let (_other, other_address) = server_on(other.path(), None).await;
    let _other_owner = Device::start(&other_address, other.path()).await;

    let (server, _) = server_on(folder.path(), address.socket()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    drop(server);
    copy_stopped_server(folder.path(), older.path());
    copy_stopped_server(folder.path(), removed.path());
    copy_stopped_server(folder.path(), forked.path());
    for file in ["server.db", "server.db-wal"] {
        let path = folder.path().join(file);
        if path.exists() {
            std::fs::copy(path, wrong_key.path().join(file)).unwrap();
        }
    }
    let (_older, older_address) = server_on(older.path(), None).await;
    let (_removed, removed_address) = server_on(removed.path(), None).await;
    let (_forked, forked_address) = server_on(forked.path(), None).await;
    let (_wrong_key, false_server) = server_on(wrong_key.path(), None).await;
    assert!(!address.same_server(&false_server));
    let expected_key = address.require_keys().unwrap().0;
    let false_line = false_server
        .clone()
        .with_keys(expected_key, false_server.require_keys().unwrap().1.clone());

    let before = device.list.clone();
    let saved = device.saved.to_bytes();
    let signer = before.present_signer(&daemon).unwrap();
    device.reconnect(&removed_address).await;
    device
        .change(Edit::Remove {
            signers: &[signer],
            words: None,
        })
        .await;
    // Here the list went on in another way than on the current server.
    device.list = before.clone();
    device.saved = ServerState::from_bytes(&saved).unwrap();
    device.reconnect(&forked_address).await;
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    device.list = before;
    device.saved = ServerState::from_bytes(&saved).unwrap();

    let (_server, _) = server_on(folder.path(), address.socket()).await;
    device.reconnect(&address).await;
    device.ready(&daemon).await;
    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    let refusal = local(
        &socket,
        json!({"move": {"source": source, "server": &false_line}}),
    )
    .await;
    assert!(refusal.to_string().contains("key does not match"));
    device.ready(&daemon).await;
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    device.ready(&daemon).await;
    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    for (destination, reason, advice) in [
        (
            other_address,
            "The server does not know this machine",
            "If you made a new start there, pair this machine again",
        ),
        (
            forked_address,
            "different signed device list",
            "Pair this machine again",
        ),
        (
            older_address,
            "older signed device list",
            "essorun setup --new-start on the computer with the latest list",
        ),
        (
            removed_address,
            "out of the signed device list",
            "Pair this machine again",
        ),
    ] {
        assert!(address.same_server(&destination));
        let response = local(
            &socket,
            json!({"move": {"source": source, "server": &destination}}),
        )
        .await
        .to_string();
        assert!(
            response.contains(reason) && response.contains(advice),
            "{response}"
        );
        let status = local(&socket, json!("status")).await;
        assert_eq!(status["status"]["server"]["address"], address.to_string());
        assert_eq!(status["status"]["server"]["connected"], true);
        device.ready(&daemon).await;
    }
}

/// The copy has a list of the same user, only from before this machine was in it.
#[tokio::test]
async fn move_to_a_copy_from_before_the_pairing_says_that_the_server_does_not_know_the_machine() {
    let machine = Machine::running();
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let backup = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    drop(server);
    copy_stopped_server(folder.path(), backup.path());

    let (server, _) = server_on(folder.path(), address.socket()).await;
    device.reconnect(&address).await;
    let socket = machine.folder().join("private/daemon.sock");
    let daemon = device.pair(&socket, &address).await;
    device.ready(&daemon).await;
    let (restored, older_address) = server_on(backup.path(), None).await;
    assert!(address.same_server(&older_address));

    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    let response = local(
        &socket,
        json!({"move": {"source": source, "server": &older_address}}),
    )
    .await
    .to_string();
    assert!(
        !response.contains("different signed device list"),
        "{response}"
    );
    for words in [
        "The server does not know this machine",
        "new start",
        "older backup",
        "essorun-server --folder <path> new-start",
        "essorun setup --new-start",
    ] {
        assert!(response.contains(words), "{response}");
    }
    assert!(!response.contains("connect your computer first"));

    assert_eq!(local(&socket, json!("move-source")).await, current);
    let status = local(&socket, json!("status")).await;
    assert_eq!(status["status"]["server"]["address"], address.to_string());
    assert_eq!(status["status"]["server"]["connected"], true);
    device.ready(&daemon).await;

    // The status gives the same advice when the copy takes the place of the server.
    drop((server, restored));
    let (_restored, _) = server_on(backup.path(), address.socket()).await;
    warning(&socket, "The server does not know this machine").await;
    warning(&socket, "essorun setup --new-start").await;
}

#[tokio::test]
async fn a_move_waiting_for_a_server_does_not_interrupt_work_or_allow_a_second_move() {
    let machine = Machine::running();
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (pin, door) = address.require_keys().unwrap();
    let dead_end = ServerAddress::from(silent.local_addr().unwrap()).with_keys(*pin, door.clone());
    let request = json!({"move": {"source": source, "server": &dead_end}});
    let moving = tokio::spawn({
        let socket = socket.clone();
        async move {
            local_with_timeout(&socket, request, essorun_connection::limits::LOGIN + WAIT).await
        }
    });
    let (silent_socket, _) = timeout(WAIT, silent.accept()).await.unwrap().unwrap();
    let status = local(&socket, json!("status")).await;
    assert_eq!(status["status"]["server"]["connected"], true);
    assert!(matches!(
        device.order(&daemon, Request::Status).await,
        Reply::Status(_)
    ));
    let second = local(
        &socket,
        json!({"move": {"source": source, "server": &address}}),
    )
    .await;
    assert!(second.to_string().contains("Another server move"));
    let refusal = moving.await.unwrap().to_string();
    assert!(refusal.contains("timed out"), "{refusal}");
    drop(silent_socket);
    assert_eq!(local(&socket, json!("move-source")).await, current);
}

#[tokio::test]
async fn move_to_an_older_copy_with_the_current_list_resends_the_missing_history() {
    let machine = Machine::running();
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let backup = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let (pin, door) = address.require_keys().unwrap();
    let through = ServerAddress::from(relay.address).with_keys(*pin, door.clone());
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &through).await;
    let deleted = machine.start_session("A copy to delete during the move");
    machine.wait_for(&deleted, SessionState::Ready);
    timeout(WAIT, async {
        while device.session_info(&daemon, &deleted).await.is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(server);
    copy_stopped_server(folder.path(), backup.path());

    let (_server, _) = server_on(folder.path(), address.socket()).await;
    device.reconnect(&address).await;
    online(&socket).await;
    relay.full_for(Some(Kind::Delete));
    assert!(matches!(
        machine.ask(Request::Delete {
            session: deleted.clone(),
            anyway: true
        }),
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));
    timeout(WAIT, async {
        while relay.count(Kind::Delete) == 0 {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let session = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&session, SessionState::Ready);
    timeout(WAIT, async {
        loop {
            if device
                .session_info(&daemon, &session)
                .await
                .is_some_and(|info| info.state == SessionState::Ready)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let original = device.entries(&daemon, &session, 0).await;
    assert!(!original.is_empty());

    let (_backup_server, restored) = server_on(backup.path(), None).await;
    device.reconnect(&restored).await;
    assert!(device.session_info(&daemon, &session).await.is_none());
    assert!(device.session_info(&daemon, &deleted).await.is_some());
    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    assert_eq!(
        local(
            &socket,
            json!({"move": {"source": source, "server": &restored}})
        )
        .await,
        json!("done")
    );
    online(&socket).await;
    timeout(WAIT, async {
        loop {
            if device
                .session_info(&daemon, &session)
                .await
                .is_some_and(|info| info.state == SessionState::Ready)
            {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(device.entries(&daemon, &session, 0).await, original);
    wait_until_deleted(&mut device, &daemon, &deleted).await;
    assert_eq!(
        machine.messages(),
        ["A copy to delete during the move", PRIVATE_TEXT]
    );
}

fn copy_stopped_server(folder: &Path, backup: &Path) {
    for name in ["server.db", "server.db-wal", "server-key.db"] {
        let file = folder.join(name);
        if file.exists() {
            std::fs::copy(file, backup.join(name)).unwrap();
        }
    }
}

#[tokio::test]
async fn an_older_backup_replays_deletions_and_a_fork_stays_blocked() {
    let machine = Machine::running();
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let backup = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let id = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&id, SessionState::Ready);
    timeout(WAIT, async {
        while device.session_info(&daemon, &id).await.is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(server);
    copy_stopped_server(folder.path(), backup.path());
    let old_list = device.list.clone();
    let old_saved = device.saved.to_bytes();
    assert!(matches!(
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway: true
        }),
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));

    let (server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
    drop(server);
    let (old_server, _) = server_on(backup.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
    drop(old_server);

    let (server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    device.ready(&daemon).await;
    drop(server);

    let (old, _) = server_on(backup.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    warning(&socket, "older than").await;
    device.list = old_list;
    device.saved = ServerState::from_bytes(&old_saved).unwrap();
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    warning(&socket, "does not follow").await;
    drop(old);
    let (_server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
    let mut machine = machine;
    machine.kill();
    machine.start();
    warning(&socket, "does not follow").await;
    assert_eq!(
        local(&socket, json!("status")).await["status"]["server"]["connected"],
        false
    );
}

async fn wait_until_deleted(device: &mut Device, machine: &Id, id: &Id) {
    let place = [machine.as_str().as_bytes(), id.as_str().as_bytes()].concat();
    timeout(WAIT, async {
        loop {
            let reply = frame(&mut device.client, Kind::SessionState, place.clone()).await;
            if reply == Frame::problem(Problem::Deleted) {
                break;
            }
            assert_eq!(reply.kind, Kind::Data);
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

async fn warning(socket: &Path, words: &str) {
    timeout(Duration::from_secs(16), async {
        while !local(socket, json!("status")).await["status"]["warnings"]
            .to_string()
            .contains(words)
        {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn breaks_between_envelope_history_state_and_deletion_reconcile() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (server, address) = address(folder.path()).await;
    let relay = Relay::new(folder.path(), address.socket().unwrap()).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;

    relay.cut_at(Kind::Envelope);
    let id = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&id, SessionState::Ready);
    relay.cut_happened().await;
    relay.cut_at(Kind::EntryBatch);
    relay.cut_happened().await;
    drop(server);
    relay.cut_at(Kind::Entry);
    let (server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    relay.cut_happened().await;
    machine.kill();
    machine.start();

    let info = timeout(WAIT, async {
        loop {
            if let Some(info) = device.session_info(&daemon, &id).await {
                break info;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let entries = device.entries(&daemon, &id, 0).await;
    assert_eq!(entries, machine.history(&id));
    assert_eq!(info.newest, entries.len() as u64);
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);

    relay.cut_at(Kind::Delete);
    assert!(matches!(
        machine.ask(Request::Delete {
            session: id.clone(),
            anyway: true
        }),
        Reply::Done | Reply::DeletedExceptAgentCopy
    ));
    relay.cut_happened().await;
    drop(server);
    let (_server, _) = server_on(folder.path(), Some(address.socket().unwrap())).await;
    device.reconnect(&address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
}
