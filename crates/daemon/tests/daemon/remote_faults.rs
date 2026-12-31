use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, Ordering},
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
    /// The server shows a list that a newer version made.
    newer_list: AtomicBool,
    quiet_members: AtomicBool,
    offline: AtomicBool,
    oversized: AtomicU8,
    closed: AtomicU8,
    lose_ack: AtomicU8,
    ack_lost: AtomicBool,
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
        if frame[4] == Kind::Ok as u8 && lose_ack.swap(false, Ordering::SeqCst) {
            faults.ack_lost.store(true, Ordering::SeqCst);
            return Ok(());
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
    for name in ["server.db", "server.db-wal"] {
        let file = folder.path().join(name);
        if file.exists() {
            std::fs::copy(file, backup.path().join(name)).unwrap();
        }
    }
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
