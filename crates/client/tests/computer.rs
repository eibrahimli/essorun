use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::Path};

use essorun_client::computer::{Computer, Error, SeenItem, SeenSession, StartMode};
use essorun_core::{
    address::{DoorKey, ServerAddress},
    id::Id,
    name::Name,
    pairing::StartCode,
};
use essorun_server::{Config, Server};
use tempfile::{Builder, TempDir};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};

fn tempdir() -> std::io::Result<TempDir> {
    Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
}
#[cfg(target_os = "macos")]
fn isolated_keychain() -> (
    essorun_client::computer::TestKeychain,
    essorun_client::computer::TestKeychainGuard,
) {
    use essorun_client::computer::{TestKeychain, use_test_keychain};
    let keychain = TestKeychain::new(Path::new("/tmp")).unwrap();
    let scope = use_test_keychain(keychain.path());
    (keychain, scope)
}

async fn admin(folder: &Path, command: &str) -> (BufReader<UnixStream>, StartCode) {
    let mut socket = BufReader::new(
        UnixStream::connect(folder.join("server.sock"))
            .await
            .unwrap(),
    );
    socket
        .get_mut()
        .write_all(command.as_bytes())
        .await
        .unwrap();
    if command == "first-start\n" {
        assert!(
            line(&mut socket)
                .await
                .trim_end()
                .parse::<ServerAddress>()
                .unwrap()
                .keys()
                .is_some()
        );
    }
    let shown = line(&mut socket).await;
    let code = StartCode::from_text(shown.trim().strip_prefix("Start code: ").unwrap()).unwrap();
    assert!(line(&mut socket).await.starts_with("Waiting for a device"));
    (socket, code)
}

async fn line(socket: &mut BufReader<UnixStream>) -> String {
    let mut text = String::new();
    assert_ne!(socket.read_line(&mut text).await.unwrap(), 0);
    text
}

#[tokio::test]
async fn setup_checks_words_and_confirms_the_saved_list_after_the_server_disconnects() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let computer_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let (mut terminal, start_code) = admin(server_folder.path(), "first-start\n").await;
    let mut computer = Computer::open(computer_folder.path()).unwrap();
    let draft = computer
        .prepare_start(
            &address,
            Name::new("Office").unwrap(),
            StartMode::First,
            &start_code,
        )
        .await
        .unwrap();
    assert!(matches!(draft.check(["wrong"; 3]), Err(Error::WrongCheck)));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), line(&mut terminal))
            .await
            .is_err()
    );

    let draft = computer
        .prepare_start(
            &address,
            Name::new("Office").unwrap(),
            StartMode::First,
            &start_code,
        )
        .await
        .unwrap();
    let words = draft.words();
    let answers = draft
        .positions()
        .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
    let start = draft.check(answers).unwrap();
    let six = start.approval_words().to_owned();
    let (result, ()) = tokio::join!(computer.start(start), async {
        assert!(line(&mut terminal).await.contains(&six));
        assert!(line(&mut terminal).await.starts_with("Type yes"));
        terminal.get_mut().write_all(b"yes\n").await.unwrap();
        assert!(line(&mut terminal).await.starts_with("Saved."));
    });
    result.unwrap();
    let (machine, session) = (Id::random(), Id::random());
    let first = SeenItem {
        number: 1,
        text: [17; 32],
    };
    let second = SeenItem {
        number: 2,
        text: [25; 32],
    };
    computer
        .remember(
            &machine,
            &session,
            SeenSession {
                entries: [(first.number, first.text)].into(),
                state: Some(first),
            },
        )
        .unwrap();
    computer
        .remember(
            &machine,
            &session,
            SeenSession {
                entries: [(second.number, second.text)].into(),
                state: Some(second),
            },
        )
        .unwrap();
    assert!(matches!(
        computer.remember(
            &machine,
            &session,
            SeenSession {
                entries: [(first.number, second.text)].into(),
                state: None,
            }
        ),
        Err(Error::Refused(essorun_core::Refused::Conflict(1)))
    ));
    drop(computer);
    let mut computer = Computer::open(computer_folder.path()).unwrap();
    let (seen, newest) = computer.recall(&machine, &session, 1..=2).unwrap();
    assert_eq!(newest, 2);
    assert_eq!(
        seen.entries,
        [(first.number, first.text), (second.number, second.text)].into()
    );
    assert_eq!(seen.state, Some(second));
    let members = computer.members().await.unwrap();
    let office = members.devices.first().unwrap();
    assert_eq!(office.name.as_str(), "Office");
    assert!(office.online && office.confirmed);

    for file in std::fs::read_dir(computer_folder.path().join("private")).unwrap() {
        let path = file.unwrap().path();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let bytes = std::fs::read(path).unwrap();
        assert!(
            !bytes
                .windows(words.len())
                .any(|part| part == words.as_bytes())
        );
        assert!(!bytes.windows(6).any(|part| part == b"Office"));
    }
    let (_terminal, code) = admin(server_folder.path(), "new-start\n").await;
    record_recovery_access(&address, &words, &code).await;
    let snapshot = computer.members().await.unwrap();
    assert_eq!(snapshot.recovery_uses.len(), 1);
    assert_eq!(snapshot.recovery_uses[0].number, 1);
    computer.mark_shown(&snapshot, false).unwrap();
    let mut computer = Computer::open(computer_folder.path()).unwrap();
    assert!(computer.members().await.unwrap().recovery_uses.is_empty());

    use essorun_client::computer::EditOutcome;
    use essorun_core::devices::Kind;
    let guest_folder = tempdir().unwrap();
    let mut guest = Computer::open(guest_folder.path()).unwrap();
    let offer = guest
        .offer_computer(&address, Name::new("Guest").unwrap())
        .await
        .unwrap();
    let mut waiting = Box::pin(guest.wait_for_computer());
    let offered = tokio::select! {
        offer = computer.read_offer(&offer.code, Kind::Computer) => offer.unwrap(),
        _ = &mut waiting => panic!("the wait ended before there was an offer"),
    };
    let EditOutcome::Added { words } = computer.add(offered).await.unwrap() else {
        panic!("expected a welcome receipt");
    };
    drop(computer);
    let mut computer = Computer::open(computer_folder.path()).unwrap();
    let saved = computer.check_edit(false).await.unwrap().unwrap();
    assert!(matches!(&saved, EditOutcome::Added { words: before } if before == &words));
    let welcome = tokio::time::timeout(std::time::Duration::from_secs(8), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(welcome.words(), words);
    guest.join_computer(welcome).await.unwrap();
    computer.acknowledge_edit(&saved).unwrap();
    let members = computer.members().await.unwrap();
    assert_eq!(members.devices.len(), 2);
    assert!(members.devices.iter().all(|member| member.confirmed));
    running.abort();
}

async fn record_recovery_access(address: &ServerAddress, words: &str, code: &StartCode) {
    use essorun_connection::{Client, Frame, Kind};
    use essorun_core::{keys::DeviceKeys, members::ServerState, recovery::RecoveryKey};
    let words = RecoveryKey::from_words(words).unwrap();
    let mut peer = Client::connect(address, &words.signing()).await.unwrap();
    assert_eq!(
        peer.ask(peer.start_proof(code)).await.unwrap().kind,
        Kind::Ok
    );
    let frame = peer
        .ask(Frame::new(Kind::WordsState, 0u64.to_be_bytes().into()))
        .await
        .unwrap();
    assert_eq!(frame.kind, Kind::Data);
    assert_eq!(frame.body[0], 0);
    let state = ServerState::from_bytes(&frame.body[1..]).unwrap();
    let let_in = state
        .ask_to_be_let_in(&words, &Id::random(), DeviceKeys::random().id().signer)
        .unwrap();
    assert_eq!(
        peer.ask(Frame::new(Kind::LetIn, let_in))
            .await
            .unwrap()
            .kind,
        Kind::Ok
    );
}

#[test]
fn the_private_folder_cannot_be_a_link() {
    let folder = tempdir().unwrap();
    let other = tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), folder.path().join("private")).unwrap();
    assert!(Computer::open(folder.path()).is_err());
    assert_eq!(std::fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn an_open_handle_does_not_lock_out_another_reader() {
    let folder = tempdir().unwrap();
    let _first = Computer::open(folder.path()).unwrap();
    Computer::open(folder.path()).unwrap();
}

#[tokio::test]
async fn a_wrong_address_does_not_keep_an_unsent_offer() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    use tokio::net::TcpListener;

    let folder = tempdir().unwrap();
    let server_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let unused = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let (pin, door) = address.require_keys().unwrap();
    let wrong = ServerAddress::from(unused.local_addr().unwrap()).with_keys(*pin, door.clone());
    drop(unused);
    let name = Name::new("Office").unwrap();
    let mut computer = Computer::open(folder.path()).unwrap();
    assert!(matches!(
        computer.offer_computer(wrong, name.clone()).await,
        Err(Error::Offline(_))
    ));
    assert!(
        computer
            .offer_computer(&address, name.clone())
            .await
            .is_ok()
    );
    assert_eq!(computer.joining(), Some((&address, &name)));
    running.abort();
}

#[tokio::test]
async fn setup_only_generates_words_when_the_server_is_ready_for_the_proposal() {
    let folder = tempdir().unwrap();
    let server_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let mut computer = Computer::open(folder.path()).unwrap();
    assert!(matches!(
        computer
            .prepare_start(
                &address,
                Name::new("Office").unwrap(),
                StartMode::First,
                &StartCode::random()
            )
            .await,
        Err(Error::ApprovalNeeded { first: true })
    ));
    running.abort();
}

#[tokio::test]
async fn a_cut_after_start_keeps_the_proposal_without_sending_it_again() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    use essorun_connection::{Frame, Kind, Reader, Role, State, login, write};
    use tokio::net::TcpListener;

    let folder = tempdir().unwrap();
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let (config, public) = essorun_connection::tls::server_config(
        &essorun_connection::tls::generate_private_key().unwrap(),
    )
    .unwrap();
    let address = ServerAddress::from(socket.local_addr().unwrap()).with_keys(
        essorun_connection::tls::fingerprint(&public),
        DoorKey::random(),
    );
    let tls = tokio_rustls::TlsAcceptor::from(config);
    let fake = tokio::spawn(async move {
        let mut captured = Vec::new();
        for attempt in 0..2 {
            let (stream, _) = socket.accept().await.unwrap();
            let stream = tls.accept(stream).await.unwrap();
            let (read, mut send) = tokio::io::split(stream);
            let mut read = Reader::new(read);
            let mut challenge = login::VERSION.to_be_bytes().to_vec();
            challenge.extend(login::challenge().unwrap());
            write(&mut send, &Frame::new(Kind::Challenge, challenge))
                .await
                .unwrap();
            let proof = read.read(State::Small).await.unwrap();
            assert_eq!(proof.kind, Kind::Proof);
            captured.extend(proof.body);
            write(
                &mut send,
                &Frame::new(Kind::Identity, vec![Role::Unknown as u8]),
            )
            .await
            .unwrap();
            if attempt == 0 {
                let proof = read.read(State::Small).await.unwrap();
                assert_eq!(proof.kind, Kind::StartProof);
                captured.extend(proof.body);
                write(&mut send, &Frame::empty(Kind::Ok)).await.unwrap();
                for state in [State::Setup; 2] {
                    let begin = read.read(state).await.unwrap();
                    assert_eq!(begin, Frame::new(Kind::BeginStart, vec![0]));
                    write(&mut send, &Frame::empty(Kind::Ok)).await.unwrap();
                }
                let proposal = read.read(State::Setup).await.unwrap();
                assert_eq!(proposal.kind, Kind::Start);
                captured.extend(proposal.body);
            } else {
                assert!(
                    read.read(State::Setup).await.is_err(),
                    "a second request was sent"
                );
            }
        }
        captured
    });
    let mut computer = Computer::open(folder.path()).unwrap();
    let start_code = StartCode::random();
    let name = "Private example name on the first computer";
    let draft = computer
        .prepare_start(
            &address,
            Name::new(name).unwrap(),
            StartMode::First,
            &start_code,
        )
        .await
        .unwrap();
    let words = draft.words();
    let answers = draft
        .positions()
        .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
    let start = draft.check(answers).unwrap();
    let six = start.approval_words().to_owned();

    let (result, wire) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::join!(computer.start(start), fake)
    })
    .await
    .unwrap();
    let wire = wire.unwrap();
    assert!(matches!(result, Err(Error::Uncertain(_))), "{result:?}");
    drop(computer);
    let mut computer = Computer::open(folder.path()).unwrap();
    let (pin, _) = address.require_keys().unwrap();
    let rotated = address.clone().with_keys(*pin, DoorKey::random());
    computer.use_start_address(&rotated).unwrap();
    let waiting = computer.waiting_start().unwrap().unwrap();
    assert_eq!(waiting.address, rotated);
    assert_eq!(waiting.approval_words, six);
    for plain in [
        name,
        words.as_str(),
        six.as_str(),
        start_code.to_secret_text().as_str(),
    ] {
        assert!(
            !wire
                .windows(plain.len())
                .any(|part| part == plain.as_bytes())
        );
    }
}

#[tokio::test]
async fn an_offer_with_a_lost_reply_keeps_its_identity_until_forgotten() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    use essorun_connection::{Frame, Kind, Reader, Role, State, login, write};
    use tokio::net::TcpListener;

    let folder = tempdir().unwrap();
    let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let (config, public) = essorun_connection::tls::server_config(
        &essorun_connection::tls::generate_private_key().unwrap(),
    )
    .unwrap();
    let address = ServerAddress::from(socket.local_addr().unwrap()).with_keys(
        essorun_connection::tls::fingerprint(&public),
        DoorKey::random(),
    );
    let tls = tokio_rustls::TlsAcceptor::from(config);
    let fake = tokio::spawn(async move {
        let mut offers = Vec::new();
        for attempt in 0..3 {
            let (stream, _) = socket.accept().await.unwrap();
            let stream = tls.accept(stream).await.unwrap();
            let (read, mut send) = tokio::io::split(stream);
            let mut reader = Reader::new(read);
            let mut challenge = login::VERSION.to_be_bytes().to_vec();
            challenge.extend(login::challenge().unwrap());
            write(&mut send, &Frame::new(Kind::Challenge, challenge))
                .await
                .unwrap();
            let proof = reader.read(State::Small).await.unwrap();
            write(
                &mut send,
                &Frame::new(Kind::Identity, vec![Role::Unknown as u8]),
            )
            .await
            .unwrap();
            if attempt == 0 {
                assert!(reader.read(State::Small).await.is_err());
                continue;
            }
            assert_eq!(
                reader.read(State::Small).await.unwrap().kind,
                Kind::PairWait
            );
            write(&mut send, &Frame::empty(Kind::Ok)).await.unwrap();
            let frame = reader.read(State::Small).await.unwrap();
            assert_eq!(frame.kind, Kind::Offer);
            let signer = login::signer(&proof.body[2..]).unwrap();
            offers.push((signer, frame));
            if attempt == 2 {
                write(
                    &mut send,
                    &Frame::problem(essorun_connection::Problem::Busy),
                )
                .await
                .unwrap();
            }
        }
        assert_eq!(offers[0], offers[1]);
    });
    let name = Name::new("Office").unwrap();
    let mut computer = Computer::open(folder.path()).unwrap();
    computer
        .offer_computer(&address, name.clone())
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        computer.wait_for_computer(),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::LoginProblem(_))));
    drop(computer);
    let mut computer = Computer::open(folder.path()).unwrap();
    assert!(matches!(
        computer
            .offer_computer(&address, Name::new("Another name").unwrap())
            .await,
        Err(Error::OtherPairing)
    ));
    computer.offer_computer(&address, name).await.unwrap();
    fake.await.unwrap();
    computer.forget_pending().unwrap();
    assert!(Computer::open(folder.path()).unwrap().joining().is_none());
}

async fn approve_start(
    computer: &mut Computer,
    terminal: &mut BufReader<UnixStream>,
    draft: essorun_client::computer::StartDraft,
) -> zeroize::Zeroizing<String> {
    let words = draft.words();
    let answers = draft
        .positions()
        .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
    let start = draft.check(answers).unwrap();
    let six = start.approval_words().to_owned();
    let (result, ()) = tokio::join!(computer.start(start), async {
        assert!(line(terminal).await.contains(&six));
        assert!(line(terminal).await.starts_with("Type yes"));
        terminal.get_mut().write_all(b"yes\n").await.unwrap();
        assert!(line(terminal).await.starts_with("Saved."));
    });
    result.unwrap();
    words
}

#[tokio::test]
async fn new_start_uses_the_saved_list_after_a_backup_and_door_change() {
    recover_backup(false, AfterBackup::NewStart).await;
}

#[tokio::test]
async fn new_start_uses_the_saved_list_with_a_pre_tls_backup() {
    recover_backup(true, AfterBackup::NewStart).await;
}

#[tokio::test]
async fn a_computer_added_after_the_backup_can_start_again() {
    recover_backup(false, AfterBackup::AddedComputer).await;
}

#[tokio::test]
async fn words_do_not_replace_a_newer_local_list() {
    recover_backup(false, AfterBackup::Words).await;
}

#[tokio::test]
async fn words_from_an_older_chain_leave_keys_behind() {
    recover_backup(false, AfterBackup::EarlierChain).await;
}

#[tokio::test]
async fn a_restart_on_the_same_line_can_pass_an_unused_pairing_after_review() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let old_folder = tempdir().unwrap();
    let new_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let name = Name::new("Office").unwrap();
    let mut old = Computer::open(old_folder.path()).unwrap();
    let mut new = Computer::open(new_folder.path()).unwrap();

    let (mut terminal, code) = admin(server_folder.path(), "first-start\n").await;
    let draft = old
        .prepare_start(&address, name.clone(), StartMode::First, &code)
        .await
        .unwrap();
    approve_start(&mut old, &mut terminal, draft).await;
    add_computer(&mut old, &mut new, &address).await;
    old.offer_computer(&address, name.clone()).await.unwrap();

    let (mut terminal, code) = admin(server_folder.path(), "new-start\n").await;
    let draft = new
        .prepare_start(&address, name.clone(), StartMode::Again, &code)
        .await
        .unwrap();
    approve_start(&mut new, &mut terminal, draft).await;

    let (_terminal, code) = admin(server_folder.path(), "new-start\n").await;
    assert!(matches!(
        old.check_start_mode(&address, &StartMode::Again),
        Err(Error::PendingStart)
    ));
    let review = old
        .review_address_for_setup(&address, Some(&code))
        .await
        .unwrap();
    assert!(!review.same_list());
    assert_eq!(old.address(), Some(&address));
    old.accept_address(review).unwrap();
    old.prepare_start(&address, name, StartMode::Again, &code)
        .await
        .unwrap();
    running.abort();
}

#[tokio::test]
async fn newer_words_keep_the_older_saved_main_key_without_advice() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let old_folder = tempdir().unwrap();
    let new_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let name = Name::new("Office").unwrap();
    let mut old = Computer::open(old_folder.path()).unwrap();
    let mut new = Computer::open(new_folder.path()).unwrap();

    let (mut terminal, start_code) = admin(server_folder.path(), "first-start\n").await;
    let draft = old
        .prepare_start(&address, name.clone(), StartMode::First, &start_code)
        .await
        .unwrap();
    approve_start(&mut old, &mut terminal, draft).await;
    add_computer(&mut old, &mut new, &address).await;

    let (mut terminal, start_code) = admin(server_folder.path(), "new-start\n").await;
    let draft = new
        .prepare_start(&address, name.clone(), StartMode::Again, &start_code)
        .await
        .unwrap();
    let newer_words = approve_start(&mut new, &mut terminal, draft).await;

    let (_terminal, start_code) = admin(server_folder.path(), "new-start\n").await;
    let draft = old
        .prepare_start(
            &address,
            name,
            StartMode::WithWords(&newer_words),
            &start_code,
        )
        .await
        .unwrap();
    assert!(draft.source_complete());
    assert!(!draft.saved_history_preferred());
    running.abort();
}

#[derive(Clone, Copy)]
enum AfterBackup {
    NewStart,
    AddedComputer,
    Words,
    EarlierChain,
}

async fn add_computer(computer: &mut Computer, guest: &mut Computer, address: &ServerAddress) {
    use essorun_core::devices::Kind;
    let offered = guest
        .offer_computer(address, Name::new("Guest").unwrap())
        .await
        .unwrap();
    let mut waiting = Box::pin(guest.wait_for_computer());
    let offer = tokio::select! {
        offer = computer.read_offer(&offered.code, Kind::Computer) => offer.unwrap(),
        _ = &mut waiting => panic!("the wait ended before there was an offer"),
    };
    let result = computer.add(offer).await.unwrap();
    let welcome = waiting.await.unwrap();
    guest.join_computer(welcome).await.unwrap();
    computer.acknowledge_edit(&result).unwrap();
}

async fn server_command(folder: &Path, command: &str) -> String {
    let mut socket = BufReader::new(
        UnixStream::connect(folder.join("server.sock"))
            .await
            .unwrap(),
    );
    socket
        .get_mut()
        .write_all(command.as_bytes())
        .await
        .unwrap();
    line(&mut socket).await
}

async fn rotate_door(folder: &Path) -> ServerAddress {
    assert!(
        server_command(folder, "new-door-key\n")
            .await
            .starts_with("Saved.")
    );
    server_command(folder, "address\n")
        .await
        .trim()
        .parse()
        .unwrap()
}

async fn recover_backup(legacy: bool, after: AfterBackup) {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let restored_folder = tempdir().unwrap();
    let computer_folder = tempdir().unwrap();
    let guest_folder = tempdir().unwrap();
    let name = Name::new("Office").unwrap();
    let mut computer = Computer::open(computer_folder.path()).unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let socket = server.socket_address().unwrap();
    let running = tokio::spawn(server.run());
    let (mut terminal, start_code) = admin(server_folder.path(), "first-start\n").await;
    let draft = computer
        .prepare_start(&address, name.clone(), StartMode::First, &start_code)
        .await
        .unwrap();
    let words = approve_start(&mut computer, &mut terminal, draft).await;
    running.abort();
    let _ = running.await;
    for file in ["server.db", "server.db-wal"] {
        let path = server_folder.path().join(file);
        if path.exists() {
            std::fs::copy(path, restored_folder.path().join(file)).unwrap();
        }
    }
    if legacy {
        let db = rusqlite::Connection::open(restored_folder.path().join("server.db")).unwrap();
        let latest: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        db.execute_batch(
            "DROP INDEX deleted_unseen; ALTER TABLE deleted DROP COLUMN unseen;
             DROP TABLE locked_connection;",
        )
        .unwrap();
        db.pragma_update(None, "user_version", latest - 2).unwrap();
    }

    let server = Server::bind(Config::for_tests_on(server_folder.path(), socket))
        .await
        .unwrap();
    let running = tokio::spawn(server.run());
    match after {
        AfterBackup::NewStart | AfterBackup::EarlierChain => {
            let (mut terminal, start_code) = admin(server_folder.path(), "new-start\n").await;
            let draft = computer
                .prepare_start(&address, name.clone(), StartMode::Again, &start_code)
                .await
                .unwrap();
            approve_start(&mut computer, &mut terminal, draft).await;
        }
        AfterBackup::AddedComputer | AfterBackup::Words => {
            let mut guest = Computer::open(guest_folder.path()).unwrap();
            add_computer(&mut computer, &mut guest, &address).await;
            if matches!(after, AfterBackup::AddedComputer) {
                computer = guest;
            }
        }
    }
    let rotated = rotate_door(server_folder.path()).await;
    computer.members().await.unwrap();
    assert_eq!(computer.address(), Some(&rotated));
    running.abort();
    let _ = running.await;

    let server = Server::bind(Config::for_tests_on(restored_folder.path(), socket).restoring())
        .await
        .unwrap();
    let restored = server.address().unwrap();
    // Both database-only copies lack the marker, so each starts with fresh keys.
    assert!(!address.same_server(&restored));
    let running = tokio::spawn(server.run());
    let (mut terminal, start_code) = admin(restored_folder.path(), "new-start\n").await;
    let review = computer
        .review_address_for_setup(&restored, Some(&start_code))
        .await
        .unwrap();
    computer.accept_address(review).unwrap();
    if matches!(after, AfterBackup::Words) {
        assert!(matches!(
            computer
                .prepare_start(
                    &restored,
                    name.clone(),
                    StartMode::WithWords(&words),
                    &start_code
                )
                .await,
            Err(Error::OlderRecovery),
        ));
    }
    if matches!(after, AfterBackup::EarlierChain) {
        let draft = computer
            .prepare_start(
                &restored,
                name.clone(),
                StartMode::WithWords(&words),
                &start_code,
            )
            .await
            .unwrap();
        assert!(draft.saved_history_preferred());
        assert!(!draft.source_complete());
    }
    let draft = computer
        .prepare_start(&restored, name, StartMode::Again, &start_code)
        .await
        .unwrap();
    assert!(draft.source_complete());
    approve_start(&mut computer, &mut terminal, draft).await;
    assert_eq!(computer.address(), Some(&restored));
    running.abort();
}

#[tokio::test]
async fn pairing_keeps_its_offer_when_the_door_key_changes() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    use essorun_core::devices::Kind;

    let folder = tempdir().unwrap();
    let owner_folder = tempdir().unwrap();
    let guest_folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let mut owner = Computer::open(owner_folder.path()).unwrap();
    let (mut terminal, start_code) = admin(folder.path(), "first-start\n").await;
    let draft = owner
        .prepare_start(
            &address,
            Name::new("Owner").unwrap(),
            StartMode::First,
            &start_code,
        )
        .await
        .unwrap();
    approve_start(&mut owner, &mut terminal, draft).await;
    let mut guest = Computer::open(guest_folder.path()).unwrap();
    let name = Name::new("Guest").unwrap();
    let offer = guest.offer_computer(&address, name.clone()).await.unwrap();
    let rotated = rotate_door(folder.path()).await;
    let resumed = guest.offer_computer(&rotated, name).await.unwrap();
    assert_eq!(offer.code.as_str(), resumed.code.as_str());
    assert_eq!(offer.words, resumed.words);
    let mut waiting = Box::pin(guest.wait_for_computer());
    let added = tokio::select! {
        offer = owner.read_offer(&resumed.code, Kind::Computer) => offer.unwrap(),
        _ = &mut waiting => panic!("the wait ended before there was an offer"),
    };
    let reply = owner.add(added).await.unwrap();
    let welcome = waiting.await.unwrap();
    let newest = rotate_door(folder.path()).await;
    guest.join_computer(welcome).await.unwrap();
    assert_eq!(guest.address(), Some(&newest));
    owner.acknowledge_edit(&reply).unwrap();
    running.abort();
}

#[tokio::test]
async fn a_start_interrupted_by_rotation_can_use_the_new_line() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();

    let folder = tempdir().unwrap();
    let home = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let running = tokio::spawn(server.run());
    let (terminal, start_code) = admin(folder.path(), "first-start\n").await;
    let mut computer = Computer::open(home.path()).unwrap();
    let name = Name::new("Computer").unwrap();
    let draft = computer
        .prepare_start(&address, name.clone(), StartMode::First, &start_code)
        .await
        .unwrap();
    let words = draft.words();
    let answers = draft
        .positions()
        .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
    let start = draft.check(answers).unwrap();
    let refreshed = rotate_door(folder.path()).await;
    assert!(matches!(
        computer.start(start).await,
        Err(Error::LoginRefused(_))
    ));
    assert!(computer.waiting_start().unwrap().is_none());
    drop(terminal);
    let (mut terminal, start_code) = admin(folder.path(), "first-start\n").await;
    let draft = computer
        .prepare_start(&refreshed, name, StartMode::First, &start_code)
        .await
        .unwrap();
    approve_start(&mut computer, &mut terminal, draft).await;
    assert_eq!(computer.address(), Some(&refreshed));
    running.abort();
}

#[tokio::test]
async fn wrong_words_are_named_on_an_open_and_on_a_closed_server() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let folders = [tempdir().unwrap(), tempdir().unwrap()];
    let [mut owner, mut fresh] = folders
        .each_ref()
        .map(|folder| Computer::open(folder.path()).unwrap());
    let name = Name::new("Office").unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let address = server.address().unwrap();
    let socket = server.socket_address().unwrap();
    let mut running = tokio::spawn(server.run());
    let (mut terminal, code) = admin(server_folder.path(), "first-start\n").await;
    let draft = owner
        .prepare_start(&address, name.clone(), StartMode::First, &code)
        .await
        .unwrap();
    approve_start(&mut owner, &mut terminal, draft).await;
    let other = essorun_core::recovery::RecoveryKey::random().to_secret_words();
    for closed in [false, true] {
        if closed {
            running.abort();
            let _ = running.await;
            let config = Config::for_tests_on(server_folder.path(), socket).restoring();
            running = tokio::spawn(Server::bind(config).await.unwrap().run());
        }
        let (_terminal, code) = admin(server_folder.path(), "new-start\n").await;
        let words = || StartMode::WithWords(&other);
        let result = fresh
            .prepare_start(&address, name.clone(), words(), &code)
            .await;
        let error = result.err().unwrap();
        assert!(matches!(error, Error::WrongRecovery), "{closed}: {error}");
        let result = owner
            .prepare_start(&address, name.clone(), words(), &code)
            .await;
        let error = result.err().unwrap();
        assert!(
            matches!(error, Error::WrongSavedRecovery),
            "{closed}: {error}"
        );
    }
    running.abort();
}

#[tokio::test]
async fn a_stopped_setup_resumes_in_the_same_approval() {
    resume_in_the_same_approval(false).await;
}

#[tokio::test]
async fn setup_resumes_while_the_server_still_holds_the_lost_connection() {
    resume_in_the_same_approval(true).await;
}

/// With a silent loss the server does not hear that the first connection is gone.
async fn resume_in_the_same_approval(silent: bool) {
    use tokio::{io::copy_bidirectional, net::TcpStream};
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let server_folder = tempdir().unwrap();
    let folder = tempdir().unwrap();
    let server = Server::bind(Config::for_tests(server_folder.path()))
        .await
        .unwrap();
    let backend = server.socket_address().unwrap();
    let address = server.address().unwrap();
    let (pin, door) = address.require_keys().unwrap();
    let running = tokio::spawn(server.run());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = ServerAddress::from(listener.local_addr().unwrap()).with_keys(*pin, door.clone());
    let (lose, lost) = tokio::sync::watch::channel(false);
    let proxy = tokio::spawn(async move {
        let mut kept = Vec::new();
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut server = TcpStream::connect(backend).await.unwrap();
            let mut lost = lost.clone();
            let later = *lost.borrow_and_update();
            kept.push(tokio::spawn(async move {
                tokio::select! {
                    _ = copy_bidirectional(&mut client, &mut server) => {}
                    _ = lost.changed(), if !later => std::future::pending().await,
                }
            }));
        }
    });

    let mut computer = Computer::open(folder.path()).unwrap();
    let (mut terminal, code) = admin(server_folder.path(), "first-start\n").await;
    let name = Name::new("Office").unwrap();
    let draft = computer
        .prepare_start(&address, name, StartMode::First, &code)
        .await
        .unwrap();
    let words = draft.words();
    let answers = draft
        .positions()
        .map(|pos| words.split_whitespace().nth(pos - 1).unwrap());
    let start = draft.check(answers).unwrap();
    tokio::select! {
        _ = computer.start(start) => panic!("nobody answered yet"),
        _ = async {
            line(&mut terminal).await;
            assert!(line(&mut terminal).await.starts_with("Type yes"));
            if silent {
                lose.send_replace(true);
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        } => {}
    }
    drop(computer);

    let mut computer = Computer::open(folder.path()).unwrap();
    assert!(!computer.check_start().await.unwrap());
    let (resumed, saved) = tokio::join!(computer.resume_start(&code), async {
        // The terminal shows nothing new when the proposal comes again.
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        terminal.get_mut().write_all(b"yes\n").await.unwrap();
        line(&mut terminal).await
    });
    resumed.unwrap();
    assert!(saved.starts_with("Saved."));
    proxy.abort();
    running.abort();
}

#[tokio::test]
async fn a_waiting_computer_comes_back_before_the_device_gives_up() {
    use essorun_connection::{Frame, Kind, Reader, State, limits, login, tls, write};
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    let folder = tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (config, public) = tls::server_config(&tls::generate_private_key().unwrap()).unwrap();
    let address = ServerAddress::from(listener.local_addr().unwrap())
        .with_keys(tls::fingerprint(&public), DoorKey::random());
    let acceptor = tokio_rustls::TlsAcceptor::from(config);
    let waits = tokio::spawn(async move {
        let mut waits = Vec::new();
        while waits.len() < 5 {
            let (stream, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(stream).await.unwrap();
            let (read, mut send) = tokio::io::split(stream);
            let mut read = Reader::new(read);
            let mut hello = login::VERSION.to_be_bytes().to_vec();
            hello.extend([7; 32]);
            for frame in [
                Frame::new(Kind::Challenge, hello),
                Frame::new(Kind::Identity, vec![0]),
            ] {
                write(&mut send, &frame).await.unwrap();
                if frame.kind == Kind::Challenge {
                    read.read(State::Small).await.unwrap();
                }
            }
            // The first connection only checks the address. Cut each later wait.
            if let Ok(frame) = read.read(State::Small).await {
                assert_eq!(frame.kind, Kind::PairWait);
                waits.push(std::time::Instant::now());
            }
        }
        waits
    });
    let mut computer = Computer::open(folder.path()).unwrap();
    let name = Name::new("Office").unwrap();
    computer.offer_computer(&address, name).await.unwrap();
    let waits = tokio::select! {
        waits = waits => waits.unwrap(),
        _ = computer.wait_for_computer() => panic!("the wait ended"),
    };
    for pair in waits.windows(2) {
        let pause = pair[1] - pair[0];
        assert!(
            pause < limits::PAIR_RETRY + std::time::Duration::from_secs(1),
            "{pause:?}"
        );
    }
}

#[tokio::test]
async fn a_short_pairing_welcome_wait_keeps_the_retry_delay() {
    #[cfg(target_os = "macos")]
    let (_keychain, _scope) = isolated_keychain();
    use essorun_connection::{
        Frame, Kind, Problem, Reader, Role, State, limits, login, tls, write,
    };
    use tokio::{
        net::TcpListener,
        time::{Instant, timeout},
    };

    let folder = tempdir().unwrap();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let (config, public) = tls::server_config(&tls::generate_private_key().unwrap()).unwrap();
    let address = ServerAddress::from(listener.local_addr().unwrap())
        .with_keys(tls::fingerprint(&public), DoorKey::random());
    let acceptor = tokio_rustls::TlsAcceptor::from(config);
    let fake = async {
        let mut last_cut = Instant::now();
        for attempt in 0..3 {
            let (stream, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(stream).await.unwrap();
            let (read, mut send) = tokio::io::split(stream);
            let mut reader = Reader::new(read);
            let mut challenge = login::VERSION.to_be_bytes().to_vec();
            challenge.extend(login::challenge().unwrap());
            write(&mut send, &Frame::new(Kind::Challenge, challenge))
                .await
                .unwrap();
            assert_eq!(reader.read(State::Small).await.unwrap().kind, Kind::Proof);
            write(
                &mut send,
                &Frame::new(Kind::Identity, vec![Role::Unknown as u8]),
            )
            .await
            .unwrap();
            if attempt == 0 {
                assert!(reader.read(State::Small).await.is_err());
                continue;
            }
            assert_eq!(
                reader.read(State::Small).await.unwrap().kind,
                Kind::PairWait
            );
            write(&mut send, &Frame::empty(Kind::Data)).await.unwrap();
            assert_eq!(
                reader.read(State::Small).await.unwrap().kind,
                Kind::TakeWelcome
            );
            write(&mut send, &Frame::problem(Problem::Missing))
                .await
                .unwrap();
            // Wait for the next poll so the client has handled Missing.
            assert_eq!(
                reader.read(State::Small).await.unwrap().kind,
                Kind::TakeWelcome
            );
            last_cut = Instant::now();
            send.shutdown().await.unwrap();
        }
        let _next = listener.accept().await.unwrap();
        last_cut.elapsed()
    };
    let mut computer = Computer::open(folder.path()).unwrap();
    let pause = timeout(limits::PAIR_OPEN, async {
        tokio::select! {
            pause = fake => pause,
            _ = async {
                computer.offer_computer(&address, Name::new("Office").unwrap()).await.unwrap();
                computer.wait_for_computer().await
            } => panic!("the pairing wait ended before reconnecting"),
        }
    })
    .await
    .unwrap();
    assert!(pause >= limits::RETRY_FIRST * 2, "{pause:?}");
}
