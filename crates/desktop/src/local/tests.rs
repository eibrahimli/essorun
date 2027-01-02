use super::*;
use essorun_core::api::{Item, Moment, News as WireNews, SessionInfo, SessionState, Status};
use std::time::Duration;
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    time::timeout,
};

fn socket() -> (TempDir, Local, UnixListener) {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let socket = folder.path().join("line.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    (folder, Local::new(Line::new(socket)).unwrap(), listener)
}

async fn read(listener: &UnixListener, expected: Request) -> UnixStream {
    let (socket, _) = timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), expected);
    reader.into_inner()
}

async fn send(socket: &mut UnixStream, reply: Reply) {
    let mut bytes = serde_json::to_vec(&reply).unwrap();
    bytes.push(b'\n');
    socket.write_all(&bytes).await.unwrap();
}

async fn closes(mut socket: UnixStream) {
    let read = timeout(Duration::from_secs(5), socket.read(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read, 0);
}

fn status(version: &str) -> Status {
    Status {
        version: version.into(),
        agents: Vec::new(),
        sessions_working: 0,
        sessions_open: 0,
        warnings: Vec::new(),
        server: None,
    }
}

#[tokio::test]
async fn tells_a_reply_a_refusal_and_a_broken_line_apart() {
    let (_folder, local, listener) = socket();
    let expected = Problem::Busy;
    let server = async {
        send(
            &mut read(&listener, Request::Projects).await,
            Reply::Projects(Vec::new()),
        )
        .await;
        send(
            &mut read(&listener, Request::Projects).await,
            Reply::Problem(expected.clone()),
        )
        .await;
        let mut socket = read(&listener, Request::Projects).await;
        socket.write_all(b"{\"projects\":").await.unwrap();
        drop(socket);
        let mut socket = read(&listener, Request::Projects).await;
        socket.write_all(b"\"unknown-reply\"\n").await.unwrap();
    };
    let client = async {
        assert_eq!(
            local.request(Request::Projects).await,
            Ok(Reply::Projects(Vec::new()))
        );
        assert_eq!(
            local.request(Request::Projects).await,
            Err(Failure::Refused(expected.clone()))
        );
        assert_eq!(
            local.request(Request::Projects).await,
            Err(Failure::NoAnswer)
        );
        assert_eq!(
            local.request(Request::Projects).await,
            Err(Failure::UnexpectedReply)
        );
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn offline_means_there_was_no_socket_to_send_to() {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    let local = Local::new(Line::new(folder.path().join("missing.sock"))).unwrap();
    assert_eq!(
        local.request(Request::Projects).await,
        Err(Failure::Offline)
    );
    assert!(matches!(
        local.watch().next().await,
        Some(Err(Failure::Offline))
    ));
}

#[test]
fn watch_only_offers_install_when_there_is_no_listener() {
    let open = |kind| {
        watch_open_failure(Error::NotSent(essorun_client::Failure::Offline(
            io::Error::from(kind),
        )))
    };
    assert_eq!(open(io::ErrorKind::NotFound), Failure::Offline);
    assert_eq!(open(io::ErrorKind::ConnectionRefused), Failure::Offline);
    assert!(matches!(
        open(io::ErrorKind::PermissionDenied),
        Failure::Refused(_)
    ));
    let older = watch_failure(essorun_client::Failure::Refused(Problem::other(
        "Essorun does not understand this request",
    )));
    assert!(Local::is_older(&older));
}

#[tokio::test]
async fn dropping_a_request_closes_the_socket_while_it_waits() {
    let (_folder, local, listener) = socket();
    let mut request = local.request(Request::Projects);
    let socket = tokio::select! {
        socket = read(&listener, Request::Projects) => socket,
        _ = &mut request => panic!("a reply before the server sent one"),
    };
    drop(request);
    closes(socket).await;
}

#[tokio::test]
async fn watch_delivers_the_snapshot_then_news_and_closes_on_drop() {
    let (_folder, local, listener) = socket();
    let mut watch = local.watch();
    let mut socket = read(&listener, Request::Watch).await;
    send(
        &mut socket,
        Reply::News(WireNews::Snapshot(status("first"))),
    )
    .await;
    send(&mut socket, Reply::News(WireNews::SnapshotDone)).await;
    send(&mut socket, Reply::News(WireNews::Status(status("later")))).await;
    let item = timeout(Duration::from_secs(5), watch.next()).await.unwrap();
    assert!(
        matches!(item, Some(Ok(News::Snapshot(snapshot))) if snapshot.status.version == "first" && snapshot.modes.is_empty())
    );
    let item = timeout(Duration::from_secs(5), watch.next()).await.unwrap();
    assert!(matches!(item, Some(Ok(News::Status(later))) if later.version == "later"));
    drop(watch);
    closes(socket).await;
}

#[tokio::test]
async fn an_old_daemon_can_explain_why_it_refused_watch() {
    let (_folder, local, listener) = socket();
    let mut watch = local.watch();
    let mut socket = read(&listener, Request::Watch).await;
    send(
        &mut socket,
        Reply::Problem(Problem::other("Essorun does not understand this request")),
    )
    .await;
    let failure = timeout(Duration::from_secs(5), watch.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(Local::is_older(&failure));
    assert_eq!(
        failure.to_string(),
        "The Essorun that runs on this Mac is older than this app."
    );
}

#[tokio::test]
async fn history_preserves_batches_and_the_resume_point() {
    let (_folder, local, listener) = socket();
    let session = SessionInfo {
        permission: None,
        queue: Default::default(),
        id: Id::random(),
        project: "shop".into(),
        title: "A session".into(),
        agent: "codex".into(),
        state: SessionState::Ready,
        archived: false,
        created: Moment(0),
        changed: Moment(0),
        branch: "main".into(),
        workspace: Default::default(),
        newest: 7,
        run: None,
        settings: Default::default(),
        new_worktree: false,
    };
    let mut follow = local.follow(session.id.clone(), 4);
    let mut socket = read(
        &listener,
        Request::Follow {
            session: session.id.clone(),
            after: 4,
        },
    )
    .await;
    let entry = |number| Entry {
        number,
        at: Moment(0),
        item: Item::Text {
            text: "A line".into(),
        },
    };
    for entries in [vec![entry(5), entry(6)], vec![entry(7)]] {
        send(
            &mut socket,
            Reply::History {
                session: session.clone(),
                entries: entries.clone(),
            },
        )
        .await;
        assert_eq!(
            timeout(Duration::from_secs(5), follow.next())
                .await
                .unwrap(),
            Some(Ok(entries))
        );
    }
    drop(follow);
    closes(socket).await;
}
