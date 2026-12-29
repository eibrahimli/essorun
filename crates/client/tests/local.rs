use std::{future::Future, io::ErrorKind, time::Duration};

use essorun_client::{Error, Failure, Line, Update};
use essorun_core::{
    api::{CommandOutcome, LocalRequest, Problem, Reply, Request},
    id::Id,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::oneshot,
    time::{pause, sleep, timeout},
};

const LIMIT: usize = 16 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(60);

struct Socket {
    _folder: tempfile::TempDir,
    line: Line,
    listener: UnixListener,
}

impl Socket {
    fn new() -> Self {
        // Keep the path short enough for a Mac's Unix socket.
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let path = folder.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let line = Line::new(path);
        Self {
            _folder: folder,
            line,
            listener,
        }
    }

    async fn accept(&self, expected: &Request) -> UnixStream {
        let (socket, _) = self.listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).await.unwrap();
        assert_eq!(&serde_json::from_slice::<Request>(&line).unwrap(), expected);
        assert!(reader.buffer().is_empty(), "more than one request");
        reader.into_inner()
    }
}

async fn checked<T>(run: impl Future<Output = T>) -> T {
    timeout(WAIT, run).await.expect("test timed out")
}

async fn closed(mut socket: UnixStream) {
    match socket.read(&mut [0]).await {
        Ok(0) => {}
        Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
        other => panic!("the client did not close its socket: {other:?}"),
    }
}

#[tokio::test]
async fn uncertain_problems_on_the_local_socket_are_not_refusals() {
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum OldReply {
        Problem(OldProblem),
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum OldProblem {
        Other { text: String },
    }

    // The old Line::ask classified a decoded problem as a refusal and a
    // decoding error after writing the request as an uncertain reply.
    let old_answer = |bytes: &[u8]| match serde_json::from_slice::<OldReply>(bytes) {
        Ok(OldReply::Problem(OldProblem::Other { text })) => Error::Refused(Problem::other(text)),
        Err(_) => Error::Uncertain(Failure::UnexpectedReply),
    };
    assert!(matches!(
        old_answer(br#"{"problem":{"other":{"text":"known"}}}"#),
        Error::Refused(_)
    ));
    let server = Socket::new();
    for outcome in [CommandOutcome::Repeated, CommandOutcome::AnswerTooLarge] {
        let problem = Problem::with_outcome(outcome, "check the machine");
        let mut bytes = serde_json::to_vec(&Reply::Problem(problem)).unwrap();
        bytes.push(b'\n');
        assert!(matches!(
            old_answer(&bytes),
            Error::Uncertain(Failure::UnexpectedReply)
        ));
        let (answer, ()) = checked(async {
            tokio::join!(server.line.ask(&Request::Status), async {
                server
                    .accept(&Request::Status)
                    .await
                    .write_all(&bytes)
                    .await
                    .unwrap();
            })
        })
        .await;
        assert!(matches!(
            answer,
            Err(Error::Uncertain(Failure::UnexpectedReply))
        ));
    }
}

#[tokio::test]
async fn pairing_wait_keeps_the_socket_open_until_cancelled() {
    checked(async {
        let server = Socket::new();
        let request = LocalRequest::PairWait {
            ticket: Id::random(),
        };
        let line = server.line.clone();
        let order = request.clone();
        let waiting = tokio::spawn(async move { line.local(&order).await });
        let (socket, _) = server.listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<LocalRequest>(&line).unwrap(),
            request
        );
        assert!(
            timeout(Duration::from_millis(100), reader.fill_buf())
                .await
                .is_err()
        );
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        closed(reader.into_inner()).await;
    })
    .await;
}

#[tokio::test]
async fn a_request_is_never_repeated_even_with_an_id() {
    checked(async {
        let server = Socket::new();
        let request = Request::Say {
            queue: false,
            id: Id::random(),
            session: Id::random(),
            text: "once".into(),
            files: Vec::new(),
        };
        let answer = server.line.ask(&request);
        let disconnect = async {
            drop(server.accept(&request).await);
            assert!(
                timeout(Duration::from_millis(300), server.listener.accept())
                    .await
                    .is_err(),
                "the request was repeated"
            );
        };
        let (answer, ()) = tokio::join!(answer, disconnect);
        assert!(matches!(
            answer,
            Err(Error::Uncertain(Failure::NoAnswer(_)))
        ));
    })
    .await;
}

#[tokio::test]
async fn offline_and_oversized_requests_are_not_sent() {
    checked(async {
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let line = Line::new(folder.path().join("missing"));
        assert!(matches!(
            line.ask(&Request::Status).await,
            Err(Error::NotSent(Failure::Offline(error))) if error.kind() == ErrorKind::NotFound
        ));

        let server = Socket::new();
        let mut request = Request::RemoveProject {
            project: String::new(),
        };
        let head = serde_json::to_vec(&request).unwrap().len() + 1;
        let Request::RemoveProject { project } = &mut request else {
            unreachable!()
        };
        *project = "x".repeat(LIMIT + 1 - head);
        assert!(matches!(
            server.line.ask(&request).await,
            Err(Error::InvalidRequest(_))
        ));
        assert!(
            timeout(Duration::from_millis(20), server.listener.accept())
                .await
                .is_err()
        );

        let Request::RemoveProject { project } = &mut request else {
            unreachable!()
        };
        project.pop();
        let (answer, ()) = tokio::join!(server.line.ask(&request), async {
            let mut socket = server.accept(&request).await;
            socket.write_all(b"\"done\"\n").await.unwrap();
        });
        assert_eq!(answer.unwrap(), Reply::Done);
    })
    .await;
}

#[tokio::test]
async fn replies_keep_refusals_and_report_unknown_or_broken_lines() {
    checked(async {
        let server = Socket::new();
        for (wire, expected) in [
            (r#"{"problem":{"other":{"text":"Essorun does not understand this request"}}}"#, 0),
            (r#"{"status":{"version":"1","agents":[],"sessions_working":0,"sessions_open":0,"warnings":[],"new-field":true}}"#, 1),
            (r#""new-reply""#, 2),
            (r#"{"problem":"new-problem"}"#, 2),
            (r#"{"projects":[{"name":"example","folder":"/example","future-field":true}]}"#, 2),
            ("{broken json", 2),
        ] {
            let (answer, ()) = tokio::join!(server.line.ask(&Request::Status), async {
                let mut socket = server.accept(&Request::Status).await;
                socket.write_all(wire.as_bytes()).await.unwrap();
                socket.write_all(b"\n").await.unwrap();
            });
            match expected {
                0 => assert!(matches!(answer, Err(Error::Refused(Problem::Other { text, .. })) if text == "Essorun does not understand this request")),
                1 => assert!(matches!(answer, Ok(Reply::Status(_)))),
                _ => assert!(matches!(answer, Err(Error::Uncertain(Failure::UnexpectedReply)))),
            }
        }
        let (answer, ()) = tokio::join!(server.line.ask(&Request::Status), async {
            let mut socket = server.accept(&Request::Status).await;
            socket.write_all(b"\"done\"").await.unwrap();
        });
        assert!(matches!(answer, Err(Error::Uncertain(Failure::NoAnswer(_)))));
    }).await;
}

#[tokio::test]
async fn a_reply_line_counts_its_newline_and_is_bounded_even_without_one() {
    checked(async {
        let server = Socket::new();
        let mut wire = b"\"done\"".to_vec();
        wire.resize(LIMIT - 1, b' ');
        wire.push(b'\n');
        let (answer, ()) = tokio::join!(server.line.ask(&Request::Status), async {
            let mut socket = server.accept(&Request::Status).await;
            socket.write_all(&wire).await.unwrap();
        });
        assert_eq!(answer.unwrap(), Reply::Done);

        wire[LIMIT - 1] = b' ';
        let (answer, ()) = tokio::join!(server.line.ask(&Request::Status), async {
            let mut socket = server.accept(&Request::Status).await;
            socket.write_all(&wire).await.unwrap();
            closed(socket).await;
        });
        assert!(matches!(
            answer,
            Err(Error::Uncertain(Failure::UnexpectedReply))
        ));
    })
    .await;
}

const SNAPSHOT: &[u8] = b"{\"news\":{\"snapshot\":{\"version\":\"1\",\"agents\":[],\"sessions_working\":0,\"sessions_open\":0,\"warnings\":[]}}}\n";

#[tokio::test]
async fn watch_waits_for_slow_environment_checks() {
    let server = Socket::new();
    let (watch, mut daemon) =
        checked(async { tokio::join!(server.line.watch(), server.accept(&Request::Watch)) }).await;
    let mut watch = watch.unwrap();
    pause();
    let (answer, ()) = tokio::join!(watch.next(), async {
        sleep(Duration::from_secs(65)).await;
        daemon.write_all(SNAPSHOT).await.unwrap();
        daemon
            .write_all(b"{\"news\":\"snapshot-done\"}\n")
            .await
            .unwrap();
    });
    assert!(
        matches!(answer, Some(Ok(Update::Snapshot(_)))),
        "{answer:?}"
    );
}

#[tokio::test]
async fn watch_waits_for_the_whole_snapshot_and_unknown_news_ends_it() {
    checked(async {
        let server = Socket::new();
        let (partial, partial_ready) = oneshot::channel();
        let (resume, cancelled) = oneshot::channel();
        let device = async {
            let mut watch = server.line.watch().await.unwrap();
            partial_ready.await.unwrap();
            // Cancel during the snapshot, after the first row and part of the second.
            assert!(timeout(Duration::from_millis(30), watch.next()).await.is_err());
            resume.send(()).unwrap();
            let Some(Ok(Update::Snapshot(snapshot))) = watch.next().await else {
                panic!("expected a complete snapshot");
            };
            assert_eq!(snapshot.status.version, "1");
            assert_eq!(snapshot.projects[0].name, "example");
            assert!(matches!(watch.next().await, Some(Ok(Update::ProjectDeleted(name))) if name == "example"));
            assert!(matches!(watch.next().await, Some(Err(Failure::UnexpectedReply))));
            assert!(watch.next().await.is_none());
        };
        let daemon = async {
            let mut socket = server.accept(&Request::Watch).await;
            socket.write_all(SNAPSHOT).await.unwrap();
            socket.write_all(b"{\"news\":{\"pro").await.unwrap();
            partial.send(()).unwrap();
            cancelled.await.unwrap();
            socket.write_all(br#"ject":{"name":"example","folder":"/example"}}}
{"news":"snapshot-done"}
{"news":{"project-deleted":"example"}}
{"news":{"new-row":"example"}}
{"news":{"project-deleted":"other"}}
"#).await.unwrap();
            closed(socket).await;
        };
        tokio::join!(device, daemon);
    }).await;
}

#[tokio::test]
async fn either_stream_can_be_dropped_before_any_reply() {
    checked(async {
        let server = Socket::new();
        let session = Id::random();
        let request = Request::Follow {
            session: session.clone(),
            after: 17,
        };
        tokio::join!(
            async {
                drop(server.line.follow(&session, 17).await.unwrap());
            },
            async {
                closed(server.accept(&request).await).await;
            }
        );
        tokio::join!(
            async {
                drop(server.line.watch().await.unwrap());
            },
            async {
                closed(server.accept(&Request::Watch).await).await;
            }
        );
    })
    .await;
}

#[tokio::test]
async fn a_refusal_or_eof_ends_a_follow() {
    checked(async {
        let server = Socket::new();
        let session = Id::random();
        let request = Request::Follow {
            session: session.clone(),
            after: 0,
        };
        for refused in [true, false] {
            let device = async {
                let mut follow = server.line.follow(&session, 0).await.unwrap();
                match follow.next().await {
                    Some(Err(Failure::Refused(Problem::Busy))) if refused => {}
                    Some(Err(Failure::NoAnswer(_))) if !refused => {}
                    other => panic!("unexpected end: {other:?}"),
                }
                assert!(follow.next().await.is_none());
            };
            let daemon = async {
                let mut socket = server.accept(&request).await;
                if refused {
                    socket.write_all(b"{\"problem\":\"busy\"}\n").await.unwrap();
                    closed(socket).await;
                }
            };
            tokio::join!(device, daemon);
        }
    })
    .await;
}
