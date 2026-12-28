use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::SocketAddr,
    os::{fd::AsFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use essorun_connection::{Frame, Kind, Reader, State, write};
use nix::poll::{PollFd, PollFlags, poll};

use crate::machine::{Machine, eventually};

#[test]
#[ignore = "the computer test starts this server process"]
fn server_process() {
    let Some(folder) = std::env::var_os("ESSORUN_COMPUTER_TEST_SERVER") else {
        return;
    };
    let folder = Path::new(&folder);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let config = std::env::var("ESSORUN_COMPUTER_TEST_ADDRESS")
                .ok()
                .map_or_else(
                    || essorun_server::Config::for_tests(folder),
                    |address| {
                        essorun_server::Config::for_tests_on(folder, address.parse().unwrap())
                    },
                );
            let config = if std::env::var_os("ESSORUN_COMPUTER_TEST_BACKUP").is_some() {
                config.restoring()
            } else {
                config
            };
            let server = essorun_server::Server::bind(config).await.unwrap();
            std::fs::write(
                folder.join("address"),
                server.address().unwrap().to_string(),
            )
            .unwrap();
            server.run().await.unwrap();
        });
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Relay {
    address: SocketAddr,
    loss: Arc<AtomicU8>,
    wire: Arc<Mutex<Vec<Vec<u8>>>>,
    _runtime: tokio::runtime::Runtime,
}

impl Relay {
    fn start(server: SocketAddr) -> Self {
        use tokio::{
            net::{TcpListener, TcpStream},
            sync::Mutex as AsyncMutex,
            task::JoinSet,
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listen = runtime
            .block_on(TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))))
            .unwrap();
        let address = listen.local_addr().unwrap();
        let loss = Arc::new(AtomicU8::new(0));
        let wire = Arc::new(Mutex::new(Vec::new()));
        let (fault, capture) = (loss.clone(), wire.clone());
        runtime.spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listen.accept() => {
                        let (client, _) = accepted.unwrap();
                        let (fault, capture) = (fault.clone(), capture.clone());
                        peers.spawn(async move {
                            let Ok(server) = TcpStream::connect(server).await else { return };
                            let (from_machine, to_machine) = client.into_split();
                            let (from_server, mut to_server) = server.into_split();
                            let to_machine = AsyncMutex::new(to_machine);
                            tokio::select! {
                                _ = async {
                                    let mut from_machine = Reader::new(from_machine);
                                    while let Ok(frame) = from_machine.read(State::Member).await {
                                        capture.lock().unwrap().push(frame.body.clone());
                                        if frame.kind == Kind::Answer && fault.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                                            // The daemon finished, but its answer never reaches the requester.
                                            if write(&mut *to_machine.lock().await, &Frame::empty(Kind::Ok)).await.is_err() { break; }
                                        } else if write(&mut to_server, &frame).await.is_err() { break; }
                                    }
                                } => {},
                                _ = async {
                                    let mut from_server = Reader::new(from_server);
                                    while let Ok(frame) = from_server.read(State::Member).await {
                                        capture.lock().unwrap().push(frame.body.clone());
                                        if write(&mut *to_machine.lock().await, &frame).await.is_err() { break; }
                                    }
                                } => {},
                            }
                        });
                    }
                    _ = peers.join_next(), if !peers.is_empty() => {}
                }
            }
        });
        Self {
            address,
            loss,
            wire,
            _runtime: runtime,
        }
    }

    fn contains(&self, text: &str) -> bool {
        self.wire.lock().unwrap().iter().any(|frame| {
            frame
                .windows(text.len())
                .any(|bytes| bytes == text.as_bytes())
        })
    }
}

fn server(folder: &Path, listen: Option<&str>, restore: bool) -> (Process, String) {
    match std::fs::remove_file(folder.join("address")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => panic!("could not clear the test server address: {error}"),
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "computer::server_process", "--ignored"])
        .env("ESSORUN_COMPUTER_TEST_SERVER", folder)
        .env_remove("ESSORUN_COMPUTER_TEST_ADDRESS")
        .env_remove("ESSORUN_COMPUTER_TEST_BACKUP")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(address) = listen {
        command.env("ESSORUN_COMPUTER_TEST_ADDRESS", address);
    }
    if restore {
        command.env("ESSORUN_COMPUTER_TEST_BACKUP", "1");
    }
    let child = Process(command.spawn().unwrap());
    let address: SocketAddr = eventually("the server address", || {
        std::fs::read_to_string(folder.join("address"))
            .ok()?
            .parse()
            .ok()
    });
    (child, address.to_string())
}

fn stopped_backup(folder: &Path, backup: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(backup)
        .unwrap();
    for file in ["server.db", "server.db-wal"] {
        let path = folder.join(file);
        if path.exists() {
            std::fs::copy(path, backup.join(file)).unwrap();
        }
    }
}

struct Terminal {
    tool: Process,
    pty: File,
    shown: String,
}

impl Terminal {
    fn run(machine: &Machine, args: &[&str]) -> Self {
        let pty = nix::pty::openpty(None, None).unwrap();
        let slave = File::from(pty.slave);
        let tool = machine
            .command(args)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .unwrap();
        Self {
            tool: Process(tool),
            pty: File::from(pty.master),
            shown: String::new(),
        }
    }

    fn send(&mut self, text: &str) {
        writeln!(self.pty, "{text}").unwrap();
    }

    fn through(&mut self, marker: &str) -> String {
        let end = Instant::now() + Duration::from_secs(22);
        loop {
            if let Some(at) = self.shown.find(marker) {
                let tail = self.shown.split_off(at + marker.len());
                return std::mem::replace(&mut self.shown, tail);
            }
            assert!(Instant::now() < end, "did not show {marker}");
            let mut fd = [PollFd::new(self.pty.as_fd(), PollFlags::POLLIN)];
            if poll(&mut fd, 250_u16).unwrap() > 0 {
                let mut bytes = [0; 1024];
                let used = self.pty.read(&mut bytes).unwrap_or_default();
                assert_ne!(used, 0, "ended before {marker}: {}", self.shown);
                self.shown
                    .push_str(&String::from_utf8_lossy(&bytes[..used]));
            }
        }
    }

    fn line(&mut self) -> String {
        self.through("\n").trim().to_owned()
    }

    fn finished(&mut self, worked: bool) {
        assert_eq!(
            eventually("the tool exits", || self.tool.0.try_wait().unwrap()).success(),
            worked
        );
    }
}

fn server_line(local: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();
    assert_ne!(local.read_line(&mut line).unwrap(), 0);
    line
}

fn admin(folder: &Path, command: &str) -> BufReader<UnixStream> {
    let socket = UnixStream::connect(folder.join("server.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(22)))
        .unwrap();
    let mut local = BufReader::new(socket);
    writeln!(local.get_mut(), "{command}").unwrap();
    assert!(server_line(&mut local).contains("Waiting for a device"));
    local
}

fn save_words(tool: &mut Terminal) -> String {
    tool.through("Save these 24 recovery words.\r\n");
    let words = tool.line();
    let all: Vec<_> = words.split_whitespace().collect();
    assert_eq!(all.len(), 24);
    for _ in 0..3 {
        tool.through("Word ");
        let prompt = tool.through("? ");
        let number: usize = prompt.trim_end_matches("? ").parse().unwrap();
        tool.send(all[number - 1]);
    }
    words
}

fn approve(tool: &mut Terminal, local: &mut BufReader<UnixStream>) {
    tool.through("Compare these words with the server.\r\n");
    let six = tool.line();
    assert_eq!(six.split_whitespace().count(), 6);
    assert!(server_line(local).contains(&six));
    assert!(server_line(local).starts_with("Type yes"));
    writeln!(local.get_mut(), "yes").unwrap();
    assert!(server_line(local).starts_with("Saved."));
    tool.through("This computer is set up.");
    tool.finished(true);
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "uses the real Keychain")]
fn first_start_pair_remove_and_get_back_in() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::new();
    let proxy = Relay::start(address.parse().unwrap());
    let mut runner = Machine::new();
    runner.start_through(proxy.address);
    runner.essorun(&["project", "add", "my-app"]).good();
    let other = Machine::new();
    let mut local = admin(&folder, "first-start");
    let mut first = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    let old = save_words(&mut first);
    approve(&mut first, &mut local);

    let mut pairing = Terminal::run(
        &runner,
        &["pair", "--server", &address, "--name", "Build machine"],
    );
    pairing.through("Enter this code on your connected device.\r\n");
    let code = pairing.line();
    pairing.through("Compare these words before adding the machine.\r\n");
    let before = pairing.line();
    let mut adding = Terminal::run(&computer, &["add", "machine", &code]);
    assert!(adding.through("Type yes to add it. ").contains(&before));
    adding.send("yes");
    adding.through("Compare these words after adding the device.\r\n");
    let after = adding.line();
    adding.finished(true);
    pairing.through("Compare these words after adding the machine.\r\n");
    assert_eq!(pairing.line(), after);
    pairing.through("Type yes to connect this machine. ");
    pairing.send("yes");
    pairing.finished(true);
    eventually("the paired machine confirms", || {
        let shown = computer.essorun(&["machines"]).good();
        (shown.contains("Build machine")
            && shown.contains("online")
            && !shown.contains("not confirmed"))
        .then_some(())
    });
    let text = "Private example sentence from the fake agent test";
    let confidential = "Private attachment bytes from the fake agent test";
    let file = computer.home().join("notes.txt");
    let mut contents = confidential.as_bytes().to_vec();
    contents.resize(essorun_core::attachments::PIECE_BYTES + 32, b' ');
    contents.extend_from_slice(confidential.as_bytes());
    std::fs::write(&file, contents).unwrap();
    let file = file.to_str().unwrap();
    let started = computer
        .essorun(&[
            "--json",
            "--machine",
            "Build machine",
            "start",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--file",
            file,
            text,
        ])
        .good();
    let reply: essorun_core::api::Reply = serde_json::from_str(&started).unwrap();
    let essorun_core::api::Reply::Session(info) = reply else {
        panic!("expected a session")
    };
    let session = info.id.to_string();
    assert!(runner.settled(&session).contains(text));
    eventually("the remote copy appears", || {
        let listing = computer
            .essorun(&["--machine", "Build machine", "list"])
            .good();
        listing.contains(info.id.short()).then_some(())
    });
    drop(running);
    let backup = root.path().join("older-copies");
    stopped_backup(&folder, &backup);
    let (running, _) = server(&folder, Some(&address), false);
    eventually("the paired machine returns after the backup", || {
        computer
            .essorun(&["machines"])
            .good()
            .contains("online")
            .then_some(())
    });
    let update = "Private message sent while following the copy";
    let mut watching = Terminal::run(
        &computer,
        &["--machine", "Build machine", "open", &session, "--all"],
    );
    watching.through(text);
    computer
        .essorun(&["--machine", "Build machine", "say", &session, update])
        .good();
    watching.through(update);
    watching.send("/leave");
    watching.finished(true);

    assert!(runner.settled(&session).contains(update));
    let lost = "Private message with a lost answer";
    let repeat = essorun_core::id::Id::random();
    proxy.loss.store(1, Ordering::SeqCst);
    let mut interrupted = Terminal::run(
        &computer,
        &[
            "--machine",
            "Build machine",
            "say",
            &session,
            "--repeat",
            repeat.as_str(),
            lost,
        ],
    );
    eventually("the daemon's answer was lost", || {
        (proxy.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    interrupted.tool.0.kill().unwrap();
    interrupted.finished(false);
    computer
        .essorun(&["--machine", "Build machine", "retry-saved", repeat.as_str()])
        .good();
    assert!(runner.settled(&session).contains(lost));
    assert_eq!(
        runner
            .messages()
            .iter()
            .filter(|message| message.contains(lost))
            .count(),
        1
    );

    let renamed = "Private title set before the connection ended";
    proxy.loss.store(1, Ordering::SeqCst);
    let change = computer
        .command(&["--machine", "Build machine", "rename", &session, renamed])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    eventually("the rename answer was lost", || {
        (proxy.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    drop(running);
    let answer = change.wait_with_output().unwrap();
    assert!(!answer.status.success());
    let error = String::from_utf8_lossy(&answer.stderr);
    assert!(
        error.contains("It is not known whether this arrived"),
        "{error}"
    );
    assert!(error.contains(" list"), "{error}");
    let (running, _) = server(&folder, Some(&address), false);
    eventually("the copy shows the new title", || {
        computer
            .essorun(&["--machine", "Build machine", "list"])
            .good()
            .contains(renamed)
            .then_some(())
    });
    runner.stop();
    let copied = computer
        .typing(
            &["--machine", "Build machine", "open", &session, "--all"],
            "",
        )
        .good();
    assert!(copied.contains(text));
    assert!(copied.contains("last known"));
    assert!(copied.contains(lost));

    drop(running);
    let (older, _) = server(&backup, Some(&address), false);
    let rollback = computer
        .essorun(&["--machine", "Build machine", "list"])
        .bad();
    assert!(rollback.contains("older"), "{rollback}");
    drop(older);
    let (_running, _) = server(&folder, Some(&address), false);

    let saved_id = essorun_core::id::Id::random();
    let saved_text = "Private text entered while the machine was off";
    std::fs::write(file, confidential).unwrap();
    let offline = computer
        .essorun(&[
            "--machine",
            "Build machine",
            "start",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--repeat",
            saved_id.as_str(),
            "--file",
            file,
            saved_text,
        ])
        .bad();
    assert!(offline.contains("Not sent"), "{offline}");
    assert!(offline.contains(saved_id.as_str()), "{offline}");
    runner.start_through(proxy.address);
    eventually("the paired machine returns", || {
        computer
            .essorun(&["machines"])
            .good()
            .contains("online")
            .then_some(())
    });
    computer
        .essorun(&[
            "--machine",
            "Build machine",
            "retry-saved",
            saved_id.as_str(),
        ])
        .good();
    assert!(runner.settled(saved_id.as_str()).contains(saved_text));

    let mut joining = Terminal::run(
        &other,
        &[
            "setup",
            "--server",
            &address,
            "--join",
            "--name",
            "Second computer",
        ],
    );
    joining.through("Enter this code on your connected computer.\r\n");
    let code = joining.line();
    joining.through("Compare these words before adding this computer.\r\n");
    let before = joining.line();
    let mut adding = Terminal::run(&computer, &["add", "computer", &code]);
    assert!(adding.through("Type yes to add it. ").contains(&before));
    adding.send("yes");
    adding.through("Compare these words after adding the device.\r\n");
    let after = adding.line();
    adding.finished(true);
    joining.through("Compare these words after adding this computer.\r\n");
    assert_eq!(joining.line(), after);
    joining.through("Type yes to connect this computer. ");
    joining.send("yes");
    joining.finished(true);
    assert!(
        computer
            .essorun(&["devices"])
            .good()
            .starts_with("New. Second computer")
    );
    assert!(other.essorun(&["devices"]).good().contains("Office"));
    assert!(
        computer
            .essorun(&["devices"])
            .good()
            .lines()
            .all(|line| !line.starts_with("New. "))
    );

    let mut removal = Terminal::run(&computer, &["remove", "Build machine"]);
    removal.through("Type yes to remove it. ");
    removal.send("yes");
    removal.through("Removed Build machine.");
    removal.finished(true);
    assert!(
        !computer
            .essorun(&["machines"])
            .good()
            .contains("Build machine")
    );

    let mut removal = Terminal::run(&computer, &["remove", "Second computer"]);
    removal.through("Type yes to remove it. ");
    removal.send("yes");
    removal.through("Removed Second computer.");
    removal.finished(true);
    assert!(
        other
            .essorun(&["devices"])
            .bad()
            .contains("out of the signed list")
    );

    let mut rotate = Terminal::run(&computer, &["new-words"]);
    let rotated = save_words(&mut rotate);
    assert!(rotated != old);
    rotate.through("The new recovery words are in use.");
    rotate.finished(true);

    let recovered = Machine::new();
    let mut local = admin(&folder, "new-start");
    let mut wrong = Terminal::run(&recovered, &["setup", "--server", &address, "--with-words"]);
    wrong.through("Enter your 24 recovery words. ");
    wrong.send(&old);
    wrong.through("These recovery words do not match the list on the server.");
    wrong.finished(false);
    let mut recovery = Terminal::run(
        &recovered,
        &[
            "setup",
            "--server",
            &address,
            "--with-words",
            "--name",
            "Recovered",
        ],
    );
    recovery.through("Enter your 24 recovery words. ");
    recovery.send(&rotated);
    let new = save_words(&mut recovery);
    assert!(new != old && new != rotated);
    approve(&mut recovery, &mut local);
    let reason = computer.essorun(&["devices"]).bad();
    assert!(
        reason.contains("out of the signed list")
            || reason.contains("signed lists differ")
            || reason.contains("did not recognize this computer"),
        "{reason}"
    );
    assert!(recovered.essorun(&["devices"]).good().contains("Recovered"));
    for file in std::fs::read_dir(&folder).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() {
            let bytes = std::fs::read(file.path()).unwrap();
            for plain in [
                text,
                confidential,
                update,
                saved_text,
                lost,
                renamed,
                "Build machine",
                "Second computer",
                &old,
                &rotated,
                &new,
            ] {
                assert!(
                    !bytes
                        .windows(plain.len())
                        .any(|part| part == plain.as_bytes())
                );
                assert!(!proxy.contains(plain));
            }
        }
    }
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "uses the real Keychain")]
fn killed_setup_reuses_its_proposal_and_words_recover_a_backup() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::new();
    let args = ["setup", "--server", &address, "--name", "Office"];
    let mut local = admin(&folder, "first-start");
    let mut first = Terminal::run(&computer, &args);
    let old = save_words(&mut first);
    first.through("Compare these words with the server.\r\n");
    let six = first.line();
    assert!(server_line(&mut local).contains(&six));
    assert!(server_line(&mut local).starts_with("Type yes"));
    assert!(
        computer
            .essorun(&["devices"])
            .bad()
            .contains("Set up this computer")
    );
    let mut concurrent = Terminal::run(&computer, &args);
    concurrent.through("Another Essorun process is using this computer's saved settings.");
    concurrent.through("Forget this saved operation on this computer?");
    concurrent.send("no");
    concurrent.finished(false);
    first.tool.0.kill().unwrap();
    first.finished(false);
    drop((local, running));

    let (running, _) = server(&folder, Some(&address), false);
    let mut local = admin(&folder, "first-start");
    let mut resumed = Terminal::run(&computer, &args);
    resumed.through("Compare these words with the server.\r\n");
    assert_eq!(resumed.line(), six);
    resumed.through("Send the saved setup again? Type yes to continue. ");
    resumed.send("yes");
    assert!(server_line(&mut local).contains(&six));
    assert!(server_line(&mut local).starts_with("Type yes"));
    writeln!(local.get_mut(), "yes").unwrap();
    assert!(server_line(&mut local).starts_with("Saved."));
    resumed.through("This computer is set up.");
    resumed.finished(true);

    // Take a stopped SQLite backup, including the WAL from the same server.
    drop(running);
    let backup = root.path().join("backup");
    stopped_backup(&folder, &backup);

    // Write a change after the backup, so the restored list really is older.
    let (running, _) = server(&folder, Some(&address), false);
    let mut rotate = Terminal::run(&computer, &["new-words"]);
    save_words(&mut rotate);
    rotate.through("The new recovery words are in use.");
    rotate.finished(true);
    drop(running);

    let (running, _) = server(&backup, Some(&address), false);
    assert!(computer.essorun(&["devices"]).bad().contains("older list"));
    drop(running);

    let (running, _) = server(&backup, Some(&address), true);
    let local = admin(&backup, "new-start");
    let mut older = Terminal::run(&computer, &["setup", "--server", &address, "--with-words"]);
    older.through("Enter your 24 recovery words. ");
    older.send(&old);
    older.through(
        "This computer has a newer signed list. Use essorun setup --server <address> --new-start.",
    );
    older.finished(false);
    drop((local, running));
    let (_running, _) = server(&backup, Some(&address), true);
    let mut local = admin(&backup, "new-start");
    let recovered = Machine::new();
    let mut recovery = Terminal::run(
        &recovered,
        &[
            "setup",
            "--server",
            &address,
            "--with-words",
            "--name",
            "Recovered",
        ],
    );
    recovery.through("Enter your 24 recovery words. ");
    recovery.send(&old);
    let new = save_words(&mut recovery);
    assert!(new != old);
    approve(&mut recovery, &mut local);
    assert!(recovered.essorun(&["devices"]).good().contains("Recovered"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "uses the real Keychain")]
fn moving_address_requires_agreement_and_keeps_the_old_profile_until_success() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::new();
    let mut local = admin(&folder, "first-start");
    let mut initial = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    save_words(&mut initial);
    approve(&mut initial, &mut local);
    drop(running);

    let (_running, moved) = server(&folder, None, false);
    assert_ne!(address, moved);
    let mut move_address = Terminal::run(&computer, &["setup", "--server", &moved]);
    move_address
        .through("The server shows your signed list. Use this address? Type yes to continue. ");
    move_address.send("yes");
    move_address.through("The server address was updated.");
    move_address.finished(true);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));

    let other = root.path().join("other");
    let (_other, other_address) = server(&other, None, false);
    let args = [
        "setup",
        "--server",
        &other_address,
        "--name",
        "Other office",
    ];
    let mut begun = Terminal::run(&computer, &args);
    begun.through("This computer will lose its keys for the old server after setup or pairing on the new one. Type yes to continue. ");
    begun.send("yes");
    begun.through(
        "Run sudo essorun-server --folder <path> first-start on the server and try again.",
    );
    begun.finished(false);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "uses the real Keychain")]
fn a_saved_first_start_can_be_forgotten_after_another_computer_wins() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let first = Machine::new();
    let mut local = admin(&folder, "first-start");
    let args = ["setup", "--server", &address, "--name", "First computer"];
    let mut interrupted = Terminal::run(&first, &args);
    save_words(&mut interrupted);
    assert!(server_line(&mut local).contains("Compare these words"));
    assert!(server_line(&mut local).starts_with("Type yes"));
    interrupted.tool.0.kill().unwrap();
    interrupted.finished(false);
    drop((local, running));

    let (_running, _) = server(&folder, Some(&address), false);
    let mut local = admin(&folder, "first-start");
    let other = Machine::new();
    let mut setup = Terminal::run(
        &other,
        &["setup", "--server", &address, "--name", "Second computer"],
    );
    save_words(&mut setup);
    approve(&mut setup, &mut local);

    let mut retry = Terminal::run(&first, &args);
    retry.through("Send the saved setup again? Type yes to continue. ");
    retry.send("no");
    retry.through("only the recovery words from that setup get you back in");
    retry.through("Forget this saved operation on this computer? Type yes to continue. ");
    retry.send("yes");
    retry.through("Forgot the saved operation on this computer.");
    retry.finished(false);
    assert!(
        first
            .essorun(&["devices"])
            .bad()
            .contains("Set up this computer")
    );
    let devices = other.essorun(&["devices"]).good();
    assert!(devices.contains("Second computer"));
    assert!(!devices.contains("First computer"));
}
