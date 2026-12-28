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
    net::{TcpListener, TcpStream, UnixStream},
    task::{JoinHandle, JoinSet},
};

use super::{Computer, Id, RemoteMachine, wire};
use crate::computer::StartMode;

pub(super) struct Fixture {
    pub(super) remote: RemoteMachine,
    list: DeviceList,
    pub(super) writer: Client,
    keys: DeviceKeys,
    address: SocketAddr,
    _folders: tempfile::TempDir,
    server: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    pub(super) async fn start() -> Self {
        let folders = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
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
        assert!(line.starts_with("Waiting"));
        let mut owner = Computer::open(folders.path().join("computer")).unwrap();
        let draft = owner
            .prepare_start(address, Name::new("Reader").unwrap(), StartMode::First)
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
        let mut writer = Client::connect(address, &keys.signing).await.unwrap();
        wire::write(
            &mut writer,
            Frame::new(Kind::Confirm, list.confirm(&machine.id, &keys.signing)),
        )
        .await
        .unwrap();
        Self {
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
    address: SocketAddr,
    delay: Duration,
    drop_entry: Option<u64>,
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
                    peers.spawn(async move {
                        let (from_client, to_client) = client.into_split();
                        let (from_server, to_server) = TcpStream::connect(address).await.unwrap().into_split();
                        tokio::select! {
                            _ = forward(from_client, to_server, delay, None) => {},
                            _ = forward(from_server, to_client, delay, drop_entry) => {},
                        }
                    });
                }
                _ = peers.join_next(), if !peers.is_empty() => {},
            }
        }
    });
    (relay, task)
}

async fn forward(
    read: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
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
    let (relay, task) = relay(fixture.address, Duration::from_millis(60), None).await;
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
    let (relay, task) = relay(fixture.address, Duration::ZERO, Some(2)).await;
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
