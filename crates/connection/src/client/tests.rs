use std::{io, net::SocketAddr};

use essorun_core::address::{DoorKey, ServerAddress, ServerKey};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

use super::*;

fn server_address(port: u16) -> (ServerAddress, tokio_rustls::TlsAcceptor) {
    let (config, public) = tls::server_config(&tls::generate_private_key().unwrap()).unwrap();
    let endpoint: ServerAddress = format!("relay.example:{port}").parse().unwrap();
    (
        endpoint.with_keys(tls::fingerprint(&public), DoorKey::random()),
        config.into(),
    )
}

fn peer(
    listener: TcpListener,
    tls: tokio_rustls::TlsAcceptor,
    role: Role,
    delay: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = tls.accept(stream).await.unwrap();
        let session = stream.get_ref().1;
        let export = session
            .export_keying_material([0; 32], tls::EXPORTER, None)
            .unwrap();
        let challenge = [7; 32];
        let hello = [&login::VERSION.to_be_bytes()[..], &challenge].concat();
        write(&mut stream, &Frame::new(Kind::Challenge, hello))
            .await
            .unwrap();
        let proof = Reader::new(&mut stream).read(State::Small).await.unwrap();
        assert_eq!(proof.kind, Kind::Proof);
        // The real server integration checks the proof with both binding fields.
        // Here the challenge proves the client completed the TLS handshake.
        assert_eq!(proof.body.len(), 98);
        assert_ne!(export, [0; 32]);
        sleep(delay).await;
        let mut identity = vec![role as u8];
        if matches!(role, Role::Machine | Role::Device) {
            identity.extend(
                DoorUpdate {
                    revision: 1,
                    key: DoorKey::random(),
                }
                .to_bytes(),
            );
        }
        write(&mut stream, &Frame::new(Kind::Identity, identity))
            .await
            .unwrap();
    })
}

#[tokio::test]
async fn a_slow_tcp_result_can_connect_after_another_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let good = listener.local_addr().unwrap();
    let refused = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, good.port()));
    let (address, tls) = server_address(good.port());
    let peer = peer(listener, tls, Role::Machine, Duration::ZERO);
    let key = SigningKey::random();
    let client = TEST_TCP
        .scope(
            vec![(good, Duration::from_millis(1200), None)],
            Client::connect_with(&address, &key, None, async |_, _| Ok(vec![good, refused])),
        )
        .await
        .unwrap();
    assert_eq!(client.role(), Role::Machine);
    peer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_address_that_cannot_be_used_here_does_not_hide_a_silent_one() {
    use io::ErrorKind::{
        AddrNotAvailable, ConnectionRefused, HostUnreachable, NetworkUnreachable, TimedOut,
    };

    let ipv4 = SocketAddr::from(([192, 0, 2, 1], 443));
    let ipv6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 443));
    let (address, _) = server_address(443);
    let key = SigningKey::random();
    let silent = (Duration::from_secs(60), None);
    let fails = |kind| (Duration::ZERO, Some(kind));
    // `TimedOut` stands for the error of a silent server.
    for (first, second, shown) in [
        (silent, fails(NetworkUnreachable), TimedOut),
        (fails(NetworkUnreachable), silent, TimedOut),
        (silent, fails(HostUnreachable), TimedOut),
        (silent, fails(AddrNotAvailable), TimedOut),
        (silent, fails(ConnectionRefused), ConnectionRefused),
        (fails(ConnectionRefused), silent, ConnectionRefused),
        (
            fails(ConnectionRefused),
            fails(NetworkUnreachable),
            ConnectionRefused,
        ),
        (
            fails(NetworkUnreachable),
            fails(NetworkUnreachable),
            NetworkUnreachable,
        ),
    ] {
        let dials = vec![(ipv4, first.0, first.1), (ipv6, second.0, second.1)];
        let result = TEST_TCP
            .scope(
                dials,
                Client::connect_with(&address, &key, None, async |_, _| Ok(vec![ipv4, ipv6])),
            )
            .await;
        let kind = match result {
            Err(Error::Timeout) => TimedOut,
            Err(Error::Io(error)) => error.kind(),
            _ => panic!("no server was there"),
        };
        assert_eq!(kind, shown, "{first:?} {second:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_lookup_answer_after_five_and_a_half_seconds_reaches_tcp() {
    let called = SocketAddr::from(([127, 0, 0, 1], 443));
    let (address, _) = server_address(443);
    let key = SigningKey::random();
    let refused = io::ErrorKind::ConnectionRefused;
    let result = TEST_TCP
        .scope(
            vec![(called, Duration::ZERO, Some(refused))],
            Client::connect_with(&address, &key, None, async |_, _| {
                sleep(Duration::from_millis(5500)).await;
                Ok(vec![called])
            }),
        )
        .await;
    assert!(matches!(result, Err(Error::Io(error)) if error.kind() == refused));
}

#[test]
fn hanging_lookups_share_a_worker_and_leave_eight_blocking_threads_free() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .build()
        .unwrap();
    let gate = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicUsize::new(0));
    let resolver = crate::resolve::Resolver::default();
    let (starts, free) = runtime.block_on(async {
        let fresh = |host| {
            let (gate, started) = (gate.clone(), started.clone());
            let resolver = resolver.clone();
            async move {
                resolver
                    .lookup(host, 443, move |_, _| {
                        started.fetch_add(1, Ordering::SeqCst);
                        let end = std::time::Instant::now() + Duration::from_secs(30);
                        while !gate.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Ok(vec![SocketAddr::from(([127, 0, 0, 1], 443))])
                    })
                    .await
            }
        };
        let mut lookups = tokio::task::JoinSet::new();
        for _ in 0..12 {
            lookups.spawn(fresh("relay.example"));
        }
        timeout(Duration::from_secs(5), async {
            while started.load(Ordering::SeqCst) == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let mut work = tokio::task::JoinSet::new();
        let (ready, mut reports) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = tokio::sync::watch::channel(false);
        for _ in 0..8 {
            let (ready, mut released) = (ready.clone(), released.clone());
            work.spawn_blocking(move || {
                let _ = ready.send(());
                while !*released.borrow_and_update() {
                    if released.has_changed().is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
        }
        drop(ready);
        let free = timeout(Duration::from_secs(5), async {
            for _ in 0..8 {
                reports.recv().await.unwrap();
            }
        })
        .await
        .is_ok();
        release.send_replace(true);
        let starts = started.load(Ordering::SeqCst);
        lookups.spawn(fresh("second.example"));
        timeout(Duration::from_secs(5), async {
            while started.load(Ordering::SeqCst) < 2 {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            fresh("third.example").await.unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        lookups.abort_all();
        (starts, free)
    });
    // The test releases its fake worker. No runtime shutdown has to wait for DNS.
    gate.store(true, Ordering::SeqCst);
    runtime.shutdown_background();
    assert_eq!(starts, 1);
    assert!(free);
}

#[tokio::test]
async fn a_late_lookup_is_used_once_then_the_changed_answer_is_seen() {
    let resolver = crate::resolve::Resolver::default();
    let first = SocketAddr::from(([127, 0, 0, 1], 7443));
    let changed = SocketAddr::from(([127, 0, 0, 2], 7443));
    let (release, wait) = std::sync::mpsc::channel();
    let (started, listening) = tokio::sync::oneshot::channel();
    let pending = resolver.lookup("relay.example", 7443, move |_, _| {
        let _ = started.send(());
        wait.recv().unwrap();
        Ok(vec![first])
    });
    {
        tokio::pin!(pending);
        tokio::select! {
            _ = &mut pending => panic!("lookup ended before the answer"),
            ready = listening => ready.unwrap(),
        }
    }
    release.send(()).unwrap();
    assert_eq!(
        resolver
            .lookup("relay.example", 7443, |_, _| panic!("late answer was lost"))
            .await
            .unwrap(),
        [first]
    );
    assert_eq!(
        resolver
            .lookup("relay.example", 7443, move |_, _| Ok(vec![changed]))
            .await
            .unwrap(),
        [changed]
    );
    assert!(
        resolver
            .lookup("relay.example", 7443, |_, _| Err(io::Error::from(
                io::ErrorKind::NotFound
            )))
            .await
            .is_err()
    );
    assert_eq!(
        resolver
            .lookup("relay.example", 7443, move |_, _| Ok(vec![first]))
            .await
            .unwrap(),
        [first]
    );
}

#[tokio::test]
async fn a_delayed_login_works_with_a_single_number_or_with_an_alternative() {
    for alternatives in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let called = listener.local_addr().unwrap();
        let other = TcpListener::bind(("::1", called.port())).await.unwrap();
        let mut candidates = vec![called];
        if alternatives {
            candidates.push(other.local_addr().unwrap());
        }
        let (address, tls) = server_address(called.port());
        let peer = peer(listener, tls, Role::Words, Duration::from_millis(1500));
        let key = SigningKey::random();
        let client = Client::connect_with(&address, &key, None, async |_, _| Ok(candidates))
            .await
            .unwrap();
        assert_eq!(client.role(), Role::Words);
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn tries_ipv4_after_a_silent_ipv6_peer() {
    let ipv4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let good = ipv4.local_addr().unwrap();
    let ipv6 = TcpListener::bind(("::1", good.port())).await.unwrap();
    let silent = ipv6.local_addr().unwrap();
    let stall = tokio::spawn(async move {
        let (_stream, _) = ipv6.accept().await.unwrap();
        std::future::pending::<()>().await;
    });
    let (address, tls) = server_address(good.port());
    let peer = peer(ipv4, tls, Role::Machine, Duration::from_millis(1500));
    let key = SigningKey::random();
    let client = timeout(
        limits::LOGIN,
        Client::connect_with(&address, &key, None, async |name, port| {
            assert_eq!(name, "relay.example");
            assert_eq!(port, good.port());
            Ok(vec![silent, good])
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(client.role(), Role::Machine);
    peer.await.unwrap();
    stall.abort();
    assert!(stall.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn a_version_answer_ends_the_search_before_the_next_candidate() {
    use crate::Problem;

    for (version, reply) in [
        (login::VERSION - 1, None),
        (login::VERSION + 1, None),
        (login::VERSION, Some(Problem::OlderServer)),
        (login::VERSION, Some(Problem::OlderClient)),
    ] {
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let called = first.local_addr().unwrap();
        let other = TcpListener::bind(("::1", called.port())).await.unwrap();
        let candidates = vec![called, other.local_addr().unwrap()];
        let (address, tls) = server_address(called.port());
        let peer = tokio::spawn(async move {
            let (stream, _) = first.accept().await.unwrap();
            let mut stream = tls.accept(stream).await.unwrap();
            let hello = [&version.to_be_bytes()[..], &[7; 32]].concat();
            write(&mut stream, &Frame::new(Kind::Challenge, hello))
                .await
                .unwrap();
            if let Some(problem) = reply {
                let proof = Reader::new(&mut stream).read(State::Small).await.unwrap();
                assert_eq!(proof.kind, Kind::Proof);
                write(&mut stream, &Frame::problem(problem)).await.unwrap();
            }
        });
        let key = SigningKey::random();
        let result = Client::connect_with(&address, &key, None, async |_, _| Ok(candidates)).await;
        if version < login::VERSION || reply == Some(Problem::OlderServer) {
            assert!(matches!(result, Err(Error::OlderServer)));
        } else {
            assert!(matches!(result, Err(Error::OlderClient)));
        }
        peer.await.unwrap();
        assert!(
            timeout(Duration::from_millis(50), other.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn a_locked_login_refusal_ends_the_address_search() {
    for problem in [None, Some(Problem::Busy), Some(Problem::Removed)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first = listener.local_addr().unwrap();
        let other = TcpListener::bind(("::1", first.port())).await.unwrap();
        let candidates = vec![first, other.local_addr().unwrap()];
        let (address, tls) = server_address(first.port());
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = tls.accept(stream).await.unwrap();
            let hello = [&login::VERSION.to_be_bytes()[..], &[7; 32]].concat();
            write(&mut stream, &Frame::new(Kind::Challenge, hello))
                .await
                .unwrap();
            let proof = Reader::new(&mut stream).read(State::Small).await.unwrap();
            assert_eq!(proof.kind, Kind::Proof);
            if let Some(problem) = problem {
                write(&mut stream, &Frame::problem(problem)).await.unwrap();
            }
        });
        let key = SigningKey::random();
        let result = Client::connect_with(&address, &key, None, async |_, _| Ok(candidates)).await;
        assert!(matches!(
            (problem, result),
            (None, Err(Error::LoginRefused))
                | (Some(Problem::Busy), Err(Error::LoginProblem(Problem::Busy)))
                | (Some(Problem::Removed), Err(Error::RemovalNotice))
        ));
        peer.await.unwrap();
        assert!(
            timeout(Duration::from_millis(50), other.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn a_cleartext_version_one_server_gets_an_upgrade_message() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = ServerAddress::from(listener.local_addr().unwrap())
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::random());
    let peer = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = vec![0; 34];
        hello[..2].copy_from_slice(&1_u16.to_be_bytes());
        write(&mut stream, &Frame::new(Kind::Challenge, hello))
            .await
            .unwrap();
        // Leave the socket open while the client reads the greeting. Closing
        // with its TLS first message unread can reset the connection.
        let drained = timeout(
            Duration::from_secs(3),
            tokio::io::copy(&mut stream, &mut tokio::io::sink()),
        )
        .await
        .expect("the client closes after the old greeting");
        if let Err(error) = drained {
            assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        }
    });
    assert!(matches!(
        Client::connect(address, &SigningKey::random()).await,
        Err(Error::OlderServer)
    ));
    peer.await.unwrap();
}

#[tokio::test]
async fn looks_up_the_same_name_again_after_a_failure_and_a_change_of_ip() {
    let ipv4 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = ipv4.local_addr().unwrap();
    let ipv6 = TcpListener::bind(("::1", first.port())).await.unwrap();
    let second = ipv6.local_addr().unwrap();
    let (address, tls) = server_address(first.port());
    let key = SigningKey::random();
    let mut answers = [
        Err(io::Error::from(io::ErrorKind::NotFound)),
        Ok(vec![first]),
        Ok(vec![second]),
    ]
    .into_iter();
    let mut resolve = async |name: &str, port: u16| {
        assert_eq!(name, "relay.example");
        assert_eq!(port, first.port());
        answers.next().unwrap()
    };
    let missing = Client::connect_with(&address, &key, None, &mut resolve).await;
    assert!(matches!(missing, Err(Error::Lookup { .. })));
    let first_peer = peer(ipv4, tls.clone(), Role::Device, Duration::ZERO);
    let second_peer = peer(ipv6, tls, Role::Machine, Duration::ZERO);
    for role in [Role::Device, Role::Machine] {
        let client = Client::connect_with(&address, &key, None, &mut resolve)
            .await
            .unwrap();
        assert_eq!(client.role(), role);
    }
    first_peer.await.unwrap();
    second_peer.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn lookup_has_a_deadline_and_an_old_line_never_starts_it() {
    let address = "relay.example:443".parse::<ServerAddress>().unwrap();
    let key = SigningKey::random();
    let started = Instant::now();
    let keyed = address
        .clone()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([8; 16]));
    let result = Client::connect_with(&keyed, &key, None, async |_, _| {
        std::future::pending::<io::Result<Vec<SocketAddr>>>().await
    })
    .await;
    assert!(matches!(result, Err(Error::Lookup { .. })));
    assert!(started.elapsed() <= limits::LOGIN);

    let result =
        Client::connect_with(&address, &key, None, async |_, _| panic!("started lookup")).await;
    assert!(matches!(result, Err(Error::KeysRequired(_))));
}
