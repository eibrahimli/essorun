use essorun_connection::{Frame, Kind, Reader, State, login, write};
use essorun_core::keys::SigningKey;
use tokio::io::{AsyncWriteExt, duplex};

#[tokio::test]
async fn bounded_frames_reject_unknown_and_large_headers_without_waiting_for_a_body() {
    for (header, kind) in [
        ([0, 0, 0, 0], None),
        ([0, 0, 0, 1], Some(255)),
        ([0, 0, 8, 0], Some(Kind::Offer as u8)),
        ([0, 0, 8, 0], Some(Kind::Change as u8)),
    ] {
        let (mut send, recv) = duplex(32);
        send.write_all(&header).await.unwrap();
        if let Some(kind) = kind {
            send.write_u8(kind).await.unwrap();
        }
        let mut reader = Reader::new(recv);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), reader.read(State::Small))
                .await
                .unwrap()
                .is_err()
        );
    }
}

#[tokio::test]
async fn a_cancelled_read_can_continue_but_a_cut_frame_fails() {
    let (mut send, recv) = duplex(32);
    let mut reader = Reader::new(recv);
    send.write_all(&[0, 0]).await.unwrap();
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(5),
            reader.read(State::Small)
        )
        .await
        .is_err()
    );
    send.write_all(&[0, 1, Kind::Ping as u8]).await.unwrap();
    assert_eq!(
        reader.read(State::Small).await.unwrap(),
        Frame::empty(Kind::Ping)
    );
    write(&mut send, &Frame::empty(Kind::Pong)).await.unwrap();
    assert_eq!(
        reader.read(State::Small).await.unwrap(),
        Frame::empty(Kind::Pong)
    );
    send.write_all(&[0, 0, 0, 3, Kind::Offer as u8, 1])
        .await
        .unwrap();
    drop(send);
    assert!(reader.read(State::Small).await.is_err());
}

#[test]
fn login_proof_names_challenge_version_server_and_connection() {
    let key = SigningKey::random();
    let binding = login::Binding {
        public_key: &[1; 44],
        exporter: [2; 32],
    };
    let challenge = [42; 32];
    let proof = login::prove(&key, &challenge, login::VERSION, &binding);
    assert_eq!(
        login::check(&proof, &challenge, login::VERSION, &binding).unwrap(),
        key.signer()
    );
    assert!(login::check(&proof, &[43; 32], login::VERSION, &binding).is_err());
    assert!(login::check(&proof, &challenge, login::VERSION + 1, &binding).is_err());
    let other_server = login::Binding {
        public_key: &[3; 44],
        ..binding
    };
    assert!(login::check(&proof, &challenge, login::VERSION, &other_server).is_err());
    let other_stream = login::Binding {
        exporter: [4; 32],
        ..binding
    };
    assert!(login::check(&proof, &challenge, login::VERSION, &other_stream).is_err());
    let mut changed = proof;
    changed[32] ^= 1;
    assert!(login::check(&changed, &challenge, login::VERSION, &binding).is_err());
}

#[test]
fn the_setup_check_uses_three_distinct_words_and_checks_each_answer() {
    use essorun_connection::login::WordCheck;
    use essorun_core::recovery::RecoveryKey;
    let key = RecoveryKey::random();
    let words = key.to_secret_words();
    let check = WordCheck::new().unwrap();
    let positions = check.positions();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(positions.iter().all(|position| (1..=24).contains(position)));
    let answers =
        positions.map(|position| words.split_ascii_whitespace().nth(position - 1).unwrap());
    assert!(check.matches(&key, answers));
    for position in 0..3 {
        let mut wrong = answers;
        wrong[position] = "incorrect";
        assert!(!check.matches(&key, wrong));
    }
}

#[tokio::test(start_paused = true)]
async fn partial_frames_time_out_only_when_bytes_stop() {
    use std::time::Duration;
    use tokio::{io::AsyncReadExt, time::sleep};

    let (mut send, recv) = duplex(1);
    let frame = Frame::new(Kind::Offer, vec![8; 3]);
    let expected = frame.clone();
    let mut reader = Reader::new(recv);
    let progress = async { reader.read(State::Small).await.unwrap() };
    let chunks = async {
        for byte in [0, 0, 0, 4, Kind::Offer as u8, 8, 8, 8] {
            send.write_u8(byte).await.unwrap();
            sleep(Duration::from_secs(8)).await;
        }
    };
    let (got, ()) = tokio::join!(progress, chunks);
    assert_eq!(got, expected);

    let (mut send, recv) = duplex(1);
    send.write_u8(0).await.unwrap();
    let mut reader = Reader::new(recv);
    assert!(matches!(
        reader.read(State::Small).await,
        Err(essorun_connection::Error::Timeout)
    ));
    assert!(matches!(
        write(&mut send, &frame).await,
        Err(essorun_connection::Error::Timeout)
    ));

    let (mut send, mut recv) = duplex(1);
    let slow = async {
        for _ in 0..8 {
            sleep(Duration::from_secs(8)).await;
            recv.read_u8().await.unwrap();
        }
    };
    let (written, ()) = tokio::join!(write(&mut send, &frame), slow);
    written.unwrap();
}

#[test]
fn too_many_distinct_news_marks_are_refused() {
    let mut news = essorun_connection::News::default();
    for number in 0..100_000u64 {
        let mut body = vec![0; 24];
        body.extend_from_slice(&number.to_be_bytes());
        assert!(
            news.mark(Frame::new(Kind::CopyChanged, body))
                .unwrap()
                .is_none()
        );
    }
    assert!(
        news.mark(Frame::new(Kind::CopyChanged, vec![0; 32]))
            .is_ok()
    );
    assert!(
        news.mark(Frame::new(Kind::CopyChanged, vec![1; 32]))
            .is_err()
    );
}

#[tokio::test]
async fn heartbeats_do_not_keep_an_unanswered_request_alive() {
    use essorun_connection::Client;
    use std::time::Duration;
    use tokio::time::{Instant, sleep, timeout};
    let address = server(1, |stream| async move {
        let (input, mut output) = tokio::io::split(stream);
        let mut reader = Reader::new(input);
        assert_eq!(reader.read(State::Member).await.unwrap().kind, Kind::Begin);
        loop {
            sleep(Duration::from_secs(5)).await;
            if write(&mut output, &Frame::empty(Kind::Ping)).await.is_err() {
                break;
            }
        }
    })
    .await;
    let mut client = Client::connect(address, &SigningKey::random())
        .await
        .unwrap();
    tokio::time::pause();
    let start = Instant::now();
    let result = timeout(
        Duration::from_secs(61),
        client.ask(Frame::empty(Kind::Begin)),
    )
    .await
    .unwrap();
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("outcome is not known")
    );
    assert!(start.elapsed() >= Duration::from_secs(60));
}

/// Lets one client log in, and then does what `then` says.
async fn server<F, W>(role: u8, then: F) -> essorun_core::address::ServerAddress
where
    F: FnOnce(tokio_rustls::server::TlsStream<tokio::net::TcpStream>) -> W + Send + 'static,
    W: Future<Output = ()> + Send,
{
    use essorun_connection::{Role, door::DoorUpdate, tls};
    use essorun_core::address::{DoorKey, ServerAddress};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (config, public) = tls::server_config(&tls::generate_private_key().unwrap()).unwrap();
    let door = DoorKey::random();
    let address = ServerAddress::from(listener.local_addr().unwrap())
        .with_keys(tls::fingerprint(&public), door.clone());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = tokio_rustls::TlsAcceptor::from(config)
            .accept(stream)
            .await
            .unwrap();
        let hello = [&login::VERSION.to_be_bytes()[..], &[7; 32]].concat();
        write(&mut stream, &Frame::new(Kind::Challenge, hello))
            .await
            .unwrap();
        Reader::new(&mut stream).read(State::Small).await.unwrap();
        let mut identity = vec![role];
        if matches!(Role::try_from(role).unwrap(), Role::Device | Role::Machine) {
            identity.extend(
                DoorUpdate {
                    revision: 1,
                    key: door,
                }
                .to_bytes(),
            );
        }
        write(&mut stream, &Frame::new(Kind::Identity, identity))
            .await
            .unwrap();
        then(stream).await;
    });
    address
}

#[tokio::test]
async fn what_came_before_the_connection_ended_is_still_handed_out() {
    use essorun_connection::{Client, Role};

    let commands = [vec![8; 80], vec![9; 80]].map(|body| Frame::new(Kind::ForwardCommand, body));
    let sent = commands.clone();
    let address = server(Role::Machine as u8, |mut stream| async move {
        Reader::new(&mut stream).read(State::Member).await.unwrap();
        for command in &sent {
            write(&mut stream, command).await.unwrap();
        }
        let mark = Frame::new(Kind::MembersChanged, vec![1; 40]);
        write(&mut stream, &mark).await.unwrap();
        stream.shutdown().await.unwrap();
    })
    .await;
    let mut client = Client::connect(address, &SigningKey::random())
        .await
        .unwrap();
    assert!(
        client
            .ask(Frame::new(Kind::Links, vec![0; 8]))
            .await
            .is_err()
    );
    for command in commands {
        assert_eq!(client.receive().await.unwrap(), command);
    }
    assert_eq!(client.receive().await.unwrap().kind, Kind::MembersChanged);
    for _ in 0..2 {
        assert!(client.receive().await.is_err());
    }
    // Nothing can be asked on a connection that ended.
    assert!(client.ask(Frame::empty(Kind::Inventory)).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn a_server_reader_stops_a_frame_that_drips_bytes() {
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    let bytes = [0, 0, 0, 4, Kind::Offer as u8, 1, 2, 3];
    for start in [0, 5] {
        let (mut send, recv) = duplex(16);
        let mut reader = Reader::with_frame_timeout(recv);
        let drip = async {
            send.write_all(&bytes[..start]).await.unwrap();
            for byte in &bytes[start..] {
                sleep(Duration::from_secs(8)).await;
                send.write_u8(*byte).await.unwrap();
            }
        };
        let receive = async {
            assert!(matches!(
                timeout(Duration::from_secs(35), reader.read(State::Small)).await,
                Ok(Err(essorun_connection::Error::Timeout))
            ));
        };
        tokio::join!(drip, receive);
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_reader_allows_four_megabytes_at_phone_speed() {
    use std::time::Duration;
    use tokio::time::sleep;

    for speed in [30_000, 8 * 1024] {
        let (mut send, recv) = duplex(32_000);
        let mut reader = Reader::with_frame_timeout(recv);
        let send_body = async {
            let mut left = 4 * 1024 * 1024u32;
            send.write_u32(left + 1).await.unwrap();
            send.write_u8(Kind::Change as u8).await.unwrap();
            let chunk = vec![7; speed];
            while left > 0 {
                sleep(Duration::from_secs(1)).await;
                let size = left.min(chunk.len() as u32);
                send.write_all(&chunk[..size as usize]).await.unwrap();
                left -= size;
            }
            Ok::<_, essorun_connection::Error>(())
        };
        let (frame, ()) = tokio::try_join!(reader.read(State::Member), send_body).unwrap();
        assert_eq!(frame.body.len(), 4 * 1024 * 1024);
        assert!(frame.body.iter().all(|&byte| byte == 7));
    }
}

#[tokio::test]
async fn a_reply_behind_a_slow_command_is_not_given_up() {
    use essorun_connection::Client;
    use std::time::Duration;
    use tokio::{
        io::AsyncWriteExt,
        time::{Instant, sleep},
    };
    const PIECE: usize = 1_400_000;
    let address = server(2, |stream| async move {
        let (input, mut output) = tokio::io::split(stream);
        let mut reader = Reader::new(input);
        assert_eq!(reader.read(State::Member).await.unwrap().kind, Kind::Links);
        // The command was on its way before the request came.
        let mut bytes = (PIECE as u32 + 1).to_be_bytes().to_vec();
        bytes.push(Kind::ForwardCommand as u8);
        bytes.resize(5 + PIECE, 7);
        for part in bytes.chunks(8 * 1024) {
            sleep(Duration::from_secs(1)).await;
            output.write_all(part).await.unwrap();
            output.flush().await.unwrap();
        }
        sleep(Duration::from_secs(5)).await;
        write(&mut output, &Frame::empty(Kind::Data)).await.unwrap();
        // Keep the line open until the client has read all of it.
        let _ = reader.read(State::Member).await;
    })
    .await;
    let mut client = Client::connect(address, &SigningKey::random())
        .await
        .unwrap();
    tokio::time::pause();
    let start = Instant::now();
    let links = Frame::new(Kind::Links, vec![0; 8]);
    assert_eq!(client.ask(links).await.unwrap(), Frame::empty(Kind::Data));
    assert!(start.elapsed() > Duration::from_secs(170));
    let command = client.receive().await.unwrap();
    assert_eq!(command.kind, Kind::ForwardCommand);
    assert_eq!(command.body.len(), PIECE);
}
