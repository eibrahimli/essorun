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
