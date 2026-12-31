use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

use essorun_connection::{Client, Error, Kind, Reader, State, door, tls};
use essorun_core::{address::ServerAddress, keys::SigningKey};
use essorun_server::{Config, Server};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;

fn private_folder() -> tempfile::TempDir {
    let folder = tempfile::tempdir_in("/tmp").unwrap();
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o700)).unwrap();
    folder
}

async fn server_command(folder: &Path, name: &'static str, answer: &'static str) -> Output {
    let folder = PathBuf::from(folder);
    tokio::task::spawn_blocking(move || {
        let mut tool = Command::new(env!("CARGO_BIN_EXE_essorun-server"))
            .arg("--folder")
            .arg(folder)
            .arg(name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = tool.stdin.take().unwrap().write_all(answer.as_bytes());
        tool.wait_with_output().unwrap()
    })
    .await
    .unwrap()
}

fn address_line(output: &Output) -> ServerAddress {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.parse::<ServerAddress>().ok())
        .find(|line| line.keys().is_some())
        .expect("the output includes a full server line")
}

#[test]
fn the_program_exits_with_an_error_when_a_local_request_is_refused() {
    let area = tempfile::tempdir_in("/tmp").unwrap();
    let socket = UnixListener::bind(area.path().join("server.sock")).unwrap();
    let responder = std::thread::spawn(move || {
        let (mut client, _) = socket.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&client).read_line(&mut line).unwrap();
        assert_eq!(line, "address\n");
        writeln!(client, "The server has no address.").unwrap();
    });
    let outcome = Command::new(env!("CARGO_BIN_EXE_essorun-server"))
        .arg("--folder")
        .arg(area.path())
        .arg("address")
        .output()
        .unwrap();
    responder.join().unwrap();
    assert!(!outcome.status.success());
    assert!(String::from_utf8_lossy(&outcome.stdout).contains("The server has no address"));
}

#[test]
fn start_commands_require_an_interactive_terminal() {
    let area = private_folder();
    for mode in ["first-start", "new-start", "restore"] {
        let output = Command::new(env!("CARGO_BIN_EXE_essorun-server"))
            .arg("--folder")
            .arg(area.path())
            .arg(mode)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
    }
}
#[tokio::test]
async fn replacing_the_server_key_requires_yes_and_prints_the_current_line() {
    let area = private_folder();
    let folder = area.path();
    let server = Server::bind(Config::for_tests(folder)).await.unwrap();
    let original = server.address().unwrap();
    let task = tokio::spawn(server.run());

    let declined = server_command(folder, "new-server-key", "no\n").await;
    let warning = String::from_utf8_lossy(&declined.stdout);
    assert!(
        warning.contains("Type yes"),
        "{}",
        String::from_utf8_lossy(&declined.stderr)
    );
    assert_eq!(
        address_line(&server_command(folder, "address", "").await),
        original
    );

    let signer = SigningKey::random();
    let mut connected = Client::connect(original.clone(), &signer).await.unwrap();
    let mut unfinished_hello = TcpStream::connect(original.socket().unwrap())
        .await
        .unwrap();
    unfinished_hello.write_all(&[22]).await.unwrap();
    let (old_pin, old_door) = original.require_keys().unwrap();
    let token = door::new_token(old_door).unwrap();
    let token = rustls::pki_types::ServerName::try_from(token).unwrap();
    let tcp = TcpStream::connect(original.socket().unwrap())
        .await
        .unwrap();
    let handshake = TlsConnector::from(tls::client_config(*old_pin).unwrap())
        .connect(token, tcp)
        .await
        .unwrap();
    let mut waiting_to_sign_in = Reader::new(handshake);
    assert_eq!(
        waiting_to_sign_in.read(State::Small).await.unwrap().kind,
        Kind::Challenge
    );

    let changed = address_line(&server_command(folder, "new-server-key", "yes\n").await);
    let (new_pin, new_door) = changed.require_keys().unwrap();
    assert!(old_pin != new_pin);
    assert_ne!(old_door, new_door);
    assert_eq!(changed.socket(), original.socket());
    assert_eq!(
        address_line(&server_command(folder, "address", "").await),
        changed
    );
    assert!(
        timeout(Duration::from_secs(3), connected.receive())
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        timeout(
            Duration::from_secs(3),
            waiting_to_sign_in.read(State::Small)
        )
        .await
        .unwrap()
        .is_err()
    );
    let first = timeout(Duration::from_secs(3), unfinished_hello.read_u8())
        .await
        .unwrap();
    assert!(first.is_err());
    assert!(matches!(
        Client::connect(original, &signer).await,
        Err(Error::ServerKeyMismatch)
    ));
    Client::connect(changed, &signer).await.unwrap();
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn a_database_from_before_replacement_can_open_only_after_local_rekeying() {
    let area = private_folder();
    let folder = area.path();
    let initial = Server::bind(Config::for_tests(folder)).await.unwrap();
    let original = initial.address().unwrap();
    let listen = original.socket().unwrap();
    drop(initial);
    let database = folder.join("server.db");
    let backup = folder.join("before.db");
    fs::copy(&database, &backup).unwrap();

    let server = Server::bind(Config::for_tests_on(folder, listen))
        .await
        .unwrap();
    let task = tokio::spawn(server.run());
    let changed = address_line(&server_command(folder, "new-server-key", "yes\n").await);
    task.abort();
    let _ = task.await;

    let restarted = Server::bind(Config::for_tests_on(folder, listen))
        .await
        .unwrap();
    assert_eq!(restarted.address().unwrap(), changed);
    drop(restarted);
    let matching = folder.join("matching.db");
    fs::copy(&database, &matching).unwrap();
    fs::copy(&backup, &database).unwrap();
    let recovered = Server::bind(Config::for_tests_on(folder, listen))
        .await
        .unwrap();
    let task = tokio::spawn(recovered.run());
    assert!(tokio::net::TcpStream::connect(listen).await.is_err());
    let status = server_command(folder, "status", "").await;
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(
        status.starts_with("Closed for key recovery.") && status.contains("new-server-key"),
        "{status}"
    );
    let refused = server_command(folder, "address", "").await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stdout).contains("different server key"));
    task.abort();
    let _ = task.await;

    fs::copy(&matching, &database).unwrap();
    let matching = Server::bind(Config::for_tests_on(folder, listen))
        .await
        .unwrap();
    assert_eq!(matching.address().unwrap(), changed);
    drop(matching);

    fs::copy(&backup, &database).unwrap();
    let recovered = Server::bind(Config::for_tests_on(folder, listen).restoring())
        .await
        .unwrap();
    let task = tokio::spawn(recovered.run());
    let fresh = address_line(&server_command(folder, "new-server-key", "yes\n").await);
    assert!(fresh.require_keys().unwrap().0 != original.require_keys().unwrap().0);
    assert!(fresh.require_keys().unwrap().0 != changed.require_keys().unwrap().0);
    assert!(tokio::net::TcpStream::connect(listen).await.is_ok());
    let status = server_command(folder, "status", "").await;
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("Closed for restore."));
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn a_database_copied_without_its_marker_gets_fresh_keys() {
    let original = private_folder();
    let server = Server::bind(Config::for_tests(original.path()))
        .await
        .unwrap();
    let old = server.address().unwrap();
    drop(server);

    let restored = private_folder();
    fs::copy(
        original.path().join("server.db"),
        restored.path().join("server.db"),
    )
    .unwrap();
    let server = Server::bind(Config::for_tests(restored.path()))
        .await
        .unwrap();
    let task = tokio::spawn(server.run());
    let fresh = address_line(&server_command(restored.path(), "address", "").await);
    let (fresh_pin, fresh_door) = fresh.require_keys().unwrap();
    let (old_pin, old_door) = old.require_keys().unwrap();
    assert!(fresh_pin != old_pin);
    assert_ne!(fresh_door, old_door);
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn an_unreadable_key_marker_is_named() {
    let folder = private_folder();
    fs::write(folder.path().join("server-key.db"), "not a database").unwrap();
    let result = Server::bind(Config::for_tests(folder.path())).await;
    let error = result
        .err()
        .expect("an unreadable key marker must fail startup");
    assert!(error.to_string().contains("server-key.db"), "{error}");
}
