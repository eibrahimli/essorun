#![cfg(target_os = "linux")]

use std::{
    env, fs, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use essorun_connection::{Client, Frame, Kind, Role, login, tls};
use essorun_core::{
    address::ServerAddress,
    devices::{DeviceList, Edit, Kind as MemberKind, Known},
    entry::{Kind as EntryKind, SealedEntry},
    envelope::SessionKey,
    id::Id,
    keys::{DeviceKeys, SigningKey},
    members::ServerState,
    name::Name,
    pairing::StartCode,
    recovery::RecoveryKey,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpSocket, TcpStream, UnixStream},
    sync::watch,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval_at, sleep, sleep_until, timeout},
};

const TEST: &str = "relay_load";
const OUTER_NET: &str = "ESSORUN_LOAD_OUTER_NET";
// The allocator retains freed memory. A 64-byte leak per connection over the hour would exceed this.
const RECOVERY_PSS_MIB: u64 = 32;
const V4: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 9, 0, 1)), 443);
const V6: SocketAddr = SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 1)), 443);
const OWNER: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 9, 0, 2));
const OTHER: IpAddr = IpAddr::V6(Ipv6Addr::new(0xfd09, 0, 0, 0, 0, 0, 0, 2));

#[test]
#[ignore = "runs the release relay under load in a private Linux network"]
fn relay_load() {
    let net = fs::read_link("/proc/self/ns/net").unwrap();
    let Some(outer) = env::var_os(OUTER_NET) else {
        let status = Command::new("taskset")
            .args(["--cpu-list", &two_cpus()])
            .arg("bwrap")
            .args([
                "--unshare-user",
                "--unshare-net",
                "--uid",
                "0",
                "--gid",
                "0",
                "--cap-add",
                "CAP_NET_ADMIN",
                "--cap-add",
                "CAP_NET_BIND_SERVICE",
                "--die-with-parent",
                "--new-session",
                "--ro-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--size",
                "268435456",
                "--tmpfs",
                "/tmp",
            ])
            .arg("--setenv")
            .arg(OUTER_NET)
            .arg(net)
            .args(["--", "prlimit", "--as=1500000000:1500000000", "--"])
            .arg(env::current_exe().unwrap())
            .args(["--exact", TEST, "--ignored", "--nocapture"])
            .status()
            .expect("start bubblewrap with a private network");
        assert!(status.success(), "private load test exited with {status}");
        return;
    };
    assert_ne!(
        net.as_os_str(),
        outer,
        "bubblewrap did not unshare the network"
    );
    let links = fs::read_to_string("/proc/net/dev").unwrap();
    let interfaces: Vec<_> = links
        .lines()
        .skip(2)
        .filter_map(|line| line.split_once(':').map(|(name, _)| name.trim()))
        .collect();
    assert_eq!(interfaces, ["lo"], "load test requires only loopback");
    let minutes = env::var("ESSORUN_LOAD_MINUTES").map_or(60, |value| {
        value.parse::<u64>().expect("whole load minutes")
    });
    let seconds = minutes
        .checked_mul(60)
        .filter(|&value| value > 0)
        .expect("positive load minutes");
    let binary = Path::new(env!("CARGO_BIN_EXE_essorun-server"))
        .parent()
        .unwrap()
        .with_file_name("release")
        .join("essorun-server");
    assert!(
        binary.is_file(),
        "build the release essorun-server first with cargo1"
    );
    prepare_loopback();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(&binary, Duration::from_secs(seconds)));
}

fn two_cpus() -> String {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
        .unwrap()
        .trim()
        .split(',')
        .flat_map(|group| {
            let (first, last) = group.split_once('-').unwrap_or((group, group));
            first.parse::<u32>().unwrap()..=last.parse::<u32>().unwrap()
        })
        .take(2)
        .map(|cpu| cpu.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn prepare_loopback() {
    let mut batch = String::from(
        "link set lo up\naddr add 10.9.0.1/24 dev lo\naddr add 10.9.0.2/32 dev lo\n\
         route add local 10.0.0.0/8 dev lo\n\
         addr add fd09::1/128 dev lo nodad\naddr add fd09::2/128 dev lo nodad\n",
    );
    for index in 0..512 {
        use std::fmt::Write;
        let IpAddr::V6(source) = load_source(2 * index + 1) else {
            unreachable!()
        };
        writeln!(batch, "addr add {source}/128 dev lo nodad").unwrap();
    }
    let area = tempfile::tempdir_in("/tmp").unwrap();
    let path = area.path().join("loopback");
    fs::write(&path, batch).unwrap();
    let status = Command::new("ip")
        .args(["-batch"])
        .arg(path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "could not configure private loopback addresses"
    );
}

fn load_source(index: u64) -> IpAddr {
    let group = (index / 2 % 512) as u16;
    if index.is_multiple_of(2) {
        Ipv4Addr::new(10, 10 + (group / 256) as u8, group as u8, 1).into()
    } else {
        match group {
            0..128 => Ipv6Addr::new(0x2001, 0xdb8, 1, group / 2, 0, 0, 0, 1 + group % 2),
            128..256 => Ipv6Addr::new(0x2001, 0xdb8, 2, (group - 128) * 0x100, 0, 0, 0, 1),
            _ => Ipv6Addr::new(0xfd10, 0, group, 0, 0, 0, 0, 1),
        }
        .into()
    }
}

struct ServerProcess(Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn scope() -> Command {
    let mut command = Command::new("systemd-run");
    // A scope runs the child here. A service would start it in the manager's namespace.
    command.args([
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "-p",
        "MemoryMax=512M",
        "-p",
        "TasksMax=32",
        "--",
    ]);
    command
}

impl ServerProcess {
    fn start(binary: &Path, folder: &Path, log: &Path) -> Self {
        let probe = scope().arg("/usr/bin/true").output();
        let use_scope = probe.as_ref().is_ok_and(|output| output.status.success());
        if use_scope {
            println!(
                "Server limits via systemd scope (512 MiB, 32 tasks) and prlimit (1024 files)"
            );
        } else {
            let reason = match probe {
                Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                Err(error) => error.to_string(),
            };
            println!(
                "systemd user scope unavailable ({reason}). Applying only the 1024-file limit"
            );
        }

        let mut command = Command::new("setpriv");
        command.args(["--pdeathsig", "KILL", "--"]);
        if use_scope {
            let scope = scope();
            command.arg(scope.get_program()).args(scope.get_args());
        }
        let log = fs::File::create(log).unwrap();
        Self(
            command
                .args(["prlimit", "--nofile=1024:1024", "--"])
                .arg(binary)
                .arg("--folder")
                .arg(folder)
                .args([
                    "run",
                    "--listen",
                    &V4.to_string(),
                    "--listen",
                    &V6.to_string(),
                ])
                .stdin(Stdio::null())
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        )
    }

    async fn ready(&mut self, folder: &Path, log: &Path) {
        timeout(Duration::from_secs(8), async {
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    let log = fs::read_to_string(log).unwrap_or_default();
                    panic!("release server exited with {status}: {log}");
                }
                if UnixStream::connect(folder.join("server.sock"))
                    .await
                    .is_ok()
                {
                    break;
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("release server did not start");
    }
}

async fn socket(source: IpAddr, destination: SocketAddr) -> io::Result<TcpStream> {
    let socket = if source.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.bind(SocketAddr::new(source, 0))?;
    socket.connect(destination).await
}

#[derive(Clone)]
struct Endpoints {
    v4: ServerAddress,
    v6: ServerAddress,
}

impl Endpoints {
    fn destination(source: IpAddr) -> SocketAddr {
        if source.is_ipv4() { V4 } else { V6 }
    }

    async fn login(&self, source: IpAddr, key: &SigningKey) -> Result<Client, String> {
        timeout(Duration::from_secs(8), async {
            let address = if source.is_ipv4() { &self.v4 } else { &self.v6 };
            let stream = socket(source, Self::destination(source))
                .await
                .map_err(|error| error.to_string())?;
            Client::authenticate(stream, address, key)
                .await
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|_| "login timed out".to_string())?
    }

    async fn role(&self, source: IpAddr, key: &SigningKey, role: Role) -> Result<Client, String> {
        let client = self.login(source, key).await?;
        if client.role() == role {
            Ok(client)
        } else {
            Err(format!("expected {role:?}, got {:?}", client.role()))
        }
    }
}

async fn release_command(binary: &Path, folder: &Path, args: &[&str]) -> String {
    let result = timeout(
        Duration::from_secs(4),
        tokio::process::Command::new(binary)
            .arg("--folder")
            .arg(folder)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("release server command timed out")
    .unwrap();
    assert!(
        result.status.success(),
        "server {} failed: {}",
        args[0],
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}

fn device(name: &str, kind: MemberKind) -> (DeviceKeys, Known) {
    let keys = DeviceKeys::random();
    let known = Known {
        id: Id::random(),
        device: keys.id(),
        kind,
        name: Name::new(name).unwrap(),
    };
    (keys, known)
}

async fn admin_line(admin: &mut BufReader<UnixStream>, prefix: &str) -> String {
    loop {
        let mut line = String::new();
        assert_ne!(
            admin.read_line(&mut line).await.unwrap(),
            0,
            "missing {prefix}"
        );
        if let Some(value) = line.strip_prefix(prefix) {
            return value.trim().to_owned();
        }
    }
}

async fn seed(
    folder: &Path,
    endpoints: &Endpoints,
) -> (Client, SigningKey, SigningKey, SigningKey, u64, Upload) {
    let (owner, owner_known) = device("Load owner", MemberKind::Computer);
    let (other, other_known) = device("Load second computer", MemberKind::Computer);
    let (removed, removed_known) = device("Load removed phone", MemberKind::Phone);
    let (machine, machine_known) = device("Load machine", MemberKind::Machine);
    let first = DeviceList::start(&owner_known, &owner.signing, &RecoveryKey::random()).unwrap();
    let mut saved = ServerState::start(&first.to_bytes()).unwrap();
    let signer = owner.id().signer;
    let mut list = DeviceList::started(&first, None, &owner, &saved.view(signer, 0))
        .unwrap()
        .list;

    // Use normal first-start approval to seed the release server's database.
    let mut admin = BufReader::new(
        UnixStream::connect(folder.join("server.sock"))
            .await
            .unwrap(),
    );
    admin.get_mut().write_all(b"first-start\n").await.unwrap();
    let code = StartCode::from_text(&admin_line(&mut admin, "Start code: ").await).unwrap();
    let mut client = endpoints
        .role(OWNER, &owner.signing, Role::Unknown)
        .await
        .unwrap();
    for frame in [client.start_proof(&code), Frame::empty(Kind::Begin)] {
        assert_eq!(client.ask(frame).await.unwrap().kind, Kind::Ok);
    }
    let approval = async {
        let words = login::approval_words(first.link().to_bytes());
        assert!(
            admin_line(&mut admin, "Computer asks.")
                .await
                .contains(&words)
        );
        admin_line(&mut admin, "Type yes").await;
        admin.get_mut().write_all(b"yes\n").await.unwrap();
        admin_line(&mut admin, "Saved.").await;
    };
    let (ended, ()) = tokio::join!(
        client.ask(Frame::new(Kind::Start, first.to_bytes())),
        approval
    );
    assert!(
        ended.is_err(),
        "saving the first list should close the first login"
    );

    let mut client = endpoints
        .role(OWNER, &owner.signing, Role::Device)
        .await
        .unwrap();
    for edit in [
        Edit::Add(&other_known),
        Edit::Add(&machine_known),
        Edit::Add(&removed_known),
        Edit::Remove {
            signers: &[removed.id().signer],
            words: None,
        },
    ] {
        let change = list.change(&owner.signing, edit).unwrap();
        let bytes = change.to_bytes();
        saved.apply(&bytes).unwrap();
        assert_eq!(
            client
                .ask(Frame::new(Kind::Change, bytes))
                .await
                .unwrap()
                .kind,
            Kind::Ok
        );
        list = list
            .follow(&owner, &saved.view(signer, list.number()), Some(&change))
            .unwrap()
            .list;
    }
    endpoints
        .role(OTHER, &other.signing, Role::Device)
        .await
        .unwrap();
    endpoints
        .role(OTHER, &removed.signing, Role::Removed)
        .await
        .unwrap();
    let mut writer = endpoints
        .role(OTHER, &machine.signing, Role::Machine)
        .await
        .unwrap();
    let key = SessionKey::new(&list, &Id::random(), &machine.signing).unwrap();
    let reply = writer
        .ask(Frame::new(Kind::Envelope, key.envelope().to_bytes()))
        .await
        .unwrap();
    assert_eq!(reply, Frame::empty(Kind::Ok));
    let bytes = SealedEntry::lock(
        &key,
        EntryKind::Entry,
        1,
        &vec![b'x'; 1024 * 1024],
        &list,
        &machine.signing,
    )
    .unwrap()
    .to_bytes();
    (
        client,
        owner.signing,
        other.signing,
        removed.signing,
        list.number(),
        Upload {
            writer,
            entry: Frame::new(Kind::Entry, bytes),
        },
    )
}

struct Upload {
    writer: Client,
    entry: Frame,
}

impl Upload {
    async fn run(mut self, start: Instant, end: Instant) -> (u64, u64) {
        let mut clock = ticks(start, Duration::from_secs(2));
        let (mut sent, mut failed) = (0, 0);
        while clock.tick().await < end {
            // Repeat one valid entry so an hour of load uses bounded disk space.
            if matches!(
                timeout(Duration::from_secs(4), self.writer.ask(self.entry.clone())).await,
                Ok(Ok(reply)) if reply == Frame::empty(Kind::Ok)
            ) {
                sent += 1;
            } else {
                failed += 1;
            }
        }
        (sent, failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Silent,
    Partial,
    Rubbish,
    Unknown,
    Removed,
}

const LOADS: [Load; 5] = [
    Load::Silent,
    Load::Partial,
    Load::Rubbish,
    Load::Unknown,
    Load::Removed,
];

struct Traffic {
    endpoints: Endpoints,
    hello: Vec<u8>,
    removed: SigningKey,
}

impl Traffic {
    fn new(endpoints: Endpoints, removed: SigningKey) -> Self {
        let pin = endpoints.v4.keys().unwrap().0;
        let mut tls = rustls::ClientConnection::new(
            tls::client_config(pin).unwrap(),
            "example.invalid".try_into().unwrap(),
        )
        .unwrap();
        let mut hello = Vec::new();
        tls.write_tls(&mut hello).unwrap();
        Self {
            endpoints,
            hello,
            removed,
        }
    }

    async fn attempt(&self, load: Load, index: u64, reached: &AtomicU64) {
        let source = load_source(index);
        let variant = index / 2;
        match load {
            Load::Unknown => {
                let key = SigningKey::random();
                if let Ok(mut client) = self.endpoints.role(source, &key, Role::Unknown).await {
                    reached.fetch_add(1, Ordering::Relaxed);
                    let _ = timeout(Duration::from_secs(6), async {
                        let _ = client.ask(links(0)).await;
                        // This sends a ping and keeps the socket open while the client reads.
                        let _ = client.ask(Frame::empty(Kind::Ping)).await;
                    })
                    .await;
                }
            }
            Load::Removed => {
                if self
                    .endpoints
                    .role(source, &self.removed, Role::Removed)
                    .await
                    .is_ok()
                {
                    reached.fetch_add(1, Ordering::Relaxed);
                }
            }
            load => {
                let _ = timeout(Duration::from_secs(6), async {
                    let mut stream = socket(source, Endpoints::destination(source)).await?;
                    reached.fetch_add(1, Ordering::Relaxed);
                    match load {
                        Load::Partial if variant.is_multiple_of(2) => {
                            for byte in &self.hello {
                                stream.write_all(&[*byte]).await?;
                                sleep(Duration::from_millis(150)).await;
                            }
                        }
                        Load::Partial => {
                            stream
                                .write_all(&self.hello[..self.hello.len() / 2])
                                .await?
                        }
                        Load::Rubbish => {
                            let random = login::challenge()?;
                            let bytes = match variant % 4 {
                                0 => b"GET / HTTP/1.1\r\n\r\n".as_slice(),
                                1 => &random,
                                2 => &self.hello,
                                _ => &[22, 3, 1, 255, 255],
                            };
                            stream.write_all(bytes).await?;
                        }
                        _ => {}
                    }
                    let mut discard = [0; 512];
                    while stream.read(&mut discard).await? != 0 {}
                    Ok::<_, io::Error>(())
                })
                .await;
            }
        }
    }
}

fn links(number: u64) -> Frame {
    Frame::new(Kind::Links, number.to_be_bytes().into())
}

fn ticks(start: Instant, every: Duration) -> tokio::time::Interval {
    let mut ticks = interval_at(start, every);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticks
}

#[derive(Default)]
struct Attempts {
    started: u64,
    reached: u64,
}

async fn generate(traffic: Arc<Traffic>, load: Load, end: Instant, mixed: bool) -> Attempts {
    let (milliseconds, max_open) = match load {
        Load::Silent | Load::Partial => (2, if mixed { 300 } else { 640 }),
        Load::Rubbish => (5, 64),
        Load::Unknown | Load::Removed => (14, 48),
    };
    let mut clock = ticks(Instant::now(), Duration::from_millis(milliseconds));
    let mut pending = JoinSet::new();
    let reached = Arc::new(AtomicU64::new(0));
    let mut started = 0;
    loop {
        tokio::select! {
            biased;
            _ = sleep_until(end) => break,
            Some(result) = pending.join_next() => result.unwrap(),
            _ = clock.tick() => {
                if pending.len() < max_open {
                    let index = started + load as u64 * 102;
                    started += 1;
                    let traffic = traffic.clone();
                    let reached = reached.clone();
                    pending.spawn(async move { traffic.attempt(load, index, &reached).await });
                }
            }
        }
    }
    pending.shutdown().await;
    Attempts {
        started,
        reached: reached.load(Ordering::Relaxed),
    }
}

async fn phases(traffic: Arc<Traffic>, start: Instant, length: Duration) -> bool {
    println!("| Phase | Attempts | TCP opened or expected role |");
    println!("| --- | ---: | ---: |");
    let mut exercised = true;
    for (phase, load) in LOADS.into_iter().enumerate() {
        let end = start + length * (phase as u32 + 1) / 6;
        let attempts = generate(traffic.clone(), load, end, false).await;
        print_attempts("", load, &attempts);
        exercised &= attempts.reached > 0;
    }
    let mut simultaneous = JoinSet::new();
    for load in LOADS {
        let traffic = traffic.clone();
        simultaneous
            .spawn(async move { (load, generate(traffic, load, start + length, true).await) });
    }
    // Print in phase order even when the tasks finish in a different order.
    let mut results = Vec::new();
    while let Some(result) = simultaneous.join_next().await {
        results.push(result.unwrap());
    }
    results.sort_by_key(|(load, _)| *load as u8);
    for (load, attempts) in results {
        print_attempts("Mixed ", load, &attempts);
        exercised &= attempts.started > 0;
    }
    exercised
}

fn print_attempts(prefix: &str, load: Load, attempts: &Attempts) {
    println!(
        "| {prefix}{load:?} | {} | {} |",
        attempts.started, attempts.reached
    );
}

#[derive(Default)]
struct Times {
    samples: Vec<Duration>,
    failed: u64,
    first_error: Option<String>,
}

impl Times {
    fn record(&mut self, start: Instant, result: Result<(), String>) {
        match result {
            Ok(()) => self.samples.push(start.elapsed()),
            Err(error) => {
                self.failed += 1;
                self.first_error.get_or_insert(error);
            }
        }
    }

    fn print(&mut self, name: &str) {
        self.samples.sort_unstable();
        let successes = self.samples.len();
        let total = successes as u64 + self.failed;
        let latency = [50_usize, 99, 100].map(|percent| {
            let index = (successes * percent).div_ceil(100).saturating_sub(1);
            self.samples.get(index).map_or("—".into(), |value| {
                format!("{:.2}", value.as_secs_f64() * 1000.0)
            })
        });
        let percent = 100.0 * successes as f64 / total.max(1) as f64;
        println!(
            "| {name} | {successes}/{total} ({percent:.1}%) | {} | {} | {} |",
            latency[0], latency[1], latency[2]
        );
    }
}

async fn owner_probes(
    client: Client,
    endpoints: Endpoints,
    key: SigningKey,
    head: u64,
    start: Instant,
    mut done: watch::Receiver<bool>,
) -> (Times, u64) {
    let mut connected = Some(client);
    let mut breaks = 0;
    let mut clock = ticks(start, Duration::from_secs(1));
    let mut times = Times::default();
    loop {
        tokio::select! {
            _ = done.changed() => break,
            _ = clock.tick() => {}
        }
        let mut client = match connected.take() {
            Some(client) => client,
            None => {
                let at = Instant::now();
                match endpoints.role(OWNER, &key, Role::Device).await {
                    Ok(client) => client,
                    Err(error) => {
                        times.record(at, Err(error));
                        continue;
                    }
                }
            }
        };
        let at = Instant::now();
        let result = match timeout(Duration::from_secs(4), client.ask(links(head))).await {
            Ok(Ok(reply)) if reply.kind == Kind::Data => Ok(()),
            Ok(Ok(reply)) => Err(format!("unexpected owner reply {:?}", reply.kind)),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("owner request timed out".to_owned()),
        };
        if result.is_ok() {
            connected = Some(client);
        } else {
            breaks += 1;
        }
        times.record(at, result);
    }
    (times, breaks)
}

async fn reconnects(
    endpoints: Endpoints,
    key: SigningKey,
    start: Instant,
    load_end: Instant,
    mut done: watch::Receiver<bool>,
) -> (Times, Times) {
    let mut clock = ticks(start + Duration::from_secs(5), Duration::from_secs(10));
    let (mut recent, mut fresh) = (Times::default(), Times::default());
    let mut index = 0u32;
    let mut last = OTHER;
    loop {
        tokio::select! {
            _ = done.changed() => break,
            _ = clock.tick() => {}
        }
        let at = Instant::now();
        index += 1;
        let new = index.is_multiple_of(3) && at < load_end;
        let source = if new {
            let group = index / 3;
            assert!(group < 4096, "ran out of reserved fresh IPv4 networks");
            Ipv4Addr::new(10, 32 + (group / 256) as u8, group as u8, 1).into()
        } else {
            last
        };
        let result = endpoints.role(source, &key, Role::Device).await.map(drop);
        if result.is_ok() {
            last = source;
        }
        if new { &mut fresh } else { &mut recent }.record(at, result);
    }
    (recent, fresh)
}

#[derive(Clone, Copy, Default)]
struct Sample {
    pss: u64,
    anonymous_pss: u64,
    rss_peak: u64,
    threads: u64,
    files: usize,
    ticks: u64,
    started: u64,
}

impl Sample {
    fn read(pid: u32) -> io::Result<Self> {
        fn field(bytes: &str, name: &str) -> io::Result<u64> {
            bytes
                .lines()
                .find_map(|line| {
                    line.strip_prefix(name)?
                        .split_whitespace()
                        .next()?
                        .parse()
                        .ok()
                })
                .ok_or_else(|| io::Error::other(format!("missing {name}")))
        }
        let proc = PathBuf::from(format!("/proc/{pid}"));
        let status = fs::read_to_string(proc.join("status"))?;
        let pss = fs::read_to_string(proc.join("smaps_rollup"))?;
        let stat = fs::read_to_string(proc.join("stat"))?;
        let (_, fields) = stat
            .rsplit_once(") ")
            .ok_or_else(|| io::Error::other("invalid proc stat"))?;
        let fields: Vec<_> = fields.split_whitespace().collect();
        let number = |index: usize| {
            fields
                .get(index)
                .and_then(|field| field.parse::<u64>().ok())
                .ok_or_else(|| io::Error::other("missing proc stat field"))
        };
        Ok(Self {
            pss: field(&pss, "Pss:")?,
            anonymous_pss: field(&pss, "Pss_Anon:")?,
            rss_peak: field(&status, "VmHWM:")?,
            threads: field(&status, "Threads:")?,
            files: fs::read_dir(proc.join("fd"))?.count(),
            ticks: number(11)? + number(12)?,
            started: number(19)?,
        })
    }

    fn near(self, baseline: Self) -> bool {
        self.pss <= baseline.pss + RECOVERY_PSS_MIB * 1024 && self.files <= baseline.files + 8
    }

    fn max(&mut self, sample: Self) {
        self.pss = self.pss.max(sample.pss);
        self.anonymous_pss = self.anonymous_pss.max(sample.anonymous_pss);
        self.rss_peak = self.rss_peak.max(sample.rss_peak);
        self.threads = self.threads.max(sample.threads);
        self.files = self.files.max(sample.files);
        self.ticks = self.ticks.max(sample.ticks);
    }
}

async fn stranger_after_load(endpoints: Endpoints, deadline: Instant) -> Option<Duration> {
    let start = Instant::now();
    let key = SigningKey::random();
    timeout(deadline.saturating_duration_since(start), async {
        loop {
            let source = Ipv4Addr::new(10, 48, 0, 1).into();
            if endpoints.role(source, &key, Role::Unknown).await.is_ok() {
                return start.elapsed();
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .ok()
}

async fn run(binary: &Path, length: Duration) {
    let area = tempfile::tempdir_in("/tmp").unwrap();
    let folder = area.path().join("server");
    fs::create_dir(&folder).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let log = area.path().join("server.log");
    let mut server = ServerProcess::start(binary, &folder, &log);
    server.ready(&folder, &log).await;
    let address = |text: String| {
        text.lines()
            .find_map(|line| {
                let address: ServerAddress = line.parse().ok()?;
                address.keys()?;
                Some(address)
            })
            .expect("release server did not provide its full line")
    };
    let endpoints = Endpoints {
        v4: address(release_command(binary, &folder, &["address", &V4.to_string()]).await),
        v6: address(release_command(binary, &folder, &["address", &V6.to_string()]).await),
    };
    let (owner, owner_key, other, removed, head, upload) =
        timeout(Duration::from_secs(20), seed(&folder, &endpoints))
            .await
            .expect("seeding the test members timed out");
    sleep(Duration::from_secs(1)).await;
    let pid = server.0.id();
    assert_eq!(
        fs::read_link(format!("/proc/{pid}/exe")).unwrap(),
        binary.canonicalize().unwrap(),
        "the measured process must be the release server"
    );
    let limits = fs::read_to_string(format!("/proc/{pid}/limits")).unwrap();
    assert!(limits.lines().any(|line| {
        line.strip_prefix("Max open files")
            .is_some_and(|values| values.split_whitespace().take(2).eq(["1024", "1024"]))
    }));
    let baseline = Sample::read(pid).expect("sample release process");
    let initial_log = fs::metadata(&log).unwrap().len();

    let start = Instant::now();
    let load_end = start + length;
    let upload = tokio::spawn(upload.run(start, load_end));
    let (stop, done) = watch::channel(false);
    let owner = tokio::spawn(owner_probes(
        owner,
        endpoints.clone(),
        owner_key,
        head,
        start,
        done.clone(),
    ));
    let other = tokio::spawn(reconnects(endpoints.clone(), other, start, load_end, done));
    let traffic = Arc::new(Traffic::new(endpoints.clone(), removed));
    let mut phases = tokio::spawn(phases(traffic, start, length));
    let mut clock = ticks(start + Duration::from_secs(3), Duration::from_secs(3));
    let mut peak = baseline;
    let mut last = baseline;
    let mut process_error = None;
    let exercised = loop {
        tokio::select! {
            result = &mut phases => break result.unwrap(),
            _ = clock.tick() => {
                match Sample::read(pid) {
                    Ok(sample) if sample.started == baseline.started => peak.max(sample),
                    result => {
                        process_error = Some(format!("release server changed or exited: {:?}", result.err()));
                        phases.abort();
                        let _ = phases.await;
                        break false;
                    }
                }
            }
        }
    };

    let recovery_start = Instant::now();
    if process_error.is_some() {
        upload.abort();
    }
    let mut recovered = None;
    let mut stranger = None;
    if process_error.is_none() {
        let check = stranger_after_load(endpoints, recovery_start + Duration::from_secs(60));
        tokio::pin!(check);
        let mut stranger_finished = false;
        let mut first_near = None;
        let mut recovery_clock = ticks(recovery_start, Duration::from_secs(3));
        let deadline = recovery_start + Duration::from_secs(120);
        loop {
            if recovered.is_some() && stranger_finished {
                break;
            }
            tokio::select! {
                _ = sleep_until(deadline) => break,
                result = &mut check, if !stranger_finished => {
                    stranger = result;
                    stranger_finished = true;
                }
                _ = recovery_clock.tick() => {}
            }
            match Sample::read(pid) {
                Ok(sample) if sample.started == baseline.started => {
                    last = sample;
                    peak.max(sample);
                }
                result => {
                    process_error = Some(format!(
                        "release server changed or exited: {:?}",
                        result.err()
                    ));
                    break;
                }
            }
            if recovered.is_none() {
                if last.near(baseline) {
                    let now = recovery_start.elapsed();
                    if let Some(at) = first_near {
                        if now - at >= Duration::from_secs(3) {
                            recovered = Some(at);
                        }
                    } else {
                        first_near = Some(now);
                    }
                } else {
                    first_near = None;
                }
            }
        }
    }
    stop.send_replace(true);
    let (mut owner, breaks) = owner.await.unwrap();
    let (mut recent, mut fresh) = other.await.unwrap();
    let (uploaded, upload_failures) = upload.await.unwrap_or_default();
    match Sample::read(pid) {
        Ok(sample) => {
            last = sample;
            peak.max(sample);
        }
        Err(error) => {
            process_error
                .get_or_insert_with(|| format!("could not sample the final process: {error}"));
        }
    }
    let same_process = process_error.is_none()
        && server.0.try_wait().unwrap().is_none()
        && last.started == baseline.started;

    println!("\n| Client | Successful | Median ms | P99 ms | Worst ms |");
    println!("| --- | ---: | ---: | ---: | ---: |");
    owner.print("Owner requests");
    recent.print("Remembered login");
    fresh.print("New network login");
    println!("Owner breaks: {breaks}");
    println!("Large entry uploads: {uploaded} accepted, {upload_failures} failed.");
    for (name, times) in [
        ("owner", &owner),
        ("remembered", &recent),
        ("new network", &fresh),
    ] {
        if let Some(error) = &times.first_error {
            println!("First {name} failure: {error}");
        }
    }
    if let Some(error) = process_error {
        println!("{error}");
    }

    println!("\n| Server | Baseline | Peak | Final |");
    println!("| --- | ---: | ---: | ---: |");
    println!(
        "| PSS KiB | {} | {} | {} |",
        baseline.pss, peak.pss, last.pss
    );
    println!(
        "| Anonymous PSS KiB | {} | {} | {} |",
        baseline.anonymous_pss, peak.anonymous_pss, last.anonymous_pss
    );
    println!(
        "| RSS high water KiB | {} | {} | {} |",
        baseline.rss_peak, peak.rss_peak, last.rss_peak
    );
    println!(
        "| Threads | {} | {} | {} |",
        baseline.threads, peak.threads, last.threads
    );
    println!(
        "| Open files | {} | {} | {} |",
        baseline.files, peak.files, last.files
    );
    let clock = Command::new("getconf").arg("CLK_TCK").output().unwrap();
    let hz: f64 = String::from_utf8(clock.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    println!(
        "Server CPU seconds during test: {:.3}",
        (peak.ticks - baseline.ticks) as f64 / hz
    );
    let log_size = fs::metadata(&log).unwrap().len();
    let growth = log_size.saturating_sub(initial_log);
    let database: u64 = ["server.db", "server.db-wal", "server.db-shm"]
        .into_iter()
        .filter_map(|name| fs::metadata(folder.join(name)).ok().map(|file| file.len()))
        .sum();
    println!(
        "Log: {log_size} bytes ({growth} during test). Database with WAL and SHM: {database} bytes."
    );
    println!(
        "Recovery within baseline +{RECOVERY_PSS_MIB} MiB PSS and +8 open files: {recovered:?}. Unknown login after load: {stranger:?}."
    );
    println!("Same server process: {same_process}");
    let status = if same_process {
        let status = release_command(binary, &folder, &["status"]).await;
        print!("{status}");
        status.starts_with("Ready.")
    } else {
        false
    };
    let log_budget = 512 * (start.elapsed().as_secs().div_ceil(60) + 1);
    let failures = [
        (!exercised, "a load phase did not exercise its connections"),
        (
            uploaded == 0 || upload_failures != 0,
            "large entry uploads did not finish during load",
        ),
        (
            owner.failed != 0 || owner.samples.is_empty(),
            "the owner's connection broke",
        ),
        (
            recent.failed != 0 || recent.samples.is_empty(),
            "a remembered login failed",
        ),
        (
            fresh.failed == 0 && fresh.samples.is_empty(),
            "no fresh network login was measured during load",
        ),
        (!same_process, "the release process did not remain alive"),
        (
            peak.pss.max(peak.rss_peak) >= 256 * 1024,
            "server memory reached 256 MiB",
        ),
        (
            growth > log_budget,
            "log growth exceeded 512 bytes per minute plus one interval",
        ),
        (
            recovered.is_none(),
            "PSS and open files did not meet the recovery limits within two minutes",
        ),
        (
            stranger.is_none(),
            "unknown login did not succeed within one minute",
        ),
        (!status, "the server did not report Ready"),
    ];
    let failures: Vec<_> = failures
        .into_iter()
        .filter_map(|(fail, message)| fail.then_some(message))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
