//! Real-server fixtures. The measured relay delays both directions and keeps
//! the usual login proof for the address of the server.

use std::{
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

use essorun_connection::{Client, Frame, Kind, Reader, State, write};
use essorun_core::{
    api::{Entry, Item, Moment, SessionInfo, SessionState},
    devices::{DeviceList, Edit, Kind as MemberKind, Known},
    entry::{Kind as EntryKind, SealedEntry},
    envelope::SessionKey,
    keys::DeviceKeys,
    name::Name,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixStream},
    task::{JoinHandle, JoinSet},
};

use super::{Computer, Id, RemoteMachine, wire};
use crate::{Error, Failure, computer::StartMode};

pub(super) struct Fixture {
    #[cfg(target_os = "macos")]
    _scope: crate::computer::TestKeychainGuard,
    #[cfg(target_os = "macos")]
    _keychain: crate::computer::TestKeychain,
    pub(super) remote: RemoteMachine,
    list: DeviceList,
    pub(super) writer: Client,
    keys: DeviceKeys,
    address: essorun_core::address::ServerAddress,
    _folders: tempfile::TempDir,
    server: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    pub(super) async fn start() -> Self {
        let folders = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        #[cfg(target_os = "macos")]
        let keychain = crate::computer::TestKeychain::new(folders.path()).unwrap();
        #[cfg(target_os = "macos")]
        let scope = crate::computer::use_test_keychain(keychain.path());
        let server_folder = folders.path().join("server");
        let server =
            essorun_server::Server::bind(essorun_server::Config::for_tests(&server_folder))
                .await
                .unwrap();
        let address = server.address().unwrap();
        let server = tokio::spawn(server.run());
        let mut admin = BufReader::new(
            UnixStream::connect(server_folder.join("server.sock"))
                .await
                .unwrap(),
        );
        admin.get_mut().write_all(b"first-start\n").await.unwrap();
        let mut line = String::new();
        admin.read_line(&mut line).await.unwrap();
        line.clear();
        admin.read_line(&mut line).await.unwrap();
        let code = essorun_core::pairing::StartCode::from_text(
            line.trim().strip_prefix("Start code: ").unwrap(),
        )
        .unwrap();
        line.clear();
        admin.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("Waiting"));
        let mut owner = Computer::open(folders.path().join("computer")).unwrap();
        let draft = owner
            .prepare_start(
                &address,
                Name::new("Reader").unwrap(),
                StartMode::First,
                &code,
            )
            .await
            .unwrap();
        let words = draft.words();
        let answers = draft
            .positions()
            .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
        let (result, ()) = tokio::join!(owner.start(draft.check(answers).unwrap()), async {
            for _ in 0..2 {
                line.clear();
                assert_ne!(admin.read_line(&mut line).await.unwrap(), 0);
            }
            admin.get_mut().write_all(b"yes\n").await.unwrap();
        });
        result.unwrap();
        let keys = DeviceKeys::random();
        let machine = Known {
            id: Id::random(),
            name: Name::new("Builder").unwrap(),
            device: keys.id(),
            kind: MemberKind::Machine,
        };
        let mut current = owner.read_current().await.unwrap();
        let change = current
            .list
            .change(&current.keys.signing, Edit::Add(&machine))
            .unwrap();
        wire::write(
            &mut current.peer,
            Frame::new(Kind::Change, change.to_bytes()),
        )
        .await
        .unwrap();
        let list = owner.read_current().await.unwrap().list;
        let remote = owner.machine("Builder").await.unwrap();
        let mut writer = Client::connect(&address, &keys.signing).await.unwrap();
        wire::write(
            &mut writer,
            Frame::new(Kind::Confirm, list.confirm(&machine.id, &keys.signing)),
        )
        .await
        .unwrap();
        Self {
            #[cfg(target_os = "macos")]
            _scope: scope,
            #[cfg(target_os = "macos")]
            _keychain: keychain,
            remote,
            list,
            writer,
            keys,
            address,
            _folders: folders,
            server,
        }
    }

    pub(super) async fn session(&mut self, title: &str, entries: u64) -> Id {
        self.seed(title, entries, false).await
    }

    async fn seed(&mut self, title: &str, entries: u64, wrong_place: bool) -> Id {
        let id = Id::random();
        let key = SessionKey::new(&self.list, &id, &self.keys.signing).unwrap();
        wire::write(
            &mut self.writer,
            Frame::new(Kind::Envelope, key.envelope().to_bytes()),
        )
        .await
        .unwrap();
        let now = Moment::now();
        for number in 1..=entries {
            let entry = Entry {
                number,
                at: now,
                item: Item::User {
                    text: format!("Entry {number}"),
                    files: Vec::new(),
                },
            };
            self.send(&key, EntryKind::Entry, number, &entry).await;
        }
        let info = SessionInfo {
            queue: Default::default(),
            id: if wrong_place {
                Id::random()
            } else {
                id.clone()
            },
            title: title.into(),
            project: "example".into(),
            agent: "codex".into(),
            state: SessionState::Ready,
            archived: false,
            created: now,
            changed: now,
            branch: "main".into(),
            workspace: "workspace".into(),
            new_worktree: true,
            run: None,
            newest: entries,
            settings: Default::default(),
            permission: None,
        };
        self.send(&key, EntryKind::Info, 1, &info).await;
        id
    }

    async fn send(
        &mut self,
        key: &SessionKey,
        kind: EntryKind,
        number: u64,
        value: &impl serde::Serialize,
    ) {
        let sealed = SealedEntry::lock(
            key,
            kind,
            number,
            &serde_json::to_vec(value).unwrap(),
            &self.list,
            &self.keys.signing,
        )
        .unwrap();
        wire::write(&mut self.writer, Frame::new(Kind::Entry, sealed.to_bytes()))
            .await
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn relay(
    folder: std::path::PathBuf,
    address: SocketAddr,
    delay: Duration,
    drop_entry: Option<u64>,
    mut refusals: usize,
) -> (SocketAddr, JoinHandle<()>) {
    let listen = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let relay = listen.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut peers = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listen.accept() => {
                    let (client, _) = accepted.unwrap();
                    if refusals > 0 {
                        refusals -= 1;
                        continue;
                    }
                    let folder = folder.clone();
                    peers.spawn(async move {
                        let _ = essorun_server::test_frames::relay(&folder, client, address, async move |client, server| {
                        let (from_client, to_client) = client.into_split();
                        let (from_server, to_server) = server.into_split();
                        tokio::select! {
                            _ = forward(from_client, to_server, delay, None) => {},
                            _ = forward(from_server, to_client, delay, drop_entry) => {},
                        }
                        }).await;
                    });
                }
                _ = peers.join_next(), if !peers.is_empty() => {},
            }
        }
    });
    (relay, task)
}

async fn forward(
    read: tokio::net::unix::OwnedReadHalf,
    mut to: tokio::net::unix::OwnedWriteHalf,
    delay: Duration,
    drop_entry: Option<u64>,
) {
    let mut read = Reader::new(read);
    while let Ok(mut frame) = read.read(State::Member).await {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Some(number) = drop_entry
            && frame.kind == Kind::Data
            && let Ok(mut page) = essorun_connection::Page::read(&frame.body)
        {
            let mut plain = vec![u8::from(page.more)];
            let mut dropped = false;
            while let Ok(Some(row)) = page.next_row() {
                if SealedEntry::from_bytes(row)
                    .is_ok_and(|entry| entry.kind == EntryKind::Entry && entry.number == number)
                {
                    dropped = true;
                } else {
                    essorun_connection::put_part(&mut plain, row);
                }
            }
            if dropped {
                frame.body = plain;
            }
        }
        if write(&mut to, &frame).await.is_err() {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "deliberate 60 ms each way, run explicitly for the timing comparison"]
async fn inventory_latency() {
    let mut fixture = Fixture::start().await;
    let target = fixture.session("Wanted", 0).await;
    for _ in 1..200 {
        fixture.session("Other", 0).await;
    }
    let (relay, task) = relay(
        fixture._folders.path().join("server"),
        fixture.address.socket().unwrap(),
        Duration::from_millis(60),
        None,
        0,
    )
    .await;
    wire::TEST_RELAY
        .scope(relay, async {
            let started = Instant::now();
            let listing = fixture.remote.sessions(false).await.unwrap();
            eprintln!("200-session list: {:?}", started.elapsed());
            assert_eq!(listing.sessions.len(), 200);
            assert!(listing.problems.is_empty());
            let started = Instant::now();
            let found = fixture
                .remote
                .sessions_beginning_with(target.short())
                .await
                .unwrap();
            eprintln!("200-session prefix lookup: {:?}", started.elapsed());
            assert_eq!(found.len(), 1);
        })
        .await;
    task.abort();
}

#[tokio::test]
async fn a_full_line_upgrades_an_old_saved_address_without_repairing() {
    let fixture = Fixture::start().await;
    let folder = fixture._folders.path().join("computer");
    let mut computer = Computer::open(folder).unwrap();
    let mut old = computer.vault.state.clone();
    let profile = old.active.as_mut().unwrap();
    let id = profile.id.clone();
    let signer = profile.keys().unwrap().id().signer;
    profile.address = profile.address.without_keys();
    profile.door_revision = 0;
    computer.vault.save(old).unwrap();

    assert!(matches!(
        computer.members().await,
        Err(super::ComputerError::KeysRequired(_))
    ));
    assert_eq!(computer.address(), Some(&fixture.address.without_keys()));
    let review = computer.review_address(&fixture.address).await.unwrap();
    assert!(review.same_list());
    computer.accept_address(review).unwrap();
    let current = computer.read_current().await.unwrap();
    assert_eq!(current.id, id);
    assert_eq!(current.keys.id().signer, signer);
    assert_eq!(computer.address(), Some(&fixture.address));
}

#[tokio::test]
async fn a_following_computer_cannot_save_a_door_update_from_before_a_move() {
    let fixture = Fixture::start().await;
    let base = fixture._folders.path().join("computer");
    let mut follower = Computer::open(&base).unwrap();
    let mut old = follower.read_current().await.unwrap();

    let mut moving = Computer::open(&base).unwrap();
    let (pin, door) = fixture.address.require_keys().unwrap();
    let port = fixture.address.socket().unwrap().port();
    let moved = format!("localhost:{port}")
        .parse::<essorun_core::address::ServerAddress>()
        .unwrap()
        .with_keys(*pin, door.clone());
    moving
        .move_to(&fixture.address, moved.clone())
        .await
        .unwrap();

    let socket = fixture._folders.path().join("server/server.sock");
    let mut admin = BufReader::new(UnixStream::connect(socket).await.unwrap());
    admin.write_all(b"new-door-key\n").await.unwrap();
    let mut answer = String::new();
    admin.read_line(&mut answer).await.unwrap();
    assert!(answer.starts_with("Saved."));
    tokio::time::timeout(Duration::from_secs(3), async {
        while old.peer.receive().await.unwrap().kind != Kind::DoorKey {}
    })
    .await
    .unwrap();
    assert!(matches!(
        follower.save_door(&old.id, old.address_generation, &old.peer),
        Err(super::ComputerError::StaleReview)
    ));
    moving.refresh().unwrap();
    assert_eq!(moving.address(), Some(&moved));
}

#[tokio::test]
async fn a_fresh_login_updates_the_door_after_its_saved_revision_is_rolled_back() {
    let fixture = Fixture::start().await;
    let mut computer = Computer::open(fixture._folders.path().join("computer")).unwrap();
    let mut saved = computer.vault.state.clone();
    let profile = saved.active.as_mut().unwrap();
    let (pin, _) = profile.address.require_keys().unwrap();
    profile.address = profile
        .address
        .clone()
        .with_keys(*pin, essorun_core::address::DoorKey::random());
    profile.door_revision += 1;
    computer.vault.save(saved).unwrap();

    computer.read_current().await.unwrap();
    assert_eq!(computer.address(), Some(&fixture.address));
}

#[tokio::test]
async fn one_bad_state_does_not_hide_other_sessions() {
    let mut fixture = Fixture::start().await;
    let good = fixture.session("Verified", 0).await;
    let bad = fixture.seed("Misplaced", 0, true).await;
    let copies = fixture.remote.sessions(false).await.unwrap();
    assert_eq!(copies.sessions.len(), 1);
    assert_eq!(copies.sessions[0].history.session.id, good);
    assert_eq!(copies.problems.len(), 1);
    assert_eq!(copies.problems[0].session, bad);
}

#[tokio::test]
async fn a_gap_preserves_the_entries_on_both_sides() {
    let mut fixture = Fixture::start().await;
    let session = fixture.session("With a gap", 3).await;
    let (relay, task) = relay(
        fixture._folders.path().join("server"),
        fixture.address.socket().unwrap(),
        Duration::ZERO,
        Some(2),
        0,
    )
    .await;
    let copy = wire::TEST_RELAY
        .scope(relay, fixture.remote.read(&session, 0, 3))
        .await
        .unwrap();
    assert_eq!(
        copy.history
            .entries
            .iter()
            .map(|entry| entry.number)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(copy.gaps, [super::HistoryGap { first: 2, last: 2 }]);
    task.abort();
}

#[tokio::test]
async fn unavailable_server_is_reconnected_before_one_command_is_sent() {
    use essorun_core::{
        api::{Reply, Request},
        command::{Answer, LockedCommand, SeenInMemory},
    };

    let mut fixture = Fixture::start().await;
    let (relay, task) = relay(
        fixture._folders.path().join("server"),
        fixture.address.socket().unwrap(),
        Duration::ZERO,
        None,
        2,
    )
    .await;
    let session = Id::random();
    let request = Request::Cancel { session };
    let mut events = Vec::new();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            wire::TEST_RELAY.scope(
                relay,
                fixture
                    .remote
                    .ask_with_progress(&request, |event| events.push(event))
            ),
            async {
                let frame = loop {
                    let frame = fixture.writer.receive().await.unwrap();
                    if frame.kind == Kind::ForwardCommand {
                        break frame;
                    }
                };
                let command = LockedCommand::from_bytes(&frame.body[16..])
                    .unwrap()
                    .open(
                        &fixture.keys,
                        fixture.remote.id(),
                        &fixture.list,
                        Moment::now(),
                        &mut SeenInMemory::default(),
                    )
                    .unwrap();
                assert_eq!(command.request, request);
                let answer = Answer {
                    command: command.id,
                    reply: Reply::Done,
                }
                .lock(&fixture.keys.signing, &fixture.list, command.from)
                .unwrap()
                .to_bytes();
                let body = [&frame.body[..16], answer.as_slice()].concat();
                wire::write(&mut fixture.writer, Frame::new(Kind::Answer, body))
                    .await
                    .unwrap();
            },
        )
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), Reply::Done);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, super::CommandProgress::Sending { .. }))
            .count(),
        1
    );
    task.abort();
}

#[tokio::test]
async fn missing_lookup_keeps_a_message_for_one_later_delivery() {
    use essorun_core::{
        api::{Reply, Request},
        command::{Answer, LockedCommand, SeenInMemory},
    };

    let mut fixture = Fixture::start().await;
    let mut computer = fixture.remote.computer().unwrap();
    let mut state = computer.vault.state.clone();
    let (pin, door) = fixture.address.require_keys().unwrap();
    let socket = fixture.address.socket().unwrap();
    state.active.as_mut().unwrap().address = format!("relay.example:{}", socket.port())
        .parse::<essorun_core::address::ServerAddress>()
        .unwrap()
        .with_keys(*pin, door.clone());
    computer.vault.save(state).unwrap();
    let id = Id::random();
    let request = Request::Say {
        id: id.clone(),
        session: Id::random(),
        text: "saved during lookup".into(),
        files: Vec::new(),
        queue: false,
    };
    let remote = wire::TEST_LOOKUP
        .scope(None, async {
            let remote = computer.machine("Builder").await.unwrap();
            let result = remote.ask_with_progress(&request, |_| {}).await;
            assert!(matches!(result, Err(Error::NotSent(Failure::Lookup(_)))));
            assert_eq!(remote.pending(&id).unwrap(), std::slice::from_ref(&request));
            remote
        })
        .await;
    // The fake lookup now points to the fixture's numeric endpoint.
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            wire::TEST_LOOKUP.scope(Some(socket), remote.retry(&id)),
            async {
                let frame = loop {
                    let frame = fixture.writer.receive().await.unwrap();
                    if frame.kind == Kind::ForwardCommand {
                        break frame;
                    }
                };
                let command = LockedCommand::from_bytes(&frame.body[16..])
                    .unwrap()
                    .open(
                        &fixture.keys,
                        remote.id(),
                        &fixture.list,
                        Moment::now(),
                        &mut SeenInMemory::default(),
                    )
                    .unwrap();
                assert_eq!(command.request, request);
                let answer = Answer {
                    command: command.id,
                    reply: Reply::Done,
                }
                .lock(&fixture.keys.signing, &fixture.list, command.from)
                .unwrap()
                .to_bytes();
                wire::write(
                    &mut fixture.writer,
                    Frame::new(
                        Kind::Answer,
                        [&frame.body[..16], answer.as_slice()].concat(),
                    ),
                )
                .await
                .unwrap();
            }
        )
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), Reply::Done);
    assert!(remote.pending(&id).unwrap().is_empty());
    assert!(
        tokio::time::timeout(Duration::from_millis(100), async {
            while fixture.writer.receive().await.unwrap().kind != Kind::ForwardCommand {}
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn recovery_words_are_reported_unused_if_the_server_cannot_be_reached() {
    use essorun_core::recovery::RecoveryKey;
    let fixture = Fixture::start().await;
    let mut computer = fixture.remote.computer().unwrap();
    let no_relay = SocketAddr::from(([127, 0, 0, 1], 0));
    let words = crate::computer::CheckedRecovery(RecoveryKey::random());
    let error = wire::TEST_RELAY
        .scope(no_relay, computer.new_words(words))
        .await
        .unwrap_err();
    assert!(matches!(error, super::ComputerError::WordsNotApplied(_)));
}

#[tokio::test]
async fn the_lifetime_ends_waiting_only_if_the_machine_connection_changed() {
    use essorun_core::{
        api::{CommandOutcome, Problem, Reply, Request},
        command::{Answer, Command},
    };
    use tokio::time::{Instant, sleep, timeout};

    let outcomes = [CommandOutcome::Repeated, CommandOutcome::AnswerTooLarge];
    for reply in [None, Some(Reply::Done)]
        .into_iter()
        .chain(outcomes.map(|outcome| {
            Some(Reply::Problem(Problem::with_outcome(
                outcome,
                "check the machine",
            )))
        }))
    {
        let mut fixture = Fixture::start().await;
        let mut computer = fixture.remote.computer().unwrap();
        let mut current = fixture.remote.connect(&mut computer).await.unwrap();
        let order = Command {
            id: Id::random(),
            from: current.keys.id().signer,
            to: fixture.remote.id().clone(),
            sent: Moment::now(),
            lifetime_seconds: super::LIFETIME,
            request: Request::Status,
        };
        let saved = fixture
            .remote
            .save_request(&computer, &order.request, false)
            .unwrap();
        let body = order
            .lock(&current.keys.signing, &current.list)
            .unwrap()
            .to_bytes();
        let sent = Instant::now() - Duration::from_secs(u64::from(super::LIFETIME));
        let (result, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                fixture
                    .remote
                    .answer(&mut current, &order, body, &saved, sent),
                async {
                    let frame = loop {
                        let frame = fixture.writer.receive().await.unwrap();
                        if frame.kind == Kind::ForwardCommand {
                            break frame;
                        }
                    };
                    if let Some(reply) = reply.clone() {
                        sleep(Duration::from_millis(40)).await;
                        let answer = Answer {
                            command: order.id.clone(),
                            reply,
                        }
                        .lock(&fixture.keys.signing, &fixture.list, order.from)
                        .unwrap()
                        .to_bytes();
                        let body = [&frame.body[..16], answer.as_slice()].concat();
                        wire::write(&mut fixture.writer, Frame::new(Kind::Answer, body))
                            .await
                            .unwrap();
                    } else {
                        let other = DeviceKeys::random();
                        let unused = Client::connect(&fixture.address, &other.signing)
                            .await
                            .unwrap();
                        drop(std::mem::replace(&mut fixture.writer, unused));
                    }
                },
            )
        })
        .await
        .unwrap();
        match reply {
            None => assert!(matches!(
                result,
                Err(Error::Uncertain(Failure::NoAnswer(_)))
            )),
            Some(Reply::Problem(expected)) => assert!(matches!(
                result, Err(Error::Uncertain(Failure::Refused(problem))) if problem == expected
            )),
            Some(reply) => assert_eq!(result.unwrap(), reply),
        }
    }
}

#[tokio::test]
async fn history_command_and_follower_survive_a_refused_login() {
    let mut fixture = Fixture::start().await;
    let session = fixture.session("Wanted", 1).await;
    let mut computer = fixture.remote.computer().unwrap();
    let keys = computer
        .vault
        .state
        .active
        .as_ref()
        .unwrap()
        .keys()
        .unwrap();
    let mut held = Vec::new();
    for _ in 0..32 {
        held.push(
            Client::connect_retry(&fixture.address, &keys.signing, 5)
                .await
                .unwrap(),
        );
    }
    let error = Client::connect(&fixture.address, &keys.signing)
        .await
        .err()
        .unwrap();
    assert_eq!(error.to_string(), essorun_connection::Problem::Busy.text());
    assert_eq!(
        computer.history_machine("Builder").await.unwrap().id(),
        fixture.remote.id()
    );

    let mut feed = fixture.remote.follow(&session, 0).await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), feed.next_event())
            .await
            .unwrap(),
        Some(Ok(super::RemoteEvent::Reconnecting(None)))
    ));
    let command = fixture.remote.connect_before_sending(&mut computer);
    tokio::pin!(command);
    tokio::select! {
        result = &mut command => panic!("command stopped waiting: {:?}", result.err()),
        _ = tokio::time::sleep(Duration::from_millis(600)) => {}
    }
    // A follower needs two connections. Free one more for the command.
    held.truncate(29);
    let read = async {
        let copy = feed.next().await.expect("the follower ended").unwrap();
        assert_eq!(copy.history.session.id, session);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(command, read)
    })
    .await
    .unwrap();
    assert!(result.is_ok(), "{:?}", result.err());
}

#[tokio::test]
async fn a_refused_login_keeps_saved_history_and_explains_the_retry_once() {
    let mut fixture = Fixture::start().await;
    let session = fixture.session("Wanted", 1).await;
    let folder = fixture._folders.path().join("other");
    let other = essorun_server::Server::bind(essorun_server::Config::for_tests(&folder))
        .await
        .unwrap();
    let address = other.address().unwrap();
    let pin = address.require_keys().unwrap().0;
    let task = tokio::spawn(other.run());
    let mut computer = fixture.remote.computer().unwrap();
    let mut next = computer.vault.state.clone();
    next.active.as_mut().unwrap().address =
        address.with_keys(pin, essorun_core::address::DoorKey::random());
    computer.vault.save(next).unwrap();
    assert!(matches!(
        computer.members().await,
        Err(super::ComputerError::LoginRefused(_))
    ));
    assert_eq!(
        computer.history_machine("Builder").await.unwrap().id(),
        fixture.remote.id()
    );

    let mut follow = fixture.remote.follow(&session, 0).await.unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), follow.next_event())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let super::RemoteEvent::Reconnecting(Some(reason)) = event else {
        panic!("expected a reason for retrying, got {event:?}");
    };
    assert_eq!(reason, essorun_connection::Error::LoginRefused.to_string());
    let quiet = tokio::time::timeout(Duration::from_secs(8), follow.next_event());
    tokio::select! {
        biased;
        event = quiet => panic!("the follower reported again or stopped: {event:?}"),
        () = async {
            loop {
                use tokio::io::AsyncReadExt;
                let mut local = UnixStream::connect(folder.join("server.sock")).await.unwrap();
                local.write_all(b"status\n").await.unwrap();
                let mut status = String::new();
                local.read_to_string(&mut status).await.unwrap();
                // Two direct logins above, then three attempts by the follower.
                if status.contains("Without a valid door token: 5") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        } => {}
    }
    task.abort();
}

#[tokio::test]
async fn a_saved_say_keeps_its_original_queue_flag_on_retry() {
    use essorun_core::api::{Reply, Request};

    let fixture = Fixture::start().await;
    let id = Id::random();
    let mut request = Request::Say {
        id: id.clone(),
        session: Id::random(),
        text: "follow-up".into(),
        files: Vec::new(),
        queue: true,
    };
    fixture.remote.prepare(&request).unwrap();
    let original = request.clone();
    let Request::Say { queue, .. } = &mut request else {
        unreachable!();
    };
    *queue = false;
    let computer = fixture.remote.computer().unwrap();
    let saved = fixture
        .remote
        .save_request(&computer, &request, false)
        .unwrap();
    assert!(saved.matches_reply(&Reply::Queued {
        id: id.clone(),
        paused: false
    }));
    drop(saved);
    assert_eq!(fixture.remote.pending(&id).unwrap(), [original]);
    let Request::Say { text, .. } = &mut request else {
        unreachable!();
    };
    text.push('!');
    assert!(fixture.remote.prepare(&request).is_err());
}
