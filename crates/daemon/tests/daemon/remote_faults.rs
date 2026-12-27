use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
};

use tokio::{
    io::{AsyncReadExt, ReadHalf, WriteHalf},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

use super::*;

struct Relay {
    address: SocketAddr,
    cut: Arc<AtomicU8>,
    wire: Arc<Mutex<Vec<u8>>>,
    task: JoinHandle<()>,
}

impl Relay {
    async fn new(server: SocketAddr) -> Self {
        let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listen.local_addr().unwrap();
        let cut = Arc::new(AtomicU8::new(0));
        let wire = Arc::new(Mutex::new(Vec::new()));
        let relay_cut = cut.clone();
        let relay_wire = wire.clone();
        let task = tokio::spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listen.accept() => {
                        let (client, _) = accepted.unwrap();
                        let cut = relay_cut.clone();
                        let wire = relay_wire.clone();
                        peers.spawn(async move {
                            let Ok(server) = TcpStream::connect(server).await else { return };
                            let (from_client, to_client) = tokio::io::split(client);
                            let (from_server, to_server) = tokio::io::split(server);
                            tokio::select! {
                                _ = pipe(from_client, to_server, &cut, Some(&wire)) => {},
                                _ = pipe(from_server, to_client, &cut, None) => {},
                            }
                        });
                    }
                    _ = peers.join_next(), if !peers.is_empty() => {}
                }
            }
        });
        Self {
            address,
            cut,
            wire,
            task,
        }
    }

    fn cut_at(&self, before: Kind) {
        self.cut.store(before as u8, Ordering::SeqCst);
    }

    async fn cut_happened(&self) {
        timeout(WAIT, async {
            while self.cut.load(Ordering::SeqCst) != 0 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn contains(&self, text: &str) -> bool {
        self.wire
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

async fn pipe(
    mut read: ReadHalf<TcpStream>,
    mut write: WriteHalf<TcpStream>,
    cut: &AtomicU8,
    wire: Option<&Mutex<Vec<u8>>>,
) -> std::io::Result<()> {
    loop {
        let mut header = [0; 5];
        read.read_exact(&mut header).await?;
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        assert!((1..=essorun_connection::limits::COMMAND).contains(&size));
        let mut body = vec![0; size - 1];
        read.read_exact(&mut body).await?;
        if let Some(wire) = wire {
            let mut bytes = wire.lock().unwrap();
            bytes.extend_from_slice(&header);
            bytes.extend_from_slice(&body);
        }
        if cut
            .compare_exchange(header[4], 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            break;
        }
        write.write_all(&header).await?;
        write.write_all(&body).await?;
    }
    Ok(())
}

#[tokio::test]
async fn breaks_before_dispatch_and_before_reply_preserve_at_most_once() {
    let folder = tempfile::tempdir().unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(address).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(address, folder.path()).await;
    let daemon = device.pair(&socket, address).await;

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
    let folder = tempfile::tempdir().unwrap();
    let (mut server, address) = address(folder.path()).await;
    let relay = Relay::new(address).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(address, folder.path()).await;
    let daemon = device.pair(&socket, address).await;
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
        (server, _) = server_on(folder.path(), Some(address)).await;
        device.reconnect(address).await;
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
    let folder = tempfile::tempdir().unwrap();
    let (_server, address) = address(folder.path()).await;
    let relay = Relay::new(address).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(address, folder.path()).await;
    let daemon = device.pair(&socket, address).await;
    let phone = person(MemberKind::Phone);
    device.change(Edit::Add(&phone.1)).await;
    let mut peer = Client::connect(address, &phone.0.signing).await.unwrap();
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
    let folder = tempfile::tempdir().unwrap();
    let backup = tempfile::tempdir().unwrap();
    let (server, address) = address(folder.path()).await;
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(address, folder.path()).await;
    let daemon = device.pair(&socket, address).await;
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

    let (server, _) = server_on(folder.path(), Some(address)).await;
    device.reconnect(address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
    drop(server);
    let (old_server, _) = server_on(backup.path(), Some(address)).await;
    device.reconnect(address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
    drop(old_server);

    let (server, _) = server_on(folder.path(), Some(address)).await;
    device.reconnect(address).await;
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    device.ready(&daemon).await;
    drop(server);

    let (old, _) = server_on(backup.path(), Some(address)).await;
    device.reconnect(address).await;
    warning(&socket, "older than").await;
    device.list = old_list;
    device.saved = ServerState::from_bytes(&old_saved).unwrap();
    device.change(Edit::Add(&person(MemberKind::Phone).1)).await;
    warning(&socket, "does not follow").await;
    drop(old);
    let (_server, _) = server_on(folder.path(), Some(address)).await;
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
            if reply == Frame::problem(Problem::Missing) {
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
    let folder = tempfile::tempdir().unwrap();
    let (server, address) = address(folder.path()).await;
    let relay = Relay::new(address).await;
    let mut machine = Machine::with_real_workspaces(false);
    machine.settings["remote_proxy"] = json!(relay.address);
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let mut device = Device::start(address, folder.path()).await;
    let daemon = device.pair(&socket, address).await;

    relay.cut_at(Kind::Envelope);
    let id = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&id, SessionState::Ready);
    relay.cut_happened().await;
    relay.cut_at(Kind::EntryBatch);
    relay.cut_happened().await;
    drop(server);
    relay.cut_at(Kind::Entry);
    let (server, _) = server_on(folder.path(), Some(address)).await;
    device.reconnect(address).await;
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
    let (_server, _) = server_on(folder.path(), Some(address)).await;
    device.reconnect(address).await;
    wait_until_deleted(&mut device, &daemon, &id).await;
}
