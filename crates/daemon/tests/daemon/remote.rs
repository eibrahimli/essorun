use std::{
    net::SocketAddr,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

use essorun_connection::{Client, Fields, Frame, Kind, Page, Problem, login};
use essorun_core::{
    address::ServerAddress,
    api::{Entry, Item, Moment, Reply, Request, SessionInfo, SessionState},
    command::{Command as Order, LockedAnswer},
    devices::{DeviceList, Edit, Kind as MemberKind, Known},
    entry::SealedEntry,
    envelope::{SessionEnvelope, SessionKeys},
    id::Id,
    keys::DeviceKeys,
    members::ServerState,
    name::Name,
    pairing::{PairingCode, UnconfirmedOffer, Welcome},
    recovery::RecoveryKey,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{sleep, timeout},
};

use super::machine::{Machine, eventually};

#[path = "remote_copy.rs"]
mod copies;
#[cfg(target_os = "linux")]
#[path = "remote_disk.rs"]
mod disk;
#[path = "remote_faults.rs"]
mod faults;
#[path = "remote_full.rs"]
mod full;
#[path = "remote_lost.rs"]
mod lost;
#[path = "remote_measure.rs"]
mod measure;
#[path = "remote_new_agent.rs"]
mod new_agent;
#[path = "remote_permission.rs"]
mod permission;

const PRIVATE_TEXT: &str = "the violet otter knows private words";
const WAIT: Duration = Duration::from_secs(8);

// Run the real server in a separate process with its test-only loopback binding.
#[tokio::test]
async fn server_process() {
    let Some(folder) = std::env::var_os("ESSORUN_REMOTE_TEST_SERVER") else {
        return;
    };
    let folder = Path::new(&folder);
    let config = match std::env::var("ESSORUN_REMOTE_TEST_ADDRESS") {
        Ok(address) => essorun_server::Config::for_tests_on(folder, address.parse().unwrap()),
        Err(_) => essorun_server::Config::for_tests(folder),
    };
    let server = essorun_server::Server::bind(config).await.unwrap();
    std::fs::write(
        folder.join("address"),
        server.address().unwrap().to_secret_text().as_bytes(),
    )
    .unwrap();
    server.run().await.unwrap();
}

struct ServerProcess(Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn address(folder: &Path) -> (ServerProcess, ServerAddress) {
    server_on(folder, None).await
}

async fn server_on(folder: &Path, address: Option<SocketAddr>) -> (ServerProcess, ServerAddress) {
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _ = std::fs::remove_file(folder.join("address"));
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "remote::server_process", "--nocapture"])
        .env("ESSORUN_REMOTE_TEST_SERVER", folder)
        .env_remove("ESSORUN_REMOTE_TEST_ADDRESS")
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if let Some(address) = address {
        command.env("ESSORUN_REMOTE_TEST_ADDRESS", address.to_string());
    }
    let child = ServerProcess(command.spawn().unwrap());
    let address = timeout(WAIT, async {
        loop {
            if let Ok(text) = std::fs::read_to_string(folder.join("address"))
                && let Ok(address) = text.parse()
            {
                break address;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    (child, address)
}

async fn online(socket: &Path) {
    timeout(WAIT, async {
        while local(socket, json!("status")).await["status"]["server"]["connected"] != true {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn local(path: &Path, request: Value) -> Value {
    local_with_timeout(path, request, WAIT).await
}

async fn local_with_timeout(path: &Path, request: Value, wait: Duration) -> Value {
    let mut stream = BufReader::new(UnixStream::connect(path).await.unwrap());
    stream
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    timeout(wait, stream.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn frame(client: &mut Client, kind: Kind, body: impl Into<Vec<u8>>) -> Frame {
    timeout(WAIT, client.ask(Frame::new(kind, body.into())))
        .await
        .unwrap()
        .unwrap()
}

async fn ok(client: &mut Client, kind: Kind, body: impl Into<Vec<u8>>) -> Vec<u8> {
    let reply = frame(client, kind, body).await;
    assert_eq!(reply.kind, Kind::Ok, "{kind:?}: {:?}", reply.body);
    reply.body
}

struct Device {
    keys: DeviceKeys,
    saved: ServerState,
    list: DeviceList,
    client: Client,
}

impl Device {
    async fn start(address: &ServerAddress, folder: &Path) -> Self {
        let keys = DeviceKeys::random();
        let words = RecoveryKey::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Computer,
            name: Name::new(PRIVATE_TEXT).unwrap(),
        };
        let first = DeviceList::start(&known, &keys.signing, &words).unwrap();
        let saved = ServerState::start(&first.to_bytes()).unwrap();
        let list = DeviceList::started(&first, None, &keys, &saved.view(keys.id().signer, 0))
            .unwrap()
            .list;
        let mut admin = BufReader::new(
            UnixStream::connect(folder.join("server.sock"))
                .await
                .unwrap(),
        );
        admin.get_mut().write_all(b"first-start\n").await.unwrap();
        let line = |mut admin: BufReader<UnixStream>| async move {
            let mut line = String::new();
            timeout(WAIT, admin.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            (admin, line)
        };
        let (admin, full_line) = line(admin).await;
        assert!(
            full_line
                .trim_end()
                .parse::<ServerAddress>()
                .unwrap()
                .keys()
                .is_some()
        );
        let (admin, code) = line(admin).await;
        let code = essorun_core::pairing::StartCode::from_text(
            code.trim().strip_prefix("Start code: ").unwrap(),
        )
        .unwrap();
        let (admin, waiting) = line(admin).await;
        assert!(waiting.contains("Waiting"));
        let mut client = Client::connect(address, &keys.signing).await.unwrap();
        assert_eq!(
            client.ask(client.start_proof(&code)).await.unwrap().kind,
            Kind::Ok
        );
        ok(&mut client, Kind::Begin, []).await;
        let check = login::WordCheck::new().unwrap();
        let proposal = tokio::spawn(async move {
            let text = words.to_secret_words();
            let answers = check
                .positions()
                .map(|pos| text.split_ascii_whitespace().nth(pos - 1).unwrap());
            client.start(&first, &words, &check, answers).await
        });
        let (admin, shown) = line(admin).await;
        assert!(shown.contains("Computer"));
        let (mut admin, shown) = line(admin).await;
        assert!(shown.starts_with("Type "));
        admin.get_mut().write_all(b"yes\n").await.unwrap();
        assert!(line(admin).await.1.contains("Saved"));
        assert!(proposal.await.unwrap().is_err());
        let client = Client::connect(address, &keys.signing).await.unwrap();
        Self {
            keys,
            saved,
            list,
            client,
        }
    }

    async fn pair(&mut self, socket: &Path, address: &ServerAddress) -> Id {
        let (new, agree) = self.add_machine(socket, address, None).await;
        assert_eq!(local(socket, agree).await, "done");
        online(socket).await;
        new.id
    }

    /// Everything until the user of the machine has to say yes.
    async fn add_machine(
        &mut self,
        socket: &Path,
        address: &ServerAddress,
        name: Option<&str>,
    ) -> (Known, Value) {
        let mut start = json!({"pair-start": {"server": address}});
        if let Some(name) = name {
            start["pair-start"]["name"] = json!(name);
        }
        let started = local(socket, start).await;
        let offer = &started["pair-offer"];
        assert!(offer.is_object(), "{started:?}");
        let code = PairingCode::from_text(offer["code"].as_str().unwrap()).unwrap();
        let ticket = &offer["ticket"];
        let socket = socket.to_owned();
        let request = json!({"pair-wait": {"ticket": ticket}});
        let checked = tokio::spawn(async move { local(&socket, request).await });
        let slot = code.slot().as_str().as_bytes().to_vec();
        let data = frame(&mut self.client, Kind::TakeOffer, slot.clone()).await;
        assert_eq!(data.kind, Kind::Data);
        let new = UnconfirmedOffer::open(&code, MemberKind::Machine, &data.body).unwrap();
        assert_eq!(offer["words"], new.words());
        let new = new.user_agreed();
        self.change(Edit::Add(&new)).await;
        let welcome = Welcome::lock(&self.list, &code, &new).unwrap();
        let words = Welcome::words(&new, &welcome);
        ok(
            &mut self.client,
            Kind::PairWelcome,
            [slot, welcome].concat(),
        )
        .await;
        let checked = checked.await.unwrap();
        assert_eq!(checked["pair-words"]["words"], words);
        let locked = self
            .command(&new.id, Moment::now(), Request::Status)
            .lock(&self.keys.signing, &self.list)
            .unwrap()
            .to_bytes();
        let still_off = frame(&mut self.client, Kind::Command, locked).await;
        assert!(
            matches!(still_off, f if f == Frame::problem(Problem::MachineOff) || f == Frame::problem(Problem::ListChanged))
        );
        (new, json!({"pair-agree": {"ticket": ticket}}))
    }

    async fn change(&mut self, edit: Edit<'_>) {
        let change = self.list.change(&self.keys.signing, edit).unwrap();
        ok(&mut self.client, Kind::Change, change.to_bytes()).await;
        self.saved.apply(&change.to_bytes()).unwrap();
        self.list = self
            .list
            .follow(
                &self.keys,
                &self.saved.view(self.keys.id().signer, self.list.number()),
                Some(&change),
            )
            .unwrap()
            .list;
    }

    async fn reconnect(&mut self, address: &ServerAddress) {
        self.client = Client::connect(address, &self.keys.signing).await.unwrap();
    }

    fn command(&self, machine: &Id, sent: Moment, request: Request) -> Order {
        Order {
            id: Id::random(),
            to: machine.clone(),
            from: self.keys.id().signer,
            sent,
            lifetime_seconds: 30,
            request,
        }
    }

    async fn send(&mut self, order: &Order) -> Reply {
        let route = self.dispatch(order).await;
        timeout(WAIT, self.answer(order, &route)).await.unwrap()
    }

    async fn dispatch(&mut self, order: &Order) -> Vec<u8> {
        let locked = order
            .lock(&self.keys.signing, &self.list)
            .unwrap()
            .to_bytes();
        ok(&mut self.client, Kind::Command, locked).await
    }

    async fn answer(&mut self, order: &Order, route: &[u8]) -> Reply {
        loop {
            let reply = self.client.receive().await.unwrap();
            if reply.kind != Kind::ForwardAnswer {
                continue;
            }
            assert_eq!(&reply.body[..16], route);
            return LockedAnswer::from_bytes(&reply.body[16..])
                .open(&self.keys.lock, &self.list, &order.to, &order.id)
                .unwrap()
                .reply;
        }
    }

    async fn order(&mut self, machine: &Id, request: Request) -> Reply {
        let order = self.command(machine, Moment::now(), request);
        self.send(&order).await
    }

    async fn ready(&mut self, machine: &Id) {
        timeout(WAIT, async {
            loop {
                let command = self.command(machine, Moment::now(), Request::Status);
                let bytes = command
                    .lock(&self.keys.signing, &self.list)
                    .unwrap()
                    .to_bytes();
                let reply = frame(&mut self.client, Kind::Command, bytes).await;
                if reply.kind == Kind::Ok {
                    assert!(matches!(
                        self.answer(&command, &reply.body).await,
                        Reply::Status(_)
                    ));
                    break;
                }
                assert!(
                    reply == Frame::problem(Problem::MachineOff)
                        || reply == Frame::problem(Problem::ListChanged)
                );
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn session_info(&mut self, machine: &Id, session: &Id) -> Option<SessionInfo> {
        let place = [machine.as_str().as_bytes(), session.as_str().as_bytes()].concat();
        let state = frame(&mut self.client, Kind::SessionState, place.clone()).await;
        if state == Frame::problem(Problem::Missing) || state == Frame::problem(Problem::Deleted) {
            return None;
        }
        assert_eq!(state.kind, Kind::Data);
        let keys = self.session_keys(machine, session, &place).await;
        let info = SealedEntry::from_bytes(&state.body).unwrap();
        Some(serde_json::from_slice(&keys.open_info(&info, &mut None).unwrap()).unwrap())
    }

    async fn session_keys(&mut self, machine: &Id, session: &Id, place: &[u8]) -> SessionKeys {
        let data = frame(&mut self.client, Kind::Envelopes, place).await;
        assert_eq!(data.kind, Kind::Data);
        let mut page = Page::read(&data.body).unwrap();
        let mut envelopes = Vec::new();
        while let Some(row) = page.next_row().unwrap() {
            envelopes.push(SessionEnvelope::from_bytes(row).unwrap());
        }
        SessionKeys::new(&self.list, machine, session, &envelopes).unwrap()
    }

    async fn entries(&mut self, machine: &Id, session: &Id, after: u64) -> Vec<Entry> {
        let place = [machine.as_str().as_bytes(), session.as_str().as_bytes()].concat();
        let data = frame(
            &mut self.client,
            Kind::Entries,
            [&place, after.to_be_bytes().as_slice()].concat(),
        )
        .await;
        assert_eq!(data.kind, Kind::Data);
        let keys = self.session_keys(machine, session, &place).await;
        let mut page = Page::read(&data.body).unwrap();
        let mut entries = Vec::new();
        for number in after + 1.. {
            let Some(row) = page.next_row().unwrap() else {
                break;
            };
            let entry = SealedEntry::from_bytes(row).unwrap();
            entries.push(
                serde_json::from_slice(&keys.open_entry(&entry, number, &mut None).unwrap())
                    .unwrap(),
            );
        }
        entries
    }
}

#[tokio::test]
async fn the_daemon_saves_rotated_door_keys_online_and_after_restart() {
    let mut machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let db = machine.folder().join("private/daemon.db");
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    device.pair(&socket, &address).await;

    let local_line = async |command: &str| {
        let socket = UnixStream::connect(folder.path().join("server.sock"))
            .await
            .unwrap();
        let mut reader = BufReader::new(socket);
        reader
            .get_mut()
            .write_all(command.as_bytes())
            .await
            .unwrap();
        let mut text = String::new();
        timeout(WAIT, reader.read_line(&mut text))
            .await
            .unwrap()
            .unwrap();
        text
    };
    let saved = async |expected: &ServerAddress| {
        timeout(WAIT, async {
            loop {
                let db = rusqlite::Connection::open(&db).unwrap();
                let got: String = db
                    .query_row("SELECT server FROM remote_pairing", [], |row| row.get(0))
                    .unwrap();
                if got.parse::<ServerAddress>().unwrap() == *expected {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };

    assert!(local_line("new-door-key\n").await.starts_with("Saved."));
    let online_address = local_line("address\n").await.trim_end().parse().unwrap();
    saved(&online_address).await;
    machine.kill();
    assert!(local_line("new-door-key\n").await.starts_with("Saved."));
    let offline_address = local_line("address\n").await.trim_end().parse().unwrap();
    saved(&online_address).await;
    machine.start();
    online(&socket).await;
    saved(&offline_address).await;
    assert!(
        Client::connect(&address, &essorun_core::keys::SigningKey::random())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn approved_pairing_commands_and_copies_survive_a_daemon_restart() {
    let mut machine = Machine::new();
    let rules = machine.home().join("fake-codex-rules.json");
    machine.set_agent_behind(&format!(
        "if [ -n \"$CODEX_CONFIG\" ]; then printf '%s' \"$CODEX_CONFIG\" > '{}'; fi\nexec \"$@\"",
        rules.display()
    ));
    machine.start();
    machine.add_project();
    let socket = machine.folder().join("private/daemon.sock");
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let session = Id::random();
    let order = device.command(
        &daemon,
        Moment::now(),
        Request::Start(essorun_core::api::NewSession {
            id: session.clone(),
            project: "my-app".into(),
            agent: "codex".into(),
            message: PRIVATE_TEXT.into(),
            files: Vec::new(),
            new_worktree: false,
            settings: Default::default(),
            permission: None,
        }),
    );
    assert!(matches!(device.send(&order).await, Reply::Session(_)));
    timeout(WAIT, async {
        while machine.messages().len() != 1 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    machine.kill();
    machine.start();
    timeout(WAIT, async {
        while local(&socket, json!("status")).await["status"]["server"]["connected"] != true {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let Reply::Problem(repeated) = device.send(&order).await else {
        panic!("command ran twice")
    };
    assert!(repeated.to_string().contains("already received"));
    let late = device.command(&daemon, Moment(Moment::now().0 - 31_000), Request::Status);
    let Reply::Problem(late) = device.send(&late).await else {
        panic!("late command ran")
    };
    assert!(late.to_string().contains("too late"));
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);
    let inventory = daemon.as_str().as_bytes().to_vec();
    timeout(WAIT, async {
        loop {
            let reply = frame(&mut device.client, Kind::Inventory, inventory.clone()).await;
            if reply.kind == Kind::Data
                && reply
                    .body
                    .windows(16)
                    .any(|bytes| bytes == session.as_str().as_bytes())
            {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!machine.log().contains(PRIVATE_TEXT));
    let private = machine.folder().join("private");
    assert_eq!(
        std::fs::metadata(&private).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for name in ["daemon.db", "daemon.db-wal", "daemon.db-shm"] {
        let file = std::fs::metadata(private.join(name)).unwrap();
        assert_eq!(file.permissions().mode() & 0o077, 0, "{name}");
    }
    let codex: Value = serde_json::from_slice(&std::fs::read(rules).unwrap()).unwrap();
    let path = private.to_str().unwrap();
    assert_eq!(codex["permissions"]["essorun"]["filesystem"][path], "deny");
    let mut claude = machine.new_session("say sandbox check");
    claude.agent = "claude-code".into();
    let claude_id = claude.id.clone();
    assert!(matches!(
        device.order(&daemon, Request::Start(claude)).await,
        Reply::Session(_)
    ));
    machine.wait_for(&claude_id, SessionState::Ready);
    assert!(std::fs::read_dir(machine.fake()).unwrap().any(|entry| {
        let file = entry.unwrap().path();
        let Ok(raw) = std::fs::read(file) else {
            return false;
        };
        let Ok(state) = serde_json::from_slice::<Value>(&raw) else {
            return false;
        };
        state["meta"]["claudeCode"]["options"]["settings"]["sandbox"]["filesystem"]["denyRead"]
            .as_array()
            .is_some_and(|paths| paths.contains(&json!(path)))
    }));
}

#[tokio::test]
async fn a_device_can_start_a_job_answer_its_question_and_cancel() {
    let machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let job = super::jobs::job("ask may I work\nwait 60000");
    let id = job.id.clone();
    assert!(matches!(
        device.order(&daemon, Request::AddJob(job)).await,
        Reply::Job(_)
    ));
    let run = Id::random();
    let order = device.command(
        &daemon,
        Moment::now(),
        Request::RunJob {
            id: run.clone(),
            job: id.clone(),
        },
    );
    assert!(matches!(device.send(&order).await, Reply::Run(_)));
    let question = machine.wait_for_question(&run);
    assert_eq!(
        device
            .order(
                &daemon,
                Request::Answer {
                    session: run.clone(),
                    question,
                    choice: "yes".into(),
                }
            )
            .await,
        Reply::Done
    );
    assert_eq!(
        device
            .order(
                &daemon,
                Request::Cancel {
                    session: run.clone()
                }
            )
            .await,
        Reply::Done
    );
    assert!(matches!(device.send(&order).await, Reply::Problem(_)));
    assert_eq!(machine.messages().len(), 1);
    assert!(matches!(
        device.order(&daemon, Request::Projects).await,
        Reply::Projects(_)
    ));
    assert_eq!(
        device
            .order(
                &daemon,
                Request::ChangeProject(essorun_core::api::ChangeProject {
                    project: "my-app".into(),
                    check: essorun_core::api::Edit::Set("test".into()),
                    ..Default::default()
                })
            )
            .await,
        Reply::Problem(essorun_core::api::Problem::NotApplied {
            text: "manage project folders on the machine that owns them".into()
        })
    );
    assert!(matches!(
        device
            .order(
                &daemon,
                Request::Runs {
                    job: id,
                    before: None,
                    most: 10
                }
            )
            .await,
        Reply::Runs(_)
    ));
    let ended = eventually("the run is interrupted", || {
        let info = machine.ask(Request::Jobs);
        let Reply::Jobs(jobs) = info else {
            panic!("no jobs")
        };
        jobs[0].unseen.first().and_then(|run| run.ended)
    });
    let see = Request::SeeRun {
        run: run.clone(),
        ended,
    };
    assert_eq!(device.order(&daemon, see).await, Reply::Done);
    let Reply::Jobs(jobs) = device.order(&daemon, Request::Jobs).await else {
        panic!("no jobs")
    };
    assert!(jobs[0].last_runs[0].seen);
    for request in [
        Request::Read {
            session: run.clone(),
            after: 0,
            most: 10,
        },
        Request::Follow {
            session: run,
            after: 0,
        },
        Request::Sessions { archived: false },
    ] {
        let Reply::Problem(reason) = device.order(&daemon, request).await else {
            panic!("read through command")
        };
        assert!(reason.to_string().contains("locked session copy"));
    }
}

#[tokio::test]
async fn move_from_a_legacy_address_keeps_the_pairing_and_history() {
    let mut machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let path = machine.folder().join("private/daemon.db");
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let mut device = Device::start(&address, folder.path()).await;
    let daemon = device.pair(&socket, &address).await;
    let session = machine.start_session(PRIVATE_TEXT);
    machine.wait_for(&session, SessionState::Ready);
    timeout(WAIT, async {
        while device.session_info(&daemon, &session).await.is_none() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    machine.kill();
    let legacy = address.without_keys().to_string();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE remote_pairing SET server = ?1", [&legacy])
            .unwrap();
    }
    machine.start();
    let status = timeout(WAIT, async {
        loop {
            let status = local(&socket, json!("status")).await;
            if status["status"]["warnings"]
                .to_string()
                .contains("full server line")
            {
                break status;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let shown = status["status"]["warnings"].to_string();
    assert!(shown.contains("essorun move"), "{shown}");
    assert!(shown.contains("pairing and history"), "{shown}");
    assert_eq!(status["status"]["server"]["connected"], false);
    let db = rusqlite::Connection::open(&path).unwrap();
    let saved: String = db
        .query_row("SELECT server FROM remote_pairing", [], |row| row.get(0))
        .unwrap();
    assert_eq!(saved, legacy);
    drop(db);

    let current = local(&socket, json!("move-source")).await;
    let source = &current["move-source"]["source"];
    assert_eq!(source["endpoint"], legacy);
    assert!(source["pin"].is_null());
    assert_eq!(
        local(
            &socket,
            json!({"move": {"source": source, "server": &address}})
        )
        .await,
        json!("done")
    );
    online(&socket).await;
    assert!(device.session_info(&daemon, &session).await.is_some());
    assert_eq!(machine.messages(), [PRIVATE_TEXT]);
}

#[tokio::test]
async fn a_stale_line_is_explained_in_pair_and_daemon_status() {
    let mut machine = Machine::running();
    let socket = machine.folder().join("private/daemon.sock");
    let path = machine.folder().join("private/daemon.db");
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let other = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, address) = address(folder.path()).await;
    let (_other, target) = self::address(other.path()).await;
    let pin = target.require_keys().unwrap().0;
    let stale = target.with_keys(pin, essorun_core::address::DoorKey::random());
    let reply = local(&socket, json!({"pair-start": {"server": &stale}}))
        .await
        .to_string();
    assert!(reply.contains("The server refused this login"), "{reply}");
    assert!(reply.contains("essorun-server address"), "{reply}");
    assert!(!reply.contains("https://"), "{reply}");

    let mut device = Device::start(&address, folder.path()).await;
    device.pair(&socket, &address).await;
    machine.kill();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE remote_pairing SET server = ?1",
            [stale.to_secret_text().as_str()],
        )
        .unwrap();
    }
    machine.start();
    let warning = timeout(WAIT, async {
        loop {
            let status = local(&socket, json!("status")).await;
            let warning = status["status"]["warnings"].to_string();
            if warning.contains("The server refused this login") {
                break warning;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(warning.contains("essorun-server address"), "{warning}");
    assert!(!warning.contains("https://"), "{warning}");
}
