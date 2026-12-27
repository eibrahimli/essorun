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
fn login_proof_names_challenge_version_and_called_address() {
    let key = SigningKey::random();
    let address = "127.0.0.1:8000".parse().unwrap();
    let challenge = [42; 32];
    let proof = login::prove(&key, &challenge, login::VERSION, address);
    assert_eq!(
        login::check(&proof, &challenge, login::VERSION, address).unwrap(),
        key.signer()
    );
    assert!(login::check(&proof, &[43; 32], login::VERSION, address).is_err());
    assert!(login::check(&proof, &challenge, login::VERSION + 1, address).is_err());
    assert!(
        login::check(
            &proof,
            &challenge,
            login::VERSION,
            "127.0.0.1:8001".parse().unwrap()
        )
        .is_err()
    );
    let mut changed = proof;
    changed[32] ^= 1;
    assert!(login::check(&changed, &challenge, login::VERSION, address).is_err());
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
