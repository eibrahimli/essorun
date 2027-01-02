use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

use essorun_connection::{Client, Error, Frame, Kind, Reader, Role, State, door, login, tls};
use essorun_core::{
    address::ServerAddress,
    devices::{DeviceList, Kind as MemberKind, Known},
    id::Id,
    keys::{DeviceKeys, SigningKey},
    name::Name,
    pairing::StartCode,
    recovery::RecoveryKey,
};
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

async fn bind_restartable_server(folder: &Path) -> Server {
    // Stay below the default ephemeral ranges on Linux and macOS so automatic
    // port allocation cannot take this port between restarts.
    const PORT_COUNT: u32 = 10_000;
    let start = std::process::id().wrapping_mul(97) % PORT_COUNT;
    for offset in 0..32 {
        let port = 20_000 + ((start + offset) % PORT_COUNT) as u16;
        let listen = ([127, 0, 0, 1], port).into();
        match Server::bind(Config::for_tests_on(folder, listen)).await {
            Ok(server) => return server,
            Err(error) if error.kind() == ErrorKind::AddrInUse => continue,
            Err(error) => panic!("Could not bind the test server on {listen}: {error}"),
        }
    }
    panic!("No free loopback port for the test server after 32 attempts");
}

async fn restart_server(config: impl Fn() -> Config) -> Server {
    use tokio::time::{Instant, sleep_until};

    // On macOS, a child spawned before close-on-exec is set can keep the port
    // bound until it exits. Give commands on a busy CI runner time to finish.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match Server::bind(config()).await {
            Err(error) if error.kind() == ErrorKind::AddrInUse => {
                let now = Instant::now();
                if now >= deadline {
                    panic!("Could not restart the test server: {error}");
                }
                sleep_until((now + Duration::from_millis(25)).min(deadline)).await;
            }
            result => return result.unwrap(),
        }
    }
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

fn server_tool(words: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_essorun-server"))
        .args(words)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn install_can_print_the_service_and_refuses_what_it_cannot_do() {
    let area = private_folder();
    let folder = area.path().to_str().unwrap();
    let printed = server_tool(&["install", "--print", "--listen", "10.0.0.1:443"]);
    assert!(printed.status.success());
    let unit = String::from_utf8(printed.stdout).unwrap();
    assert!(unit.starts_with("# Written by \"essorun-server install\"."));
    assert!(unit.contains("run --listen 10.0.0.1:443\n"), "{unit}");

    for (words, part) in [
        (&["install", "--listen", "10.0.0.1:443"][..], "interactive"),
        (
            &["install", "--print", "--listen", "1.1.1.1:443"],
            "--public",
        ),
        (
            &["install", "--print", "--public", "--listen", "1.1.1.1:443"],
            "not enabled yet",
        ),
        (
            &["--folder", folder, "install", "--listen", "10.0.0.1:443"],
            "Leave out --folder",
        ),
        (
            &[
                "--folder",
                folder,
                "run",
                "--public",
                "--listen",
                "1.1.1.1:443",
            ],
            "not enabled yet",
        ),
        (
            &["install", "--listen", "10.0.0.1:443\nUser=root"],
            "invalid",
        ),
        (&["install", "--print"], "--listen"),
    ] {
        let output = server_tool(words);
        assert!(!output.status.success(), "{words:?}");
        assert!(output.stdout.is_empty(), "{words:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(part), "{words:?}: {error}");
    }
    assert_eq!(fs::read_dir(area.path()).unwrap().count(), 0);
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
async fn first_start_shows_a_code_in_the_terminal_and_saves_after_yes() {
    let area = private_folder();
    let server = Server::bind(Config::for_tests(area.path())).await.unwrap();
    let address = server.address().unwrap();
    let task = tokio::spawn(server.run());
    let pty = nix::pty::openpty(None, None).unwrap();
    let mut screen = fs::File::from(pty.master);
    let slave = || Stdio::from(pty.slave.try_clone().unwrap());
    let mut tool = Command::new(env!("CARGO_BIN_EXE_essorun-server"))
        .arg("--folder")
        .arg(area.path())
        .arg("first-start")
        .stdin(slave())
        .stdout(slave())
        .stderr(slave())
        .spawn()
        .unwrap();
    let (send, mut lines) = tokio::sync::mpsc::unbounded_channel();
    let reader = BufReader::new(screen.try_clone().unwrap());
    // The thread ends when this test drops both ends of the terminal.
    std::thread::spawn(move || {
        for line in reader.lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    let mut through = async |start: &str| {
        timeout(Duration::from_secs(10), async {
            loop {
                let line = lines.recv().await.unwrap();
                if let Some(rest) = line.strip_prefix(start) {
                    return rest.trim().to_owned();
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the terminal did not show {start}"))
    };

    let code = StartCode::from_text(&through("Start code: ").await).unwrap();
    let keys = DeviceKeys::random();
    let owner = Known {
        id: Id::random(),
        device: keys.id(),
        kind: MemberKind::Computer,
        name: Name::new("Owner").unwrap(),
    };
    let first = DeviceList::start(&owner, &keys.signing, &RecoveryKey::random()).unwrap();
    let mut client = Client::connect(address.clone(), &keys.signing)
        .await
        .unwrap();
    for frame in [client.start_proof(&code), Frame::empty(Kind::Begin)] {
        assert_eq!(client.ask(frame).await.unwrap(), Frame::empty(Kind::Ok));
    }
    let asked = client.ask(Frame::new(Kind::Start, first.to_bytes()));
    let answered = async {
        let words = login::approval_words(first.link().to_bytes());
        assert!(through("Computer asks.").await.contains(&words));
        through("Type yes").await;
        screen.write_all(b"yes\n").unwrap();
        through("Saved.").await;
    };
    // The saved list ends this connection. The next login has the new role.
    assert!(tokio::join!(asked, answered).0.is_err());
    let client = Client::connect(address, &keys.signing).await.unwrap();
    assert_eq!(client.role(), Role::Device);
    let status = tokio::task::spawn_blocking(move || tool.wait()).await;
    assert!(status.unwrap().unwrap().success());
    task.abort();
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
    let initial = bind_restartable_server(folder).await;
    let original = initial.address().unwrap();
    let listen = original.socket().unwrap();
    drop(initial);
    let database = folder.join("server.db");
    let backup = folder.join("before.db");
    fs::copy(&database, &backup).unwrap();

    let server = restart_server(|| Config::for_tests_on(folder, listen)).await;
    let task = tokio::spawn(server.run());
    let changed = address_line(&server_command(folder, "new-server-key", "yes\n").await);
    task.abort();
    let _ = task.await;

    let restarted = restart_server(|| Config::for_tests_on(folder, listen)).await;
    assert_eq!(restarted.address().unwrap(), changed);
    drop(restarted);
    let matching = folder.join("matching.db");
    fs::copy(&database, &matching).unwrap();
    fs::copy(&backup, &database).unwrap();
    let recovered = restart_server(|| Config::for_tests_on(folder, listen)).await;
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
    let matching = restart_server(|| Config::for_tests_on(folder, listen)).await;
    assert_eq!(matching.address().unwrap(), changed);
    drop(matching);

    fs::copy(&backup, &database).unwrap();
    let recovered = restart_server(|| Config::for_tests_on(folder, listen).restoring()).await;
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
