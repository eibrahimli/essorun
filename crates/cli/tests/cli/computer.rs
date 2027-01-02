use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    net::SocketAddr,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use essorun_connection::{Frame, Kind, Reader, State, write};
use essorun_core::{address::ServerAddress, pairing::StartCode};
use nix::poll::{PollFd, PollFlags, poll};

use crate::machine::{Machine, eventually};

mod trouble;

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
                server.address().unwrap().to_secret_text().as_bytes(),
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
    gate: Arc<AtomicU8>,
    welcome_fault: Arc<AtomicU8>,
    offers: Arc<Mutex<Vec<Vec<u8>>>>,
    pair_waits: Arc<Mutex<Vec<Vec<u8>>>>,
    cut_pair_wait: Arc<AtomicBool>,
    wire: Arc<Mutex<Vec<Vec<u8>>>>,
    _runtime: tokio::runtime::Runtime,
}

impl Relay {
    fn start(folder: &Path, backend: SocketAddr) -> Self {
        use tokio::{net::TcpListener, sync::Mutex as AsyncMutex, task::JoinSet};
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
        let gate = Arc::new(AtomicU8::new(0));
        let welcome_fault = Arc::new(AtomicU8::new(0));
        let offers = Arc::new(Mutex::new(Vec::new()));
        let pair_waits = Arc::new(Mutex::new(Vec::new()));
        let cut_pair_wait = Arc::new(AtomicBool::new(false));
        let wire = Arc::new(Mutex::new(Vec::new()));
        let (fault, capture) = (loss.clone(), wire.clone());
        let selected = gate.clone();
        let drop_welcome = welcome_fault.clone();
        let folder = folder.to_owned();
        let seen_offers = offers.clone();
        let (seen_waits, cut_wait) = (pair_waits.clone(), cut_pair_wait.clone());
        runtime.spawn(async move {
            let mut peers = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listen.accept() => {
                        let (client, _) = accepted.unwrap();
                        if drop_welcome.compare_exchange(2, 3, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                            // Refuse the first reconnect after the welcome poll is cut.
                            continue;
                        }
                        let folder = folder.clone();
                        let (fault, capture) = (fault.clone(), capture.clone());
                        let selected = selected.clone();
                        let seen_offers = seen_offers.clone();
                        let drop_welcome = drop_welcome.clone();
                        let (seen_waits, cut_wait) = (seen_waits.clone(), cut_wait.clone());
                        peers.spawn(async move {
                            let _ = essorun_server::test_frames::relay(&folder, client, backend, async move |client, server| {
                            let (from_machine, to_machine) = client.into_split();
                            let (from_server, mut to_server) = server.into_split();
                            let to_machine = AsyncMutex::new(to_machine);
                            let gated = AtomicBool::new(false);
                            tokio::select! {
                                _ = async {
                                    let mut from_machine = Reader::new(from_machine);
                                    while let Ok(frame) = from_machine.read(State::Member).await {
                                        capture.lock().unwrap().push(frame.body.clone());
                                        if frame.kind == Kind::Offer { seen_offers.lock().unwrap().push(frame.body.clone()); }
                                        if frame.kind == Kind::TakeWelcome
                                            && drop_welcome.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok()
                                        {
                                            break;
                                        }
                                        if selected.compare_exchange(frame.kind as u8, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                                            if frame.kind == Kind::Inventory { break; }
                                            gated.store(true, Ordering::SeqCst);
                                        }
                                        if frame.kind == Kind::Answer && fault.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                                            // The daemon finished, but its answer never reaches the requester.
                                            if write(&mut *to_machine.lock().await, &Frame::empty(Kind::Ok)).await.is_err() { break; }
                                        } else {
                                            if frame.kind == Kind::Answer { let _ = fault.compare_exchange(3, 1, Ordering::SeqCst, Ordering::SeqCst); }
                                            if write(&mut to_server, &frame).await.is_err() { break; }
                                        }
                                        if frame.kind == Kind::PairWait {
                                            seen_waits.lock().unwrap().push(frame.body);
                                            if cut_wait.swap(false, Ordering::SeqCst) { break; }
                                        }
                                    }
                                } => {},
                                _ = async {
                                    let mut from_server = Reader::new(from_server);
                                    while let Ok(frame) = from_server.read(State::Member).await {
                                        capture.lock().unwrap().push(frame.body.clone());
                                        if frame.kind.is_reply() && gated.swap(false, Ordering::SeqCst) {
                                            assert_eq!(frame.kind, Kind::Ok);
                                            selected.store(u8::MAX, Ordering::SeqCst);
                                            continue;
                                        }
                                        if write(&mut *to_machine.lock().await, &frame).await.is_err() { break; }
                                    }
                                } => {},
                            }
                            }).await;
                        });
                    }
                    _ = peers.join_next(), if !peers.is_empty() => {}
                }
            }
        });
        Self {
            address,
            loss,
            gate,
            welcome_fault,
            offers,
            pair_waits,
            cut_pair_wait,
            wire,
            _runtime: runtime,
        }
    }

    fn withhold(&self, kind: Kind) {
        self.gate.store(kind as u8, Ordering::SeqCst);
    }

    fn withheld(&self) -> bool {
        self.gate.load(Ordering::SeqCst) == u8::MAX
    }

    fn kill_after_reply(&self, tool: &mut Terminal) {
        eventually("the server answered the selected request", || {
            self.withheld().then_some(())
        });
        tool.tool.0.kill().unwrap();
        tool.finished(false);
    }

    fn contains(&self, text: &str) -> bool {
        self.wire
            .lock()
            .unwrap()
            .iter()
            .any(|frame| contains_text(frame, text))
    }

    fn rejoined_pair_wait(&self) {
        eventually("the applicant reconnects and waits again", || {
            let waits = self.pair_waits.lock().unwrap();
            (waits.len() >= 2).then(|| assert_eq!(waits[0], waits[1]))
        });
        assert!(self.offers.lock().unwrap().is_empty());
    }
}

fn contains_text(bytes: &[u8], text: &str) -> bool {
    let first = text.as_bytes()[0];
    bytes
        .iter()
        .enumerate()
        .any(|(at, &byte)| byte == first && bytes[at..].starts_with(text.as_bytes()))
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
        command.env("ESSORUN_COMPUTER_TEST_ADDRESS", target(address).to_string());
    }
    if restore {
        command.env("ESSORUN_COMPUTER_TEST_BACKUP", "1");
    }
    let child = Process(command.spawn().unwrap());
    let address: ServerAddress = eventually("the server address", || {
        std::fs::read_to_string(folder.join("address"))
            .ok()?
            .parse()
            .ok()
    });
    (child, address.to_secret_text().to_string())
}

fn target(address: &str) -> SocketAddr {
    address.parse::<ServerAddress>().unwrap().socket().unwrap()
}

fn with_endpoint(address: &str, endpoint: &str) -> String {
    let saved: ServerAddress = address.parse().unwrap();
    let (pin, door) = saved.require_keys().unwrap();
    endpoint
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(*pin, door.clone())
        .to_secret_text()
        .to_string()
}

struct PortForward {
    address: SocketAddr,
    _runtime: tokio::runtime::Runtime,
}

impl PortForward {
    fn start(backend: SocketAddr) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let address = listener.local_addr().unwrap();
        runtime.spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    if let Ok(mut server) = tokio::net::TcpStream::connect(backend).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    }
                });
            }
        });
        Self {
            address,
            _runtime: runtime,
        }
    }
}
fn stopped_backup(folder: &Path, backup: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(backup)
        .unwrap();
    for file in ["server.db", "server.db-wal", "server-key.db"] {
        let path = folder.join(file);
        if path.exists() {
            std::fs::copy(path, backup.join(file)).unwrap();
        }
    }
}

pub struct Terminal {
    tool: Process,
    pty: File,
    slave: File,
    output: Receiver<Vec<u8>>,
    exited: Arc<AtomicBool>,
    shown: Vec<u8>,
}

impl Terminal {
    pub fn run(machine: &Machine, args: &[&str]) -> Self {
        Self::spawn(machine.command(args))
    }

    fn spawn(mut command: Command) -> Self {
        let pty = nix::pty::openpty(None, None).unwrap();
        // Keep close-on-exec copies so unrelated fixture processes do not hold the PTY.
        let master = File::from(pty.master).try_clone().unwrap();
        let slave = File::from(pty.slave).try_clone().unwrap();
        let child = command
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        drop(command);

        let (send, output) = mpsc::channel();
        let exited = Arc::new(AtomicBool::new(false));
        let (mut reader, done) = (master.try_clone().unwrap(), exited.clone());
        std::thread::spawn(move || {
            let mut bytes = [0; 4096];
            loop {
                // Drain the screen even while the test waits on something else.
                // Poll so an idle terminal can also stop when the test drops it.
                let wait = if done.load(Ordering::Relaxed) {
                    0u16
                } else {
                    50
                };
                let mut fd = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fd, wait) {
                    Err(nix::errno::Errno::EINTR) => continue,
                    Ok(0) if wait != 0 => continue,
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                match reader.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(used) => {
                        if send.send(bytes[..used].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        Self {
            tool: Process(child),
            pty: master,
            // macOS may discard unread output when the last slave closes.
            slave,
            output,
            exited,
            shown: Vec::new(),
        }
    }

    pub fn send(&mut self, text: &str) {
        writeln!(self.pty, "{text}").unwrap();
    }

    pub fn through(&mut self, marker: &str) -> String {
        self.through_within(marker, Duration::from_secs(22))
    }

    fn through_within(&mut self, marker: &str, wait: Duration) -> String {
        let end = Instant::now() + wait;
        loop {
            if let Some(at) = self
                .shown
                .windows(marker.len())
                .position(|part| part == marker.as_bytes())
            {
                let tail = self.shown.split_off(at + marker.len());
                return String::from_utf8_lossy(&std::mem::replace(&mut self.shown, tail))
                    .into_owned();
            }
            assert!(Instant::now() < end, "did not show {marker}");
            let bytes = self
                .output
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!(
                        "waiting for {marker}: {error}: {}",
                        String::from_utf8_lossy(&self.shown)
                    )
                });
            self.shown.extend(bytes);
        }
    }

    fn line(&mut self) -> String {
        self.through("\n").trim().to_owned()
    }

    pub fn finished(&mut self, worked: bool) {
        let status = eventually("the tool exits", || self.tool.0.try_wait().unwrap());
        self.read_after_exit();
        assert_eq!(
            status.success(),
            worked,
            "{}",
            String::from_utf8_lossy(&self.shown),
        );
    }

    fn read_after_exit(&mut self) {
        self.exited.store(true, Ordering::Relaxed);
        let end = Instant::now() + Duration::from_secs(1);
        while let Ok(bytes) = self
            .output
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            self.shown.extend(bytes);
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.exited.store(true, Ordering::Relaxed);
    }
}

#[test]
fn a_tool_can_exit_after_more_output_than_the_terminal_can_hold() {
    let mut command = Command::new("sh");
    command.args(["-c", "printf '%262144s\\n' 'all output read'"]);
    let mut terminal = Terminal::spawn(command);

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = terminal.tool.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "the tool stalled writing to the terminal"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success());
    terminal.read_after_exit();
    assert_eq!(terminal.through("all output read").len(), 262144);
}

fn server_line(local: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();
    assert_ne!(local.read_line(&mut line).unwrap(), 0);
    line
}

fn admin(folder: &Path, command: &str) -> (BufReader<UnixStream>, StartCode) {
    let socket = UnixStream::connect(folder.join("server.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(22)))
        .unwrap();
    let mut local = BufReader::new(socket);
    writeln!(local.get_mut(), "{command}").unwrap();
    if command == "first-start" {
        assert!(
            server_line(&mut local)
                .trim_end()
                .parse::<ServerAddress>()
                .unwrap()
                .keys()
                .is_some()
        );
    }
    let shown = server_line(&mut local);
    let code = StartCode::from_text(shown.trim().strip_prefix("Start code: ").unwrap()).unwrap();
    assert!(server_line(&mut local).contains("Waiting for a device"));
    (local, code)
}

fn enter_start_code(tool: &mut Terminal, code: &StartCode) {
    tool.through("Enter the start code. ");
    tool.send(&code.to_secret_text());
}

fn new_server_line(folder: &Path) -> String {
    let socket = UnixStream::connect(folder.join("server.sock")).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(22)))
        .unwrap();
    let mut local = BufReader::new(socket);
    writeln!(local.get_mut(), "new-server-key").unwrap();
    assert!(server_line(&mut local).contains("Every device and machine"));
    assert!(server_line(&mut local).starts_with("Type yes"));
    writeln!(local.get_mut(), "yes").unwrap();
    assert!(server_line(&mut local).starts_with("Saved."));
    server_line(&mut local).trim_end().to_owned()
}

fn save_words(tool: &mut Terminal) -> String {
    tool.through("Save these 24 recovery words.\r\n");
    let words = tool.line();
    answer_word_checks(tool, &words);
    words
}

fn answer_word_checks(tool: &mut Terminal, words: &str) {
    let all: Vec<_> = words.split_whitespace().collect();
    assert_eq!(all.len(), 24);
    for _ in 0..3 {
        tool.through("Word ");
        let prompt = tool.through("? ");
        let number: usize = prompt.trim_end_matches("? ").parse().unwrap();
        tool.send(all[number - 1]);
    }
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

fn pair_machine(computer: &Machine, runner: &Machine, address: &str) {
    pair_machine_after(computer, runner, address, || {});
}

fn pair_machine_after(
    computer: &Machine,
    runner: &Machine,
    address: &str,
    before_add: impl FnOnce(),
) {
    let mut pairing = Terminal::run(runner, &["pair", "--name", "Build machine"]);
    pairing.through("Paste the server line: ");
    let (prefix, door) = address.rsplit_once('/').unwrap();
    let (left, right) = door.split_at(door.len() / 2);
    pairing.send(&format!("{prefix}/{left} {right}"));
    let shown = pairing.through("Enter this code on your connected device.\r\n");
    assert!(!shown.contains(address));
    let code = pairing.line();
    pairing.through("Compare these words before adding the machine.\r\n");
    let before = pairing.line();
    before_add();
    let mut adding = Terminal::run(computer, &["add", "machine", &code]);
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
        shown
            .lines()
            .any(|row| {
                row.contains("Build machine")
                    && row.contains(" · online")
                    && !row.contains("not confirmed")
            })
            .then_some(())
    });
}

fn pair_computer(owner: &Machine, joining: &mut Terminal) {
    pair_computer_after(owner, joining, || {});
}

fn pair_computer_after(owner: &Machine, joining: &mut Terminal, before_add: impl FnOnce()) {
    joining.through("Enter this code on your connected computer.\r\n");
    let code = joining.line();
    joining.through("Compare these words before adding this computer.\r\n");
    let before = joining.line();
    before_add();
    let mut adding = Terminal::run(owner, &["add", "computer", &code]);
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
}

fn pairing_through_relay(folder: &Path) -> (Process, Machine, Relay, String) {
    let (server, address) = server(folder, None, false);
    let owner = Machine::computer();
    let (mut local, start_code) = admin(folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &address]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);

    let relay = Relay::start(folder, target(&address));
    let through = with_endpoint(&address, &relay.address.to_string());
    (server, owner, relay, through)
}

#[test]
fn a_machine_retries_a_refused_reconnect_without_another_pairing_offer() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, owner, relay, through) = pairing_through_relay(&root.path().join("server"));
    relay.welcome_fault.store(1, Ordering::SeqCst);
    let runner = Machine::running();
    pair_machine(&owner, &runner, &through);
    assert_eq!(relay.welcome_fault.load(Ordering::SeqCst), 3);
    assert_eq!(relay.offers.lock().unwrap().len(), 1);
}

#[test]
fn a_computer_retries_a_refused_reconnect_without_another_pairing_offer() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, owner, relay, through) = pairing_through_relay(&root.path().join("server"));
    relay.welcome_fault.store(1, Ordering::SeqCst);
    let guest = Machine::computer();
    let mut joining = Terminal::run(&guest, &["setup", "--server", &through, "--join"]);
    pair_computer(&owner, &mut joining);
    assert_eq!(relay.welcome_fault.load(Ordering::SeqCst), 3);
    assert_eq!(relay.offers.lock().unwrap().len(), 1);
    guest.essorun(&["devices"]).good();
}

#[test]
fn a_waiting_machine_reconnects_and_rejects_a_wrong_code() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, owner, relay, through) = pairing_through_relay(&root.path().join("server"));
    relay.cut_pair_wait.store(true, Ordering::SeqCst);
    let runner = Machine::running();
    pair_machine_after(&owner, &runner, &through, || {
        relay.rejoined_pair_wait();
        wrong_pairing_code(&owner, "machine");
        assert!(relay.offers.lock().unwrap().is_empty());
    });
    assert_eq!(relay.offers.lock().unwrap().len(), 1);
}

#[test]
fn a_waiting_computer_reconnects_and_rejects_a_wrong_code() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let (_server, owner, relay, through) = pairing_through_relay(&root.path().join("server"));
    relay.cut_pair_wait.store(true, Ordering::SeqCst);
    let guest = Machine::computer();
    let mut joining = Terminal::run(&guest, &["setup", "--server", &through, "--join"]);
    pair_computer_after(&owner, &mut joining, || {
        relay.rejoined_pair_wait();
        wrong_pairing_code(&owner, "computer");
        assert!(relay.offers.lock().unwrap().is_empty());
    });
    assert_eq!(relay.offers.lock().unwrap().len(), 1);
    guest.essorun(&["devices"]).good();
}

fn wrong_pairing_code(owner: &Machine, kind: &str) {
    let wrong = essorun_core::pairing::PairingCode::random().to_secret_text();
    let mut adding = Terminal::run(owner, &["add", kind, &wrong]);
    adding.through("No machine or computer with that code is waiting.");
    adding.finished(false);
}

#[test]
fn devices_on_an_unset_computer_suggests_setup() {
    let computer = Machine::computer();
    let reason = computer.essorun(&["devices"]).bad();
    assert!(
        reason.contains("Set up this computer first with essorun setup"),
        "{reason}"
    );
    assert!(!reason.contains("--server"), "{reason}");
}

#[test]
fn old_or_malformed_server_lines_are_refused_without_showing_the_keys() {
    use essorun_core::address::{DoorKey, ServerAddress, ServerKey};

    let machine = Machine::running();
    let address = "localhost:7443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(ServerKey::from_bytes([7; 16]), DoorKey::from_bytes([8; 16]));
    let line = address.to_secret_text();
    let door = line.rsplit_once('/').unwrap().1;
    let malformed = format!("{}/extra", line.as_str());
    for (given, message) in [
        ("localhost:7443", "essorun-server address"),
        (malformed.as_str(), "server key and a door key"),
    ] {
        for command in ["setup", "pair"] {
            let error = machine.essorun(&[command, "--server", given]).bad();
            assert!(error.contains(message), "{error}");
            assert!(!error.contains(door));
        }
    }
    assert!(
        machine
            .essorun(&["devices"])
            .bad()
            .contains("Set up this computer")
    );
    assert!(
        !machine
            .essorun(&["status"])
            .good()
            .contains("Server localhost")
    );
}

#[test]
fn misplaced_server_lines_never_echo_keys() {
    let machine = Machine::computer();
    let line = keyed_line();
    let line = line.as_str();
    let assignment = format!("--server={line}");
    let name = format!("--name={line}");
    let unknown = format!("--{line}");
    for (args, reason) in [
        (&["setup", line][..], "setup does not take a value here"),
        (&["pair", line], "pair does not take a value here"),
        (
            &["setup", &assignment, line],
            "setup does not take a value here",
        ),
        (&["setup", "--name", line], "invalid value for --name"),
        (
            &["pair", "--server", "localhost:7443", &name],
            "invalid value for --name",
        ),
        (&[line], "unrecognized subcommand"),
        (&["help", line], "unrecognized subcommand"),
        (&["status", &unknown], "unexpected argument"),
        (&["status", "--machine", line, line], "unexpected argument"),
        (&["status", "--machine", line], "Set up this computer first"),
        (
            &["pair", "--server", line, &assignment],
            "cannot be used multiple times",
        ),
    ] {
        let ran = machine.essorun(args);
        assert!(!ran.worked);
        assert!(ran.error.contains(reason), "{}", ran.error);
        assert_no_group(line, &ran.out);
        assert_no_group(line, &ran.error);
    }
}

#[test]
fn a_right_server_line_keeps_the_real_errors() {
    let machine = Machine::computer();
    let line = keyed_line();
    let help = machine
        .essorun(&["setup", "--server", &line, "--help"])
        .good();
    assert!(help.contains(" setup [OPTIONS]"), "{help}");
    assert_no_group(&line, &help);
    for (args, real) in [
        (
            &["setup", "--server", &line, "--with-word"][..],
            "unexpected argument '--with-word'",
        ),
        (
            &["setup", "--server", &line, "--join", "--new-start"],
            "cannot be used with",
        ),
        (
            &["pair", "--server", &line, "--name", "/x"],
            "a name has 1 to 100 letters",
        ),
        (
            &["setup", "--server", &line, "--joni"],
            "unexpected argument '--joni'",
        ),
    ] {
        let error = machine.essorun(args).bad();
        assert!(error.contains(real), "{error}");
        assert!(!error.contains("Paste the full server line"), "{error}");
        assert_no_group(&line, &error);
    }
    let error = machine
        .essorun(&["setup", "--server", &line, "--joni=private-value"])
        .bad();
    assert!(error.contains("unexpected argument '--joni'"), "{error}");
    assert!(
        error.contains("a similar argument exists: '--join'"),
        "{error}"
    );
    assert!(!error.contains("private-value"));
    let error = machine.essorun(&["setup", "--server"]).bad();
    assert!(
        error.contains("a value is required for '--server"),
        "{error}"
    );
    let group = line.split('/').nth(1).unwrap().split('-').next().unwrap();
    let error = machine
        .essorun(&["setup", &format!("--join={group}")])
        .bad();
    assert!(
        error.contains("for '--join' found; no more were expected"),
        "{error}"
    );
    assert_no_group(&line, &error);
    let (one_key, _) = line.rsplit_once('/').unwrap();
    let error = machine.essorun(&["status", "--server", one_key]).bad();
    assert!(error.contains("unexpected argument '--server'"), "{error}");
    assert_no_group(&line, &error);
}

#[test]
fn a_broken_line_after_server_gets_only_its_own_error() {
    let machine = Machine::computer();
    let line = keyed_line();
    let (server, door) = line.rsplit_once('/').unwrap();
    let last = if door.ends_with('2') { '3' } else { '2' };
    let wrong = format!("{server}/{}{last}", &door[..door.len() - 1]);
    let door_error = "error: check the 28 letters and numbers of the door key";
    let both = "error: give both a server key and a door key after the address";
    for (typed, real) in [
        (wrong.as_str(), door_error),
        (&format!("{server}/ {door}"), door_error),
        (&format!("{server}/\n{door}"), door_error),
        (&format!("{server}/{}", &door[..9]), door_error),
        (&format!("{server}/{}", door.replace('-', " ")), door_error),
        (server, both),
    ] {
        let ran = machine.essorun(&["setup", "--server", typed]);
        assert!(!ran.worked);
        assert_eq!(ran.error.trim_end(), real);
        assert_no_group(&line, &ran.out);
    }
}

#[test]
fn broken_lines_in_a_wrong_place_show_no_key_group() {
    use std::os::unix::process::CommandExt;

    let machine = Machine::computer();
    let line = keyed_line();
    let (server, door) = line.rsplit_once('/').unwrap();
    let first = format!("/{}", &door[..9]);
    let suffix = format!("/{door}");
    let spaced = format!("{server}/ {}", door.replace('-', " "));
    let multiline = format!("{server}/\n{door}");
    for args in [
        vec!["setup", "--server", "relay.example:443", &first],
        [&["setup"][..], &door.split('-').collect::<Vec<_>>()].concat(),
        vec!["setup", "--server", server, &suffix],
        vec!["setup", server],
        vec!["pair", &spaced],
        vec!["setup", &multiline],
    ] {
        let ran = machine.essorun(&args);
        assert!(!ran.worked);
        assert!(
            ran.error.contains("does not take a value here"),
            "{}",
            ran.error
        );
        assert!(ran.error.contains(
            "Paste the full server line when essorun setup or essorun pair asks for it."
        ));
        assert_no_group(&line, &ran.out);
        assert_no_group(&line, &ran.error);
    }
    let output = machine
        .command(&["setup", "--server", "relay.example:443", &first])
        .arg0("essorun with spaces")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("setup does not take a value here"),
        "{error}"
    );
    assert_no_group(&line, &error);
    assert_no_group(&line, &String::from_utf8_lossy(&output.stdout));
}

#[test]
fn setup_and_pair_hide_text_after_double_dash() {
    let machine = Machine::computer();
    for command in ["setup", "pair"] {
        let error = machine.essorun(&[command, "--", "-PrivateFragment"]).bad();
        assert!(error.contains("does not take a value here"), "{error}");
        assert!(!error.contains("PrivateFragment"));
    }
}

#[test]
fn a_non_utf8_executable_name_still_hides_misplaced_fragments() {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt, process::CommandExt},
    };

    let machine = Machine::computer();
    for command in ["setup", "pair"] {
        let output = machine
            .command(&[command, "PrivateFragment"])
            .arg0(OsStr::from_bytes(b"essorun-\xff"))
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("does not take a value here"), "{error}");
        assert!(!error.contains("PrivateFragment"));
    }
}

/// The text of a message is not in the error, and a name can look like a key.
#[test]
fn errors_that_the_user_needs_are_not_replaced() {
    let machine = Machine::computer();
    let long = "a/this-is-a-very-long-file-name-ok-abc/this-is-a-very-long-file-name-ok-abc";
    for text in [&format!("read {long}"), &keyed_line()] {
        let error = machine.essorun(&["say", "0123", text]).bad();
        assert!(error.starts_with("Essorun is not running"), "{error}");
        assert!(!error.contains("Paste the full server line"), "{error}");
        let error = machine.essorun(&["say", "0123", text, "--quue"]).bad();
        assert!(error.contains("unexpected argument '--quue'"), "{error}");
    }

    let private = machine.folder().join("private");
    std::fs::create_dir_all(&private).unwrap();
    let socket = private.join("daemon.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let daemon = std::thread::spawn(move || {
        let mut line = String::new();
        let (stream, _) = listener.accept().unwrap();
        BufReader::new(stream).read_line(&mut line).unwrap();
        // It saved the message and dies.
        std::fs::remove_file(&socket).unwrap();
        line
    });
    let project = "test-2026-next-base";
    let start = ["start", "--project", project, "--agent", "codex", "pay"];
    let error = machine.essorun(&start).bad();
    let request: serde_json::Value = serde_json::from_str(&daemon.join().unwrap()).unwrap();
    let id = request["start"]["id"].as_str().unwrap();
    assert!(error.contains("may have arrived"), "{error}");
    let retry = format!("essorun start --project {project} --agent codex --repeat {id} \"...\".");
    assert!(error.lines().any(|line| line.ends_with(&retry)), "{error}");
}

fn keyed_line() -> String {
    use essorun_core::address::{DoorKey, ServerAddress, ServerKey};

    let door = 0x0123_4567_89ab_cdef_0f1e_2d3c_4b5a_6978_u128;
    "relay.example:443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(
            ServerKey::from_bytes([7; 16]),
            DoorKey::from_bytes(door.to_be_bytes()),
        )
        .to_secret_text()
        .to_string()
}

#[track_caller]
fn assert_no_group(line: &str, shown: &str) {
    for group in line.split('/').skip(1).flat_map(|key| key.split('-')) {
        assert!(!shown.contains(group), "a key group was printed: {shown}");
    }
}

/// `bwrap` gives the tool its own `/etc/hosts`, so no DNS server is asked.
#[cfg(target_os = "linux")]
#[test]
fn a_remote_message_is_saved_when_the_server_name_cannot_be_found() {
    let mut owner = Machine::computer();
    owner.known_name = Some("relay.invalid");
    let Ok(output) = owner.command(&["--version"]).output() else {
        eprintln!("NOT TESTED HERE: bubblewrap could not start.");
        return;
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && stderr.contains("bwrap:") {
        eprintln!("NOT TESTED HERE: {stderr}");
        return;
    }
    assert!(output.status.success(), "{stderr}");

    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let port = target(&address).port();
    let named = with_endpoint(&address, &format!("relay.invalid:{port}"));
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &named]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&owner, &runner, &address);
    let session = runner.session("say ready");
    runner.settled(&session);

    owner.known_name = Some("other.invalid");
    let remote = ["--machine", "Build machine"];
    let text = "written while the name was gone";
    let error = owner
        .essorun(&[&remote[..], &["say", &session, text]].concat())
        .bad();
    assert!(error.contains("relay.invalid"), "{error}");
    let saved = owner.json(&[&remote[..], &["retry-saved"]].concat());
    let [row] = saved.as_array().unwrap().as_slice() else {
        panic!("{saved}")
    };
    assert_eq!(row["kind"], "message");
    let id = row["id"].as_str().unwrap();
    assert!(error.contains(&format!("The saved ID is {id}")), "{error}");
    assert!(!runner.messages().iter().any(|message| message == text));

    owner.known_name = Some("relay.invalid");
    owner
        .essorun(&[&remote[..], &["retry-saved", id]].concat())
        .good();
    runner.settled(&session);
    let sent = runner.messages();
    assert_eq!(sent.iter().filter(|message| *message == text).count(), 1);
}

#[test]
fn remote_text_messages_are_saved_when_inventory_cannot_be_read() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (server, address) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&address));
    let through = with_endpoint(&address, &relay.address.to_string());
    let owner = Machine::computer();
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &through]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&owner, &runner, &address);
    let session = runner.session("say ready");
    runner.settled(&session);
    let remote = ["--machine", "Build machine"];
    let say = |text| owner.essorun(&[&remote[..], &["say", &session, text]].concat());
    let saved = || owner.json(&[&remote[..], &["retry-saved"]].concat());

    relay.withhold(Kind::Inventory);
    let text = "written when the inventory did not answer";
    say(text).good();
    assert!(runner.settled(&session).contains(text));

    drop(relay);
    drop(server);
    let offline = say("written while offline").bad();
    assert!(offline.contains("The saved ID is"), "{offline}");
    assert_eq!(saved().as_array().unwrap().len(), 1);
}

#[test]
fn ordinary_text_and_paths_with_long_components_reach_the_command() {
    let machine = Machine::running();
    let path = "crates/client/this-is-a-very-long-file-name-ok-abc.rs";
    let file = machine.home().join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "example file").unwrap();

    let session = machine.session("say ready");
    machine.settled(&session);
    let message = format!("please read {path}");
    machine.essorun(&["say", &session, &message]).good();
    machine.settled(&session);
    assert!(machine.messages().contains(&message));

    let attached = machine.session("say ready for a file");
    machine.settled(&attached);
    machine
        .essorun(&["say", &attached, "received a file", "--file", path])
        .good();
    assert!(
        machine
            .settled(&attached)
            .contains("this-is-a-very-long-file-name-ok-abc.rs")
    );

    let check = format!("test -f {path}");
    let project = machine.json(&["project", "change", "my-app", "--check", &check]);
    assert_eq!(project["project"]["check"], check);
    machine
        .essorun(&[
            "schedule",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--every",
            "6h",
            &message,
        ])
        .good();
}

#[test]
fn misplaced_server_lines_with_mistyped_key_lengths_are_hidden() {
    let machine = Machine::running();
    let line = keyed_line();
    let (server, door) = line.rsplit_once('/').unwrap();
    for typed in [
        format!("{server}/{}", &door[..door.len() - 1]),
        format!("{line}a"),
    ] {
        let assignment = format!("--server={typed}");
        for (args, reason) in [
            (&["setup", &typed][..], "setup does not take a value here"),
            (
                &["setup", &assignment],
                "check the 28 letters and numbers of the door key",
            ),
            (
                &["where", &typed],
                "There is no session that begins with ...",
            ),
        ] {
            let ran = machine.essorun(args);
            assert!(!ran.worked);
            assert!(ran.error.contains(reason), "{}", ran.error);
            if args[0] == "where" {
                assert!(ran.error.ends_with(
                    "Paste the full server line when essorun setup or essorun pair asks for it.\n"
                ));
            }
            assert_no_group(&line, &ran.out);
            assert_no_group(&line, &ran.error);
        }
    }
}

#[test]
fn setup_pair_and_list_by_server_name() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let port = target(&address).port();
    let address = with_endpoint(&address, &format!("localhost:{port}"));
    let owner = Machine::computer();
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &address]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&owner, &runner, &address);

    let guest = Machine::computer();
    let mut joining = Terminal::run(&guest, &["setup", "--server", &address, "--join"]);
    pair_computer(&owner, &mut joining);

    let session = runner.session("List a session through localhost");
    eventually("the session appears in the remote list", || {
        let listing = guest.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });
}

/// From a computer through the server, and the answers say the mode.
#[test]
fn the_permission_mode_is_chosen_through_the_server() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&computer, &["setup", "--server", &address]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);
    let there = |args: &[&str]| computer.essorun(&[&["--machine", "Build machine"], args].concat());

    let new = ["--project", "my-app", "--agent", "codex", "--permission"];
    let start = [&["start"], &new[..], &["full-access", "say hi"]].concat();
    let started = there(&start);
    assert!(started.error.contains("nothing keeps it inside"));
    started.good();
    let session = runner.json(&["list"])["sessions"][0].clone();
    assert_eq!(session["permission"], "full-access");
    let id = session["id"].as_str().unwrap();
    let shows = |mode: &str| {
        eventually("the server has the mode", || {
            let list = there(&["list"]);
            (list.worked && list.out.contains(mode)).then_some(())
        });
    };
    shows("\u{1f513} Full access");
    there(&["permission", id, "approve-for-me"]).good();
    shows("Approve for me");
    let refused = there(&["permission", id, "accept-edits"]).bad();
    assert!(refused.contains("does not offer"), "{refused}");

    let schedule = [
        &["schedule", "--daily", "--time", "07:15", "--name", "night"],
        &new[..],
    ];
    let schedule = [&schedule.concat()[..], &["full-access", "say hi"]].concat();
    there(&schedule).bad();
    assert!(there(&["jobs"]).good().contains("There are no jobs"));
    there(&[&["schedule", "--anyway"], &schedule[1..]].concat()).good();
    let jobs = there(&["jobs"]).good();
    assert!(jobs.contains("  Mode: \u{1f513} Full access\n"), "{jobs}");
    there(&["job", "change", "night", "--permission", "ask"]).good();
    let jobs = runner.essorun(&["jobs"]).good();
    assert!(jobs.contains("  Mode: Ask for approval\n"), "{jobs}");
}

#[test]
fn remote_open_drops_piped_answers_during_a_break_and_shows_history_before_eof() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&computer, &["setup", "--server", &address]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);

    let session = runner.session("ask-late example.com");
    eventually("the late question reaches the server", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });

    let output_pipe = || {
        let (reader, writer) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(22)))
            .unwrap();
        (BufReader::new(reader), Stdio::from(OwnedFd::from(writer)))
    };
    let (mut output, stdout) = output_pipe();
    let (mut notices, stderr) = output_pipe();
    let mut tool = Process(
        computer
            .command(&[
                "--json",
                "--machine",
                "Build machine",
                "open",
                &session,
                "--all",
            ])
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap(),
    );
    loop {
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        assert!(
            serde_json::from_str::<essorun_core::api::Reply>(&line).is_ok(),
            "{line}"
        );
        if line.contains("You can still answer") {
            break;
        }
    }

    drop(running);
    assert_eq!(
        server_line(&mut notices).trim(),
        "The connection was lost. Trying again."
    );
    let mut input = tool.0.stdin.take().unwrap();
    writeln!(input, "1\n2").unwrap();
    drop(input);
    for _ in 0..2 {
        assert_eq!(
            server_line(&mut notices).trim(),
            "Not sent. The connection is lost."
        );
    }
    assert!(tool.0.try_wait().unwrap().is_none());
    let (_running, _) = server(&folder, Some(&address), false);
    assert_eq!(server_line(&mut notices).trim(), "The connection is back.");
    let history: Vec<essorun_core::api::Reply> = output
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert!(
        !history.is_empty(),
        "the view left before showing history again"
    );
    assert!(eventually("the tool exits after EOF", || tool.0.try_wait().unwrap()).success());
    assert!(
        !runner
            .typing(&["--json", "open", &session, "--all"], "")
            .good()
            .contains("\"answered\"")
    );
}

#[test]
fn a_saved_late_answer_runs_once_and_a_second_computer_sees_it() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&address));
    let owner = Machine::computer();
    let guest = Machine::computer();
    let mut runner = Machine::new();
    runner.start_through(relay.address);
    runner.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &address, "--name", "Owner"]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&owner, &runner, &address);
    for edit in [
        &["project", "add", "my-app"][..],
        &["project", "change", "my-app", "--no-check"][..],
        &["project", "remove", "my-app"][..],
    ] {
        let error = owner
            .essorun(&[&["--machine", "Build machine"], edit].concat())
            .bad();
        assert_eq!(
            error.trim(),
            "Manage project folders on the machine that owns them."
        );
    }

    let mut joining = Terminal::run(
        &guest,
        &["setup", "--server", &address, "--join", "--name", "Guest"],
    );
    joining.through("Enter this code on your connected computer.\r\n");
    let code = joining.line();
    let mut adding = Terminal::run(&owner, &["add", "computer", &code]);
    adding.through("Type yes to add it. ");
    adding.send("yes");
    adding.finished(true);
    joining.through("Type yes to connect this computer. ");
    joining.send("yes");
    joining.finished(true);

    let remote = ["--machine", "Build machine"];
    let machines = guest.essorun(&["machines"]).good();
    let machine_id = machines
        .lines()
        .find_map(|line| line.split_once("Build machine ("))
        .and_then(|(_, rest)| rest.split_once(')'))
        .unwrap()
        .0;
    let invocation = format!("essorun --machine {machine_id}");
    let empty = guest.essorun(&[&remote[..], &["list"]].concat()).good();
    let session = runner.session("ask-late example.com");
    eventually("the late question reaches the server", || {
        let listing = guest.essorun(&[&remote[..], &["list"]].concat());
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });
    let mut watching = Terminal::run(
        &guest,
        &[
            "--json",
            "--machine",
            "Build machine",
            "open",
            &session,
            "--all",
        ],
    );
    watching.through("You can still answer");
    let question = runner
        .typing(&["--json", "open", &session, "--all"], "")
        .good()
        .lines()
        .filter_map(|line| serde_json::from_str::<essorun_core::api::Reply>(line).ok())
        .find_map(|reply| match reply {
            essorun_core::api::Reply::History { entries, .. } => entries
                .into_iter()
                .find(|entry| matches!(entry.item, essorun_core::api::Item::Question { .. })),
            _ => None,
        })
        .unwrap()
        .number
        .to_string();
    let mut hints = Terminal::run(
        &guest,
        &[&remote[..], &["open", &session, "--all"]].concat(),
    );
    hints.through("Type the number here, or run: ");
    assert_eq!(
        hints.line(),
        format!("{invocation} answer {} {question} 1", &session[..6])
    );
    assert!(
        empty.contains(&format!(
            "Start one with: {invocation} start --project <name> --agent codex \"...\""
        )),
        "{empty}"
    );
    relay.loss.store(1, Ordering::SeqCst);
    let mut tool = Terminal::run(
        &owner,
        &[
            "--machine",
            "Build machine",
            "answer",
            &session,
            &question,
            "yes",
        ],
    );
    eventually("the relay dropped the answer receipt", || {
        (relay.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    tool.tool.0.kill().unwrap();
    tool.finished(false);
    let saved = owner.json(&["--machine", "Build machine", "retry-saved"]);
    let [row] = saved.as_array().unwrap().as_slice() else {
        panic!("{saved}")
    };
    assert_eq!(row["kind"], "answer");
    let id = row["id"].as_str().unwrap();
    owner
        .essorun(&["--machine", "Build machine", "retry-saved", id])
        .good();
    watching.through(&format!(
        "\"answered\":{{\"question\":{question},\"choice\":\"yes\"}}"
    ));
    watching.send("/leave");
    watching.finished(true);
    hints.through("was answered with:");
    hints.send("1");
    hints.through("If this is a message, use ");
    assert_eq!(hints.line(), format!("\"{invocation} say\"."));
    hints.send("/leave");
    hints.finished(true);
    eventually("the agent receives the late-answer retry", || {
        runner
            .messages()
            .iter()
            .any(|message| message.starts_with("The user answered after your turn ended."))
            .then_some(())
    });
    runner.settled(&session);
    assert_eq!(
        runner
            .messages()
            .iter()
            .filter(|message| message.starts_with("The user answered after your turn ended."))
            .count(),
        1
    );
}

#[test]
fn unpair_asks_before_dropping_an_offline_deletion() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let mut runner = Machine::new();
    runner.start();
    runner.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);
    let rows = computer.essorun(&["machines"]).good();
    let old_machine = rows
        .lines()
        .find_map(|line| line.strip_prefix("Build machine ("))
        .unwrap()
        .split_once(')')
        .unwrap()
        .0;
    let title = "Copy to keep until reviewed";
    let session = runner.session(title);
    runner.settled(&session);
    eventually("the server has the copy", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });
    drop((local, running));
    runner.essorun(&["delete", &session, "--anyway"]).good();
    for (answer, success) in [("no", false), ("yes", true)] {
        let mut unpair = Terminal::run(&runner, &["unpair"]);
        unpair.through("1 session copy deletion has not reached the server.");
        unpair.through("Type yes to continue. ");
        unpair.send(answer);
        unpair.finished(success);
    }
    let (_running, _) = server(&folder, Some(&address), false);
    pair_machine(&computer, &runner, &address);
    let mut remove = Terminal::run(&computer, &["remove", old_machine]);
    remove.through("Type yes to remove it. ");
    remove.send("yes");
    remove.finished(true);
    let machines = computer.essorun(&["machines"]).good();
    assert!(machines.contains("Former machines with copies"));
    let old = computer.essorun(&["--machine", old_machine, "list"]).good();
    assert!(old.contains(title) && old.contains("out of the signed list"));
    let new = computer
        .essorun(&["--machine", "Build machine", "list"])
        .good();
    assert!(!new.contains(title));
}

#[test]
fn lost_answers_leave_one_result_per_saved_id() {
    check_lost_answers(0..2);
}

#[test]
fn more_lost_answers_leave_one_result_per_saved_id() {
    check_lost_answers(2..3);
}

fn check_lost_answers(rounds: std::ops::Range<u8>) {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };

    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&address));
    let computer = Machine::computer();
    let mut runner = Machine::new();
    runner.start_through(relay.address);
    runner.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);
    let session = runner.session("Session for repeated answer loss");
    runner.settled(&session);
    eventually("the server has the message session", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });

    let lost = |args: &[&str], kind: &str, skip_lookup: bool, show_progress: bool| {
        relay
            .loss
            .store(if skip_lookup { 3 } else { 1 }, Ordering::SeqCst);
        let args = [&["--json", "--machine", "Build machine"][..], args].concat();
        let mut child = Process(
            computer
                .command(&args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        eventually(
            "the daemon answered and the relay dropped the answer",
            || (relay.loss.load(Ordering::SeqCst) == 2).then_some(()),
        );
        let saved = computer.json(&["--machine", "Build machine", "retry-saved"]);
        let [row] = saved.as_array().unwrap().as_slice() else {
            panic!("unexpected saved requests: {saved}")
        };
        assert_eq!(row["kind"], kind);
        let id = row["id"].as_str().unwrap().to_owned();
        if show_progress {
            let mut fd = [PollFd::new(
                child.0.stderr.as_ref().unwrap().as_fd(),
                PollFlags::POLLIN,
            )];
            assert_ne!(poll(&mut fd, 9000_u16).unwrap(), 0, "no waiting message");
        }
        kill(
            Pid::from_raw(i32::try_from(child.0.id()).unwrap()),
            Signal::SIGINT,
        )
        .unwrap();
        let status = eventually("the interrupted command reports its result", || {
            child.0.try_wait().unwrap()
        });
        assert!(!status.success());
        let mut output = String::new();
        child
            .0
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert!(output.is_empty(), "{output}");
        let mut error = String::new();
        child
            .0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        if show_progress {
            assert!(
                error.contains(&format!("No answer yet. The saved ID is {id}")),
                "{error}"
            );
        }
        assert!(
            error.contains(&format!(
                "It is not known whether this arrived. The saved ID is {id}"
            )),
            "{error}"
        );
        let reply = computer.json(&["--machine", "Build machine", "retry-saved", &id]);
        (id, reply)
    };

    for round in rounds {
        let say = format!("Unique message from round {round}");
        let say_id = essorun_core::id::Id::random();
        let (saved, reply) = lost(
            &["say", &session, "--repeat", say_id.as_str(), &say],
            "message",
            false,
            round == 0,
        );
        assert_eq!(saved, say_id.as_str());
        assert_eq!(reply, "done");
        assert!(runner.settled(&session).contains(&say));

        let start = format!("Unique session from round {round}");
        let (started, reply) = lost(
            &["start", "--project", "my-app", "--agent", "codex", &start],
            "start",
            false,
            false,
        );
        assert_eq!(reply["session"]["id"], started);
        assert!(runner.settled(&started).contains(&start));
        let sessions = runner.json(&["list"]);
        assert_eq!(
            sessions["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["id"] == started)
                .count(),
            1
        );

        let name = format!("loss-round-{round}");
        let message = format!("Unique job input from round {round}");
        let (job, reply) = lost(
            &[
                "schedule",
                "--project",
                "my-app",
                "--agent",
                "codex",
                "--name",
                &name,
                "--every",
                "24h",
                &message,
            ],
            "add-job",
            false,
            false,
        );
        assert_eq!(reply["job"]["job"]["id"], job);
        let jobs = runner.json(&["jobs"]);
        assert_eq!(
            jobs["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["job"]["name"] == name)
                .count(),
            1
        );

        let (run, reply) = lost(&["job", "run", &name], "run-job", true, false);
        assert_eq!(reply["run"]["id"], run);
        let runs = runner.json(&["runs", &name]);
        assert_eq!(runs["runs"].as_array().unwrap().len(), 1);
        assert_eq!(runs["runs"][0]["id"], run);
        eventually("the run has a session", || {
            runner
                .essorun(&["list"])
                .good()
                .contains(&run[..6])
                .then_some(())
        });
        assert!(runner.settled(&run).contains(&message));
        let messages = runner.messages();
        for expected in [say, start, message] {
            assert_eq!(
                messages
                    .iter()
                    .filter(|text| text.contains(&expected))
                    .count(),
                1,
                "{expected}"
            );
        }
    }
}

#[test]
fn first_start_pair_remove_and_get_back_in() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let proxy = Relay::start(&folder, target(&address));
    let mut runner = Machine::new();
    runner.start_through(proxy.address);
    runner.essorun(&["project", "add", "my-app"]).good();
    let other = Machine::computer();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut first = Terminal::run(&computer, &["setup", "--name", "Office"]);
    first.through("Paste the server line: ");
    first.send(&address);
    enter_start_code(&mut first, &start_code);
    let old = save_words(&mut first);
    approve(&mut first, &mut local);

    pair_machine(&computer, &runner, &address);
    let text = "Private example sentence from the fake agent test";
    let confidential = "Private attachment bytes from the fake agent test";
    let file = computer.home().join("notes.txt");
    let mut contents = confidential.as_bytes().to_vec();
    contents.resize(essorun_core::attachments::PIECE_BYTES + 32, b' ');
    contents.extend_from_slice(confidential.as_bytes());
    std::fs::write(&file, contents).unwrap();
    let file = file.to_str().unwrap();
    let start_id = essorun_core::id::Id::random();
    proxy.loss.store(1, Ordering::SeqCst);
    let mut upload = Terminal::run(
        &computer,
        &[
            "--machine",
            "Build machine",
            "start",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--repeat",
            start_id.as_str(),
            "--file",
            file,
            text,
        ],
    );
    eventually("the daemon wrote the first file piece", || {
        if let Some(status) = upload.tool.0.try_wait().unwrap() {
            upload.read_after_exit();
            let shown = String::from_utf8_lossy(&upload.shown);
            panic!("the upload exited before its answer was dropped ({status}): {shown}");
        }
        (proxy.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    upload.tool.0.kill().unwrap();
    upload.finished(false);
    runner.stop();
    runner.start_through(proxy.address);
    eventually("the daemon is back between file pieces", || {
        computer
            .essorun(&["machines"])
            .good()
            .contains("online")
            .then_some(())
    });
    let started = computer
        .essorun(&[
            "--json",
            "--machine",
            "Build machine",
            "retry-saved",
            start_id.as_str(),
        ])
        .good();
    let reply: essorun_core::api::Reply = serde_json::from_str(&started).unwrap();
    let essorun_core::api::Reply::Session(info) = reply else {
        panic!("expected a session")
    };
    let session = info.id.to_string();
    assert!(runner.settled(&session).contains(text));
    assert_eq!(
        runner
            .messages()
            .iter()
            .filter(|message| message.contains(text))
            .count(),
        1
    );
    let attachment = essorun_core::attachments::file_id(&info.id, 0);
    assert_eq!(
        std::fs::read(
            runner
                .folder()
                .join("attachments")
                .join(format!("{attachment}-notes.txt"))
        )
        .unwrap(),
        std::fs::read(file).unwrap()
    );
    let unchanged = runner.session("An unchanged session in the backup");
    assert!(runner.settled(&unchanged).contains("An unchanged session"));
    eventually("the remote copy appears", || {
        use essorun_core::api::{Reply, SessionState};
        let listing = computer.essorun(&["--json", "--machine", "Build machine", "list"]);
        let Reply::Sessions(rows) = serde_json::from_str(&listing.out).ok()? else {
            return None;
        };
        (listing.worked
            && [&session, &unchanged].into_iter().all(|id| {
                rows.iter()
                    .any(|row| row.id.as_str() == id && row.state == SessionState::Ready)
            }))
        .then_some(())
    });
    let update = "Private message sent while following the copy";
    let mut watching = Terminal::run(
        &computer,
        &["--machine", "Build machine", "open", &session, "--all"],
    );
    watching.through(text);
    let args = ["--machine", "Build machine", "open", &session, "--all"];
    let mut leaving = Terminal::run(&computer, &args);
    leaving.through(text);
    let mut ctrl_d = Terminal::run(&computer, &args);
    ctrl_d.through(text);
    drop(running);
    watching.through("The connection was lost. Trying again.");
    let dropped = "Private message entered during the break";
    watching.send(dropped);
    watching.through("Not sent. The connection is lost.");
    watching.send("/help");
    watching.through("Type a message and press Enter.");
    leaving.through("The connection was lost. Trying again.");
    leaving.send("/leave");
    leaving.finished(true);
    ctrl_d.through("The connection was lost. Trying again.");
    ctrl_d.pty.write_all(b"\x04").unwrap();
    ctrl_d.finished(true);
    let (typed_while_offline, typed_after) = update.split_at("Private message ".len());
    watching
        .pty
        .write_all(typed_while_offline.as_bytes())
        .unwrap();
    watching.through(typed_while_offline);
    let backup = root.path().join("older-copies");
    stopped_backup(&folder, &backup);
    let (running, _) = server(&folder, Some(&address), false);
    watching.through("The connection is back.");
    eventually("the paired machine returns while the view is open", || {
        computer
            .essorun(&["machines"])
            .good()
            .contains("online")
            .then_some(())
    });
    watching.send(typed_after);
    watching.through(&format!("> {update}"));
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(i32::try_from(watching.tool.0.id()).unwrap()),
        nix::sys::signal::Signal::SIGINT,
    )
    .unwrap();
    watching.finished(true);

    let history = runner.settled(&session);
    assert!(history.contains(update) && !history.contains(dropped));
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
    eventually("the copy shows the new title", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(renamed)).then_some(())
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
    let answer = change.wait_with_output().unwrap();
    assert!(!answer.status.success());
    let error = String::from_utf8_lossy(&answer.stderr);
    assert!(
        error.contains("It is not known whether this arrived"),
        "{error}"
    );
    assert!(error.contains(" list"), "{error}");
    let (older, _) = server(&backup, Some(&address), false);
    let rollback = computer.essorun(&["--json", "--machine", "Build machine", "list"]);
    assert!(!rollback.worked);
    assert!(
        rollback.error.contains("older") && rollback.error.contains(&session),
        "{}",
        rollback.error
    );
    let copies: essorun_core::api::Reply = serde_json::from_str(&rollback.out).unwrap();
    let essorun_core::api::Reply::Sessions(copies) = copies else {
        panic!("expected the good copies");
    };
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].id.as_str(), unchanged);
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
    let saved = computer
        .essorun(&["--machine", "Build machine", "retry-saved"])
        .good();
    assert!(
        saved.contains(saved_id.as_str()) && saved.contains(saved_text),
        "{saved}"
    );
    assert!(saved.contains("no uncertain attempt"), "{saved}");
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

    let task = "Private work run once after a lost reply";
    computer
        .essorun(&[
            "--machine",
            "Build machine",
            "schedule",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--name",
            "review-job",
            "--every",
            "24h",
            task,
        ])
        .good();
    proxy.loss.store(3, Ordering::SeqCst);
    let mut job = Terminal::run(
        &computer,
        &["--machine", "Build machine", "job", "run", "review-job"],
    );
    eventually("the run reply was lost", || {
        (proxy.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    job.tool.0.kill().unwrap();
    job.finished(false);
    let saved: serde_json::Value = serde_json::from_str(
        &computer
            .essorun(&["--json", "--machine", "Build machine", "retry-saved"])
            .good(),
    )
    .unwrap();
    let job_id = saved
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "run-job")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    computer
        .essorun(&["--machine", "Build machine", "retry-saved", job_id])
        .good();
    let runs = runner.json(&["runs", "review-job"]);
    let runs = runs["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], job_id);
    eventually("the saved run has a session", || {
        runner
            .essorun(&["list"])
            .good()
            .contains(&job_id[..6])
            .then_some(())
    });
    assert!(runner.settled(job_id).contains(task));
    assert_eq!(
        runner
            .messages()
            .iter()
            .filter(|message| message.contains(task))
            .count(),
        1
    );

    let refused_id = essorun_core::id::Id::random();
    let refused = computer
        .essorun(&[
            "--machine",
            "Build machine",
            "start",
            "--project",
            "missing",
            "--agent",
            "codex",
            "--repeat",
            refused_id.as_str(),
            "A definitively refused request",
        ])
        .bad();
    assert!(refused.contains("no project"), "{refused}");
    let saved = computer
        .essorun(&["--machine", "Build machine", "retry-saved"])
        .good();
    assert!(
        saved
            .lines()
            .any(|row| row.contains(refused_id.as_str()) && row.contains("no uncertain attempt")),
        "{saved}"
    );
    let mut forgetting = Terminal::run(
        &computer,
        &[
            "--machine",
            "Build machine",
            "retry-saved",
            refused_id.as_str(),
            "--forget",
        ],
    );
    forgetting.through("Type yes to continue. ");
    forgetting.send("yes");
    forgetting.through("Forgot the saved requests on this computer.");
    forgetting.finished(true);
    assert!(
        !computer
            .essorun(&["--machine", "Build machine", "retry-saved"])
            .good()
            .contains(refused_id.as_str())
    );
    computer
        .essorun(&[
            "--machine",
            "Build machine",
            "start",
            "--project",
            "missing",
            "--agent",
            "codex",
            "--repeat",
            refused_id.as_str(),
            "Retired request text",
        ])
        .bad();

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
    pair_computer(&computer, &mut joining);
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
    let former = computer.essorun(&["machines"]).good();
    assert!(former.contains("Former machines with copies") && former.contains("Build machine"));
    assert!(
        computer
            .essorun(&["--machine", "Build machine", "list"])
            .good()
            .contains(info.id.short())
    );
    let retired = computer.essorun(&["retry-saved", "--old"]).good();
    assert!(retired.contains(refused_id.as_str()) && retired.contains("Retired request text"));
    let mut forgetting = Terminal::run(&computer, &["retry-saved", "--old", "--forget"]);
    forgetting.through("Type yes to continue. ");
    forgetting.send("yes");
    forgetting.through("Forgot the saved requests on this computer.");
    forgetting.finished(true);
    assert!(
        !computer
            .essorun(&["retry-saved", "--old"])
            .good()
            .contains(refused_id.as_str())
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

    let recovered = Machine::computer();
    let (mut local, start_code) = admin(&folder, "new-start");
    let mut wrong = Terminal::run(&recovered, &["setup", "--server", &address, "--with-words"]);
    enter_start_code(&mut wrong, &start_code);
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
    enter_start_code(&mut recovery, &start_code);
    recovery.through("Enter your 24 recovery words. ");
    recovery.send(&rotated);
    let new = save_words(&mut recovery);
    assert!(new != old && new != rotated);
    approve(&mut recovery, &mut local);
    let reason = computer.essorun(&["devices"]).bad();
    let join_advice = "If you made a new start on another computer, pair this one again with essorun setup --join.";
    assert!(reason.contains(join_advice), "{reason}");
    assert!(recovered.essorun(&["devices"]).good().contains("Recovered"));
    let former = recovered.essorun(&["machines"]).good();
    let machine_id = former
        .lines()
        .find(|line| line.starts_with("Build machine ("))
        .unwrap()
        .split_once('(')
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0;
    assert!(former.contains("added by Office"));
    assert!(
        recovered
            .essorun(&["--machine", "Build machine", "list"])
            .good()
            .contains(info.id.short())
    );
    let history = recovered
        .typing(&["--machine", machine_id, "open", &session, "--all"], "")
        .good();
    assert!(history.contains("out of the signed list") && history.contains(text));
    assert!(
        recovered
            .essorun(&["--machine", machine_id, "status"])
            .bad()
            .contains("signed list")
    );
    let mut forgetting = Terminal::run(&recovered, &["forget-copies", machine_id]);
    forgetting.through("session copies");
    forgetting.through("Type yes to continue.");
    forgetting.send("yes");
    forgetting.through("confirmed deletion");
    forgetting.finished(true);
    assert!(
        !recovered
            .essorun(&["machines"])
            .good()
            .contains("Build machine")
    );
    let mut joining = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--join", "--name", "Office"],
    );
    joining.through("Create a new pairing? Type yes to continue. ");
    joining.send("yes");
    pair_computer(&recovered, &mut joining);
    assert!(computer.essorun(&["devices"]).good().contains("Recovered"));
    assert!(recovered.essorun(&["devices"]).good().contains("Office"));
    let plain = [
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
    ];
    for file in std::fs::read_dir(&folder).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() {
            let bytes = std::fs::read(file.path()).unwrap();
            assert!(plain.iter().all(|text| !contains_text(&bytes, text)));
        }
    }
    assert!(plain.iter().all(|text| !proxy.contains(text)));
}

#[test]
fn recovery_by_name_reads_a_lost_machine_from_its_previous_list() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, backend) = server(&folder, None, false);
    let relay = PortForward::start(target(&backend));
    let address = with_endpoint(&backend, &relay.address.to_string());
    let computer = Machine::computer();
    let runner = Machine::running();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    let words = save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);
    let text = "History from the lost machine";
    let session = runner.session(text);
    assert!(runner.settled(&session).contains(text));
    eventually("the session copy is ready", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(text) && listing.out.contains("ready"))
            .then_some(())
    });
    drop((runner, computer));
    let recovered = Machine::computer();
    let (mut local, start_code) = admin(&folder, "new-start");
    let address = with_endpoint(&backend, &format!("localhost:{}", relay.address.port()));
    let mut setup = Terminal::run(&recovered, &["setup", "--server", &address, "--with-words"]);
    enter_start_code(&mut setup, &start_code);
    setup.through("Enter your 24 recovery words. ");
    setup.send(&words);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    let machines = recovered.essorun(&["machines"]).good();
    assert!(
        machines.contains("Former machines with copies") && machines.contains("added by Office")
    );
    let machine = machines
        .lines()
        .find(|line| line.starts_with("Build machine ("))
        .unwrap()
        .split_once('(')
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0;
    assert!(
        recovered
            .essorun(&["--machine", "Build machine", "list"])
            .good()
            .contains(text)
    );
    assert!(
        recovered
            .typing(&["--machine", machine, "open", &session, "--all"], "")
            .good()
            .contains(text)
    );
}

#[test]
fn setup_new_start_accepts_only_the_current_code() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let (mut local, old_code) = admin(&folder, "first-start");
    let mut first = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut first, &old_code);
    save_words(&mut first);
    approve(&mut first, &mut local);

    let (mut local, new_code) = admin(&folder, "new-start");
    let args = [
        "setup",
        "--new-start",
        "--server",
        &address,
        "--name",
        "New office",
    ];
    let mut rejected = Terminal::run(&computer, &args);
    enter_start_code(&mut rejected, &old_code);
    let shown = rejected.through("The start code was refused.");
    assert!(!shown.contains(old_code.to_secret_text().as_str()));
    rejected.finished(false);
    let mut accepted = Terminal::run(&computer, &args);
    enter_start_code(&mut accepted, &new_code);
    let shown = accepted.through("Save these 24 recovery words.\r\n");
    assert!(!shown.contains(new_code.to_secret_text().as_str()));
    let words = accepted.line();
    answer_word_checks(&mut accepted, &words);
    approve(&mut accepted, &mut local);
    assert!(computer.essorun(&["devices"]).good().contains("New office"));
}

#[test]
fn killed_setup_reuses_its_proposal_and_words_recover_a_backup() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let args = ["setup", "--server", &address, "--name", "Office"];
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut first = Terminal::run(&computer, &args);
    enter_start_code(&mut first, &start_code);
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
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut resumed = Terminal::run(&computer, &args);
    resumed.through("Compare these words with the server.\r\n");
    assert_eq!(resumed.line(), six);
    resumed.through("Send the saved setup again? Type yes to continue. ");
    resumed.send("yes");
    enter_start_code(&mut resumed, &start_code);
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
    let port = target(&address).port();
    let same = with_endpoint(&address, &format!("localhost:{port}"));
    let mut refused = Terminal::run(&computer, &["move", &same]);
    refused.through("Type yes");
    refused.send("yes");
    refused.through("The computer profile did not move.");
    refused.through(
        "Run sudo essorun-server --folder <path> new-start on the server and essorun setup --new-start on the computer with the latest list.",
    );
    refused.finished(false);
    drop(running);

    let (running, _) = server(&backup, Some(&address), true);
    let (local, start_code) = admin(&backup, "new-start");
    let mut older = Terminal::run(&computer, &["setup", "--server", &address, "--with-words"]);
    enter_start_code(&mut older, &start_code);
    older.through("Enter your 24 recovery words. ");
    older.send(&old);
    older.through("This computer has a newer signed list. Use essorun setup --new-start to keep the newer keys.");
    older.finished(false);
    drop((local, running));
    let (_running, _) = server(&backup, Some(&address), true);
    let new_line = new_server_line(&backup);
    assert!(
        !address
            .parse::<ServerAddress>()
            .unwrap()
            .same_server(&new_line.parse().unwrap())
    );
    let (mut local, start_code) = admin(&backup, "new-start");
    let recovered = Machine::computer();
    let mut recovery = Terminal::run(
        &recovered,
        &[
            "setup",
            "--server",
            &new_line,
            "--with-words",
            "--name",
            "Recovered",
        ],
    );
    enter_start_code(&mut recovery, &start_code);
    recovery.through("Enter your 24 recovery words. ");
    recovery.send(&old);
    let new = save_words(&mut recovery);
    assert!(new != old);
    approve(&mut recovery, &mut local);
    assert!(recovered.essorun(&["devices"]).good().contains("Recovered"));
}

#[test]
fn moving_address_requires_agreement_and_keeps_the_old_profile_until_success() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut initial = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut initial, &start_code);
    save_words(&mut initial);
    approve(&mut initial, &mut local);
    drop(running);

    let (_running, moved) = server(&folder, None, false);
    assert_ne!(address, moved);
    let port = target(&moved).port();
    let moved = with_endpoint(&moved, &format!("localhost:{port}"));
    let mut move_address = Terminal::run(&computer, &["setup", "--server", &moved]);
    move_address
        .through("The server shows your signed list. Use this address? Type yes to continue. ");
    move_address.send("yes");
    move_address.through("The server address was updated.");
    move_address.finished(true);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));

    let other = root.path().join("other");
    let (_other, other_address) = server(&other, None, false);
    let mut again = Terminal::run(
        &computer,
        &["setup", "--server", &other_address, "--new-start"],
    );
    enter_start_code(&mut again, &StartCode::random());
    let old: ServerAddress = moved.parse().unwrap();
    let new: ServerAddress = other_address.parse().unwrap();
    let prompt = format!(
        "This computer will leave {old} and start again at {new} with its saved keys. Type yes to continue."
    );
    let shown = again.through(&prompt);
    assert!(!shown.contains(&moved) && !shown.contains(&other_address));
    again.send("no");
    again.finished(false);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));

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
    enter_start_code(&mut begun, &StartCode::random());
    begun.through("The start code was refused.");
    begun.finished(false);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));
}

#[test]
fn move_requires_a_saved_pairing_or_computer_profile() {
    let machine = Machine::running();
    let address = "localhost:7443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(
            essorun_core::address::ServerKey::from_bytes([7; 16]),
            essorun_core::address::DoorKey::from_bytes([8; 16]),
        );
    let line = address.to_secret_text();
    let error = machine.essorun(&["move", &line]).bad();
    assert!(
        error.contains("pair") && !error.contains("unrecognized"),
        "{error}"
    );
    assert!(!error.contains(line.rsplit_once('/').unwrap().1));
}

#[test]
fn move_finishes_while_the_old_connection_waits_for_a_copy_reply() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_running, address) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&address));
    let old = with_endpoint(&address, &relay.address.to_string());
    let mut machine = Machine::computer();
    machine.start();
    machine.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &machine,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&machine, &machine, &old);
    relay.withhold(Kind::EntryBatch);
    let session = machine.session("ask continue after moving");
    eventually("the old connection is waiting for its copy reply", || {
        (relay.gate.load(Ordering::SeqCst) == u8::MAX).then_some(())
    });

    let mut command = Terminal::run(&machine, &["move", &address]);
    command.through("Type yes");
    command.send("yes");
    command.through_within(
        "The machine pairing uses the new server line.",
        Duration::from_secs(5),
    );
    command.finished(true);
    eventually("the history is available after moving", || {
        let result = machine.essorun(&["--machine", "Build machine", "open", &session]);
        (result.worked && result.out.contains("continue after moving")).then_some(())
    });
}

#[test]
fn move_there_and_back_keeps_both_profiles_and_session_history() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let forward = PortForward::start(target(&address));
    let moved = with_endpoint(&address, &forward.address.to_string());
    let mut machine = Machine::computer();
    machine.start();
    machine.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &machine,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&machine, &machine, &address);

    let prompt = "ask continue through both moves";
    let question = ". The agent asks: continue through both moves";
    let session = machine.session(prompt);
    let remote_history =
        |machine: &Machine| machine.essorun(&["--machine", "Build machine", "open", &session]);
    let number = eventually("the pending question is in the server copy", || {
        let history = remote_history(&machine);
        history.worked.then_some(())?;
        history.out.lines().find_map(|line| {
            line.strip_prefix("? Question ")?
                .strip_suffix(question)
                .map(str::to_owned)
        })
    });

    let another_key = moved.parse::<ServerAddress>().unwrap();
    let (pin, door) = another_key.require_keys().unwrap();
    let bad_pin = essorun_core::address::ServerKey::from_bytes([7; 16]);
    assert!(*pin != bad_pin);
    let wrong = another_key
        .without_keys()
        .with_keys(bad_pin, door.clone())
        .to_secret_text();
    let mut refused = Terminal::run(&machine, &["move", &wrong]);
    let warning = refused.through("Type yes");
    assert!(
        warning.contains("key") && warning.contains("administrator"),
        "{warning}"
    );
    assert!(!warning.contains(wrong.rsplit_once('/').unwrap().1));
    refused.send("yes");
    refused.through("key does not match");
    refused.finished(false);
    let status = machine.essorun(&["status"]).good();
    assert!(status.contains(&format!("Server {} is connected.", target(&address))));
    assert_eq!(remote_history(&machine).good().matches(question).count(), 1);

    let writing_profile = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(machine.folder().join("private/computer.mutation"))
        .unwrap();
    writing_profile.try_lock().unwrap();
    let mut partial = Terminal::run(&machine, &["move", &moved]);
    partial.through("Type yes");
    partial.send("yes");
    partial.through("The machine pairing uses the new server line.");
    partial.through("The computer profile did not move.");
    partial.through("Run essorun move again to finish the move.");
    partial.finished(false);
    drop(writing_profile);

    for (from, to, hidden) in [(&address, &moved, true), (&moved, &address, false)] {
        let mut command = if hidden {
            let mut command = Terminal::run(&machine, &["move"]);
            command.through("Paste the server line: ");
            command.send(to);
            command
        } else {
            Terminal::run(&machine, &["move", to])
        };
        let shown = command.through("Type yes");
        assert!(shown.contains(&target(from).to_string()), "{shown}");
        assert!(shown.contains(&target(to).to_string()), "{shown}");
        assert!(!shown.contains(to.rsplit_once('/').unwrap().1));
        command.send("yes");
        command.through("The machine pairing uses the new server line.");
        command.through("The computer profile uses the new server line.");
        command.finished(true);
        eventually("the machine connects at the chosen address", || {
            let status = machine.essorun(&["status"]).good();
            status
                .contains(&format!("Server {} is connected.", target(to)))
                .then_some(())
        });
        assert_eq!(remote_history(&machine).good().matches(question).count(), 1);
        #[cfg(target_os = "macos")]
        let _keychain = machine.keychain_scope();
        let computer = essorun_client::computer::Computer::open(machine.folder()).unwrap();
        assert_eq!(
            computer.address().and_then(ServerAddress::socket),
            Some(target(to))
        );
    }
    assert!(
        machine
            .essorun(&[
                "--machine",
                "Build machine",
                "answer",
                &session,
                &number,
                "1"
            ])
            .good()
            .contains("You answered question")
    );
    eventually("the running session received the answer", || {
        let history = remote_history(&machine);
        (history.worked && history.out.contains("allowed")).then_some(())
    });
    assert_eq!(
        machine
            .messages()
            .iter()
            .filter(|message| message.contains(prompt))
            .count(),
        1
    );
    drop(forward);
    assert!(machine.essorun(&["devices"]).good().contains("Office"));

    machine.stop();
    drop(running);
    let backup = root.path().join("before-key-change");
    stopped_backup(&folder, &backup);
    let (running, _) = server(&folder, Some(&address), false);
    let replaced = new_server_line(&folder);
    machine.start();
    eventually("the daemon explains the replaced key", || {
        let status = machine.essorun(&["status"]).good();
        (status.contains("could be an attack") && status.contains("essorun move")).then_some(())
    });
    let problem = machine.essorun(&["devices"]).bad();
    assert!(
        problem.contains("administrator's own terminal")
            && problem.contains("essorun setup --server")
    );
    let mut command = Terminal::run(&machine, &["move", &replaced]);
    let shown = command.through("Type yes");
    assert!(shown.contains("another server key"));
    assert!(!shown.contains(replaced.rsplit_once('/').unwrap().1));
    command.send("yes");
    command.through("The machine pairing uses the new server line.");
    command.through("The computer profile uses the new server line.");
    command.finished(true);
    eventually("the saved pairing works with the new key", || {
        let shown = machine.essorun(&["machines"]).good();
        (shown.contains("Build machine") && shown.contains(" · online")).then_some(())
    });
    assert!(remote_history(&machine).good().contains("allowed"));

    drop(running);
    let (_old_server, _) = server(&backup, Some(&address), false);
    assert!(
        machine
            .essorun(&["devices"])
            .bad()
            .contains("key does not match")
    );
    eventually(
        "the daemon refuses the old key after saving the new one",
        || {
            let status = machine.essorun(&["status"]).good();
            status.contains("key does not match").then_some(())
        },
    );
}

#[test]
fn a_changed_server_key_at_the_same_endpoint_requires_agreement() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, old) = server(&folder, None, false);
    let computer = Machine::computer();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut initial = Terminal::run(&computer, &["setup", "--server", &old, "--name", "Office"]);
    enter_start_code(&mut initial, &start_code);
    save_words(&mut initial);
    approve(&mut initial, &mut local);
    drop(running);

    let (other, new) = server(&root.path().join("other"), Some(&old), false);
    let endpoint: ServerAddress = new.parse().unwrap();
    assert_eq!(target(&old), target(&new));
    assert_ne!(old, new);
    let mut again = Terminal::run(&computer, &["setup", "--server", &new, "--new-start"]);
    enter_start_code(&mut again, &StartCode::random());
    let shown = again.through("Type yes to continue. ");
    assert!(
        shown.contains(&format!(
            "The server at {endpoint} has a different key now."
        )),
        "{shown}"
    );
    assert!(!shown.contains(&old) && !shown.contains(&new));
    again.send("no");
    again.finished(false);
    drop(other);
    let (_running, _) = server(&folder, Some(&old), false);
    assert!(computer.essorun(&["devices"]).good().contains("Office"));
}

#[test]
fn a_saved_first_start_can_be_forgotten_after_another_computer_wins() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (running, address) = server(&folder, None, false);
    let first = Machine::computer();
    let (mut local, start_code) = admin(&folder, "first-start");
    let args = ["setup", "--server", &address, "--name", "First computer"];
    let mut interrupted = Terminal::run(&first, &args);
    enter_start_code(&mut interrupted, &start_code);
    save_words(&mut interrupted);
    assert!(server_line(&mut local).contains("Compare these words"));
    assert!(server_line(&mut local).starts_with("Type yes"));
    interrupted.tool.0.kill().unwrap();
    interrupted.finished(false);
    drop((local, running));

    let (_running, _) = server(&folder, Some(&address), false);
    let (mut local, start_code) = admin(&folder, "first-start");
    let other = Machine::computer();
    let mut setup = Terminal::run(
        &other,
        &["setup", "--server", &address, "--name", "Second computer"],
    );
    enter_start_code(&mut setup, &start_code);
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

#[test]
fn killed_membership_tool_keeps_the_same_offer_and_changes() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, backend) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&backend));
    let address = with_endpoint(&backend, &relay.address.to_string());
    let owner = Machine::computer();
    let guest = Machine::computer();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(&owner, &["setup", "--server", &address, "--name", "Owner"]);
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);

    let join = ["setup", "--server", &address, "--join", "--name", "Guest"];
    relay.withhold(Kind::Offer);
    let mut interrupted = Terminal::run(&guest, &join);
    interrupted.through("Enter this code on your connected computer.\r\n");
    let code = interrupted.line();
    interrupted.through("Compare these words before adding this computer.\r\n");
    let before = interrupted.line();
    let add = ["add", "computer", &code];
    let mut adding = Terminal::run(&owner, &add);
    assert!(adding.through("Type yes to add it. ").contains(&before));
    relay.kill_after_reply(&mut interrupted);
    let mut joining = Terminal::run(&guest, &join);
    joining.through("Enter this code on your connected computer.\r\n");
    assert_eq!(joining.line(), code);
    joining.through("Compare these words before adding this computer.\r\n");
    assert_eq!(joining.line(), before);
    assert_eq!(relay.offers.lock().unwrap().len(), 1);
    relay.withhold(Kind::Change);
    adding.send("yes");
    relay.kill_after_reply(&mut adding);
    assert_eq!(
        owner
            .essorun(&["devices"])
            .good()
            .lines()
            .filter(|row| row.contains("Guest ("))
            .count(),
        1
    );

    relay.withhold(Kind::PairWelcome);
    let mut adding = Terminal::run(&owner, &add);
    adding.through("Finish that change? Type yes to continue. ");
    adding.send("yes");
    relay.kill_after_reply(&mut adding);
    joining.through("Compare these words after adding this computer.\r\n");
    let after = joining.line();
    joining.through("Type yes to connect this computer. ");
    let mut adding = Terminal::run(&owner, &add);
    adding.through("Finish that change? Type yes to continue. ");
    adding.send("yes");
    adding.through("Compare these words after adding the device.\r\n");
    assert_eq!(adding.line(), after);
    adding.finished(true);

    relay.withhold(Kind::Confirm);
    joining.send("yes");
    relay.kill_after_reply(&mut joining);
    let mut joining = Terminal::run(&guest, &join);
    joining.through("This computer is paired.");
    joining.finished(true);
    let devices = owner.essorun(&["devices"]).good();
    assert_eq!(
        devices
            .lines()
            .filter(|row| row.contains("Guest ("))
            .count(),
        1
    );
    assert!(!devices.contains("not confirmed"), "{devices}");

    relay.withhold(Kind::Change);
    let mut words = Terminal::run(&owner, &["new-words"]);
    save_words(&mut words);
    relay.kill_after_reply(&mut words);
    let mut words = Terminal::run(&owner, &["new-words"]);
    let receipt = words.through("The new recovery words are in use.");
    assert!(!receipt.contains("Save these 24 recovery words."));
    words.finished(true);

    relay.withhold(Kind::Change);
    let mut removal = Terminal::run(&owner, &["remove", "Guest"]);
    removal.through("Type yes to remove it. ");
    removal.send("yes");
    relay.kill_after_reply(&mut removal);
    let mut removal = Terminal::run(&owner, &["remove", "Guest"]);
    removal.through("Removed Guest.");
    removal.finished(true);
    let remaining = owner.essorun(&["devices"]).good();
    assert_eq!(remaining.lines().count(), 1, "{remaining}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    #[cfg(target_os = "macos")]
    let _scope = owner.keychain_scope();
    let mut owner = essorun_client::computer::Computer::open(owner.folder()).unwrap();
    let list = runtime.block_on(owner.members()).unwrap();
    assert_eq!(
        list.version(),
        4,
        "one start, one add, one rotation and one removal"
    );
}

#[test]
fn setup_and_pair_prompt_for_a_server_line() {
    let machine = Machine::new();
    for command in ["setup", "pair"] {
        let mut tool = Terminal::run(&machine, &[command]);
        tool.through("Paste the server line:");
        tool.send("localhost:7443");
        tool.through("essorun-server address");
        tool.finished(false);
    }
}

#[test]
fn a_wrapped_secret_does_not_leave_input_for_the_shell() {
    for command in ["pair", "setup"] {
        let machine = Machine::computer();
        let (mut terminal, slave) = terminal_with_slave(&machine, &[command]);
        terminal.through("Paste the server line: ");
        terminal
            .pty
            .write_all(b"127.0.0.1:7443/Bad\nexample-door-fragment\n")
            .unwrap();
        terminal.finished(false);
        let mut probe = [PollFd::new(slave.as_fd(), PollFlags::POLLIN)];
        assert_eq!(
            poll(&mut probe, 0u16).unwrap(),
            0,
            "{command} left a fragment in the terminal"
        );
    }
}

#[test]
fn a_bad_server_key_has_separate_paste_instructions() {
    let machine = Machine::computer();
    let mut terminal = Terminal::run(&machine, &["setup"]);
    terminal.through("Paste the server line: ");
    terminal.send("127.0.0.1:7443/Bad/Bad");
    let shown = terminal.through("Paste the full server line on one line.");
    assert!(
        shown.contains("Check the 28 letters and numbers of the server key. Paste the full server line on one line."),
        "{shown}"
    );
    terminal.finished(false);
}

#[test]
fn a_late_server_line_fragment_is_discarded_before_echo_returns() {
    'commands: for command in ["pair", "setup"] {
        let machine = Machine::computer();
        for _ in 0..20 {
            let (mut terminal, slave) = terminal_with_slave(&machine, &[command]);
            terminal.through("Paste the server line: ");
            let started = Instant::now();
            terminal.pty.write_all(b"127.0.0.1:7443/Bad\n").unwrap();
            terminal.through("\n");
            std::thread::sleep(Duration::from_millis(50));
            terminal.pty.write_all(b"example-late-fragment").unwrap();
            let elapsed = started.elapsed();
            terminal.finished(false);
            if elapsed > Duration::from_millis(90) {
                // This fragment may have arrived after the terminal was restored.
                continue;
            }

            terminal.pty.write_all(b"\n").unwrap();
            let mut probe = [PollFd::new(slave.as_fd(), PollFlags::POLLIN)];
            assert_ne!(poll(&mut probe, 1000u16).unwrap(), 0);
            let mut line = [0; 128];
            let length = nix::unistd::read(&slave, &mut line).unwrap();
            assert_eq!(
                &line[..length],
                b"\n",
                "{command} left a fragment in the terminal"
            );
            continue 'commands;
        }
        panic!("{command}: no late fragment was written within 90 ms in 20 attempts");
    }
}

#[test]
fn resuming_hidden_input_after_suspend_asks_to_paste_again() {
    use nix::{
        sys::{
            signal::{Signal, kill},
            wait::{WaitPidFlag, WaitStatus, waitpid},
        },
        unistd::Pid,
    };

    let machine = Machine::computer();
    let (mut terminal, _slave) = terminal_with_slave(&machine, &["setup"]);
    terminal.through("Paste the server line: ");
    terminal.pty.write_all(b"example unfinished input").unwrap();
    let pid = Pid::from_raw(terminal.tool.0.id().cast_signed());
    kill(pid, Signal::SIGTSTP).unwrap();
    eventually("the prompt is suspended", || {
        matches!(
            waitpid(pid, Some(WaitPidFlag::WUNTRACED | WaitPidFlag::WNOHANG)).unwrap(),
            WaitStatus::Stopped(_, Signal::SIGTSTP)
        )
        .then_some(())
    });
    kill(pid, Signal::SIGCONT).unwrap();
    terminal.through("The hidden input was cleared. Please enter it again.");
    terminal.send("localhost:7443");
    terminal.through("essorun-server address");
    terminal.finished(false);
}

#[test]
fn ctrl_c_discards_an_unfinished_paste_of_recovery_words() {
    let machine = Machine::computer();
    let address = "127.0.0.1:7443"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(
            essorun_core::address::ServerKey::from_bytes([1; 16]),
            essorun_core::address::DoorKey::from_bytes([2; 16]),
        );
    let line = address.to_secret_text();
    let (mut terminal, slave) =
        terminal_with_slave(&machine, &["setup", "--server", &line, "--with-words"]);
    enter_start_code(&mut terminal, &StartCode::random());
    terminal.through("Enter your 24 recovery words. ");
    terminal.pty.write_all(b"example unfinished words").unwrap();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(terminal.tool.0.id().cast_signed()),
        nix::sys::signal::Signal::SIGINT,
    )
    .unwrap();
    terminal.finished(false);
    terminal.pty.write_all(b"\n").unwrap();
    let mut probe = [PollFd::new(slave.as_fd(), PollFlags::POLLIN)];
    assert_ne!(poll(&mut probe, 1000u16).unwrap(), 0);
    let mut line = [0; 128];
    let length = nix::unistd::read(&slave, &mut line).unwrap();
    assert_eq!(&line[..length], b"\n");
}

fn terminal_with_slave(machine: &Machine, args: &[&str]) -> (Terminal, File) {
    use std::os::unix::process::CommandExt;

    let mut command = machine.command(args);
    command.process_group(0);
    let terminal = Terminal::spawn(command);
    let slave = terminal.slave.try_clone().unwrap();
    (terminal, slave)
}

#[test]
fn a_lost_take_back_reply_is_recovered_after_the_machine_restarts() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_server, address) = server(&folder, None, false);
    let relay = Relay::start(&folder, target(&address));
    let computer = Machine::computer();
    let mut runner = Machine::new();
    runner.start_through(relay.address);
    runner.essorun(&["project", "add", "my-app"]).good();
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut setup = Terminal::run(
        &computer,
        &["setup", "--server", &address, "--name", "Office"],
    );
    enter_start_code(&mut setup, &start_code);
    save_words(&mut setup);
    approve(&mut setup, &mut local);
    pair_machine(&computer, &runner, &address);

    let session = runner.session("ask wait here");
    runner.settled(&session);
    let command =
        |args: &[&str]| computer.json(&[&["--machine", "Build machine"][..], args].concat());
    eventually("the server has the queue session", || {
        let listing = computer.essorun(&["--machine", "Build machine", "list"]);
        (listing.worked && listing.out.contains(&session[..6])).then_some(())
    });
    let text = "Private text to take back";
    let saved = command(&["say", &session, "--queue", text]);
    let id = saved["queued"]["id"].as_str().unwrap();
    let queue = command(&["queue", &session]);
    assert_eq!(queue["queue"]["messages"][0]["text"], text);
    assert_eq!(queue["queue"]["messages"][0]["id"], id);
    eventually("the locked session state has the queue summary", || {
        let listing = command(&["list"]);
        assert!(!listing.to_string().contains(text));
        listing["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|info| info["id"] == session && info["queue"]["waiting"] == 1)
            .then_some(())
    });
    relay.loss.store(1, Ordering::SeqCst);
    let pending = Process(
        computer
            .command(&[
                "--machine",
                "Build machine",
                "queue",
                &session,
                "--take-back",
                id,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    eventually("the relay lost the take-back reply", || {
        (relay.loss.load(Ordering::SeqCst) == 2).then_some(())
    });
    let journal = command(&["retry-saved"]);
    let [row] = journal.as_array().unwrap().as_slice() else {
        panic!("{journal}")
    };
    assert_eq!(row["kind"], "take-back");
    assert_eq!(row["preview"], id);
    assert!(!journal.to_string().contains(text));
    let take = row["id"].as_str().unwrap();
    drop(pending);
    assert_eq!(
        runner.json(&["queue", &session])["queue"]["messages"],
        serde_json::json!([])
    );
    runner.stop();
    runner.start_through(relay.address);
    eventually("the restarted daemon can answer remote requests", || {
        let listing =
            computer.essorun(&["--json", "--machine", "Build machine", "queue", &session]);
        if !listing.worked {
            return None;
        }
        let queue: serde_json::Value = serde_json::from_str(&listing.out).unwrap();
        assert_eq!(queue["queue"]["paused"], false);
        Some(())
    });

    let reply = computer
        .essorun(&["--machine", "Build machine", "retry-saved", take])
        .good();
    assert!(
        reply.contains(text) && reply.contains("out of the queue"),
        "{reply}"
    );
    assert_eq!(command(&["retry-saved"]), serde_json::json!([]));
}

#[test]
fn setup_looks_at_the_saved_settings_before_it_asks_for_a_code() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let folder = root.path().join("server");
    let (_running, address) = server(&folder, None, false);
    let computer = Machine::computer();
    let args = ["setup", "--server", &address, "--name", "Office"];
    let (mut local, start_code) = admin(&folder, "first-start");
    let mut first = Terminal::run(&computer, &args);
    enter_start_code(&mut first, &start_code);
    save_words(&mut first);
    approve(&mut first, &mut local);

    let empty = Machine::computer();
    for (machine, mode, answer) in [
        (&computer, None, "This computer is already set up."),
        (&empty, Some("--new-start"), "Set up this computer first"),
    ] {
        let mut again = Terminal::run(machine, &[&args[..], mode.as_slice()].concat());
        assert!(!again.through(answer).contains("start code"));
        again.finished(false);
    }
}
