use std::{
    collections::BTreeMap,
    io::BufReader,
    os::unix::{fs::symlink, net::UnixListener, process::ExitStatusExt},
    process::ExitStatus,
};

use super::*;

const UNIT: &str = "etc/systemd/system/essorun-server.service";
const INSTALLED: &str = "usr/local/bin/essorun-server";
const DATA: &str = "var/lib/essorun-server";

const ASK_USER: &str = "/usr/bin/getent passwd essorun-server";
const MAKE_USER: &str = "/usr/sbin/useradd --system --user-group -K SYS_UID_MAX=899 -K SYS_GID_MAX=899 --no-create-home --home-dir /var/lib/essorun-server --shell /usr/sbin/nologin essorun-server";
const RELOAD: &str = "/usr/bin/systemctl daemon-reload";
const ENABLE: &str = "/usr/bin/systemctl enable essorun-server.service";
const RESTART: &str = "/usr/bin/systemctl restart essorun-server.service";
const ACTIVE: &str = "/usr/bin/systemctl is-active --quiet essorun-server.service";
const MAIN_PID: &str = "/usr/bin/systemctl show -p MainPID --value essorun-server.service";

/// A machine in a temporary folder. It writes down every command.
struct Machine {
    root: tempfile::TempDir,
    calls: Vec<String>,
    /// The line of the system user.
    user: Option<String>,
    /// The command that fails.
    broken: Option<&'static str>,
    active_once: bool,
    first_pid: Option<&'static str>,
    pid: &'static str,
    pid_checks: Vec<Instant>,
    status: &'static str,
    wait: Duration,
}

fn answer(code: i32, out: &str, err: &str) -> io::Result<Output> {
    Ok(Output {
        status: ExitStatus::from_raw(code << 8),
        stdout: out.into(),
        stderr: err.into(),
    })
}

impl System for Machine {
    fn call(&mut self, program: &'static str, words: &[&str]) -> io::Result<Output> {
        let call = [&[program], words].concat().join(" ");
        self.calls.push(call.clone());
        if self.broken == Some(call.as_str()) {
            return answer(1, "", "it is broken\n");
        }
        match call.as_str() {
            ASK_USER => match &self.user {
                Some(line) => answer(0, line, ""),
                None => answer(2, "", ""),
            },
            MAKE_USER => {
                self.user = Some(self.user_line(self.own_number(), "/usr/sbin/nologin"));
                answer(0, "", "")
            }
            RESTART => {
                self.serve();
                answer(0, "", "")
            }
            ACTIVE => {
                if self.active_once {
                    self.broken = Some(ACTIVE);
                }
                answer(0, "", "")
            }
            MAIN_PID => {
                self.pid_checks.push(Instant::now());
                answer(0, self.first_pid.take().unwrap_or(self.pid), "")
            }
            RELOAD | ENABLE => answer(0, "", ""),
            _ => panic!("an unknown command: {call}"),
        }
    }
}

impl Machine {
    fn new() -> Self {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        for folder in ["etc/systemd/system", "usr/local/bin", "var/lib"] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        fs::write(root.path().join("download"), "the new program").unwrap();
        Self {
            root,
            calls: Vec::new(),
            user: None,
            broken: None,
            active_once: false,
            first_pid: None,
            pid: "4242\n",
            pid_checks: Vec::new(),
            status: "Empty. Waiting for the first start.\n",
            wait: Duration::from_secs(3),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }

    fn own_number(&self) -> u32 {
        fs::metadata(self.root.path()).unwrap().uid()
    }

    fn user_line(&self, number: u32, shell: &str) -> String {
        format!("essorun-server:x:{number}:4242::/var/lib/essorun-server:{shell}\n")
    }

    /// What systemd and the server do when the service starts.
    fn serve(&self) {
        let folder = self.path(DATA);
        fs::create_dir_all(&folder).unwrap();
        let socket = folder.join("server.sock");
        let _ = fs::remove_file(&socket);
        let socket = UnixListener::bind(socket).unwrap();
        let status = self.status;
        // The thread ends with the test program.
        thread::spawn(move || {
            for stream in socket.incoming() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                assert_eq!(line, "status\n");
                stream.write_all(status.as_bytes()).unwrap();
            }
        });
    }

    /// Returns what the user saw, and the error.
    fn install_from(
        &mut self,
        running: &str,
        plan: &Plan,
        typed: &str,
    ) -> (String, io::Result<()>) {
        self.calls.clear();
        let root = self.root.path().to_owned();
        let running = self.path(running);
        let administrator = self.own_number();
        let mut output = Vec::new();
        let wait = self.wait;
        let result = Installer {
            root: &root,
            running: &running,
            administrator,
            system: self,
            wait,
        }
        .install(plan, &mut typed.as_bytes(), &mut output);
        (String::from_utf8(output).unwrap(), result)
    }

    fn install(&mut self, plan: &Plan, typed: &str) -> (String, io::Result<()>) {
        self.install_from("download", plan, typed)
    }

    /// Every entry with its mode and what is in it.
    fn everything(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        fn add(folder: &Path, all: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
            for one in fs::read_dir(folder).unwrap() {
                let path = one.unwrap().path();
                let data = fs::symlink_metadata(&path).unwrap();
                let content = if data.is_file() {
                    fs::read(&path).unwrap()
                } else {
                    Vec::new()
                };
                all.insert(path.clone(), (data.mode(), content));
                if data.is_dir() {
                    add(&path, all);
                }
            }
        }
        let mut all = BTreeMap::new();
        add(self.root.path(), &mut all);
        all
    }

    fn mode(&self, path: &str) -> u32 {
        fs::metadata(self.path(path)).unwrap().mode() & 0o7777
    }
}

fn plan(addresses: &[&str]) -> Plan {
    let addresses: Vec<SocketAddr> = addresses.iter().map(|one| one.parse().unwrap()).collect();
    Plan::new(&addresses, false).unwrap()
}

#[test]
fn a_new_machine_gets_the_user_the_program_and_the_service() {
    let mut machine = Machine::new();
    for folder in ["service.d", "essorun-.service.d"] {
        fs::create_dir(machine.path("etc/systemd/system").join(folder)).unwrap();
    }
    let plan = plan(&["10.0.0.1:443", "[fd00::1]:8443"]);
    let (shown, result) = machine.install(&plan, "yes\n");
    result.unwrap();
    assert_eq!(
        machine.calls,
        [
            ASK_USER, MAKE_USER, RELOAD, ENABLE, RESTART, ACTIVE, MAIN_PID, ACTIVE, MAIN_PID
        ]
    );
    assert!(machine.pid_checks[1] - machine.pid_checks[0] >= Duration::from_secs(1));
    let installed = fs::read(machine.path(INSTALLED)).unwrap();
    assert_eq!(installed, b"the new program");
    assert_eq!(machine.mode(INSTALLED), 0o755);
    let unit = fs::read_to_string(machine.path(UNIT)).unwrap();
    assert_eq!(unit, plan.unit());
    assert_eq!(machine.mode(UNIT), 0o644);
    for part in [
        "Make the system user essorun-server",
        "/usr/local/bin/essorun-server",
        "/etc/systemd/system/essorun-server.service",
        "10.0.0.1:443",
        "[fd00::1]:8443",
        "/var/lib/essorun-server",
        "TCP port 443,",
        "TCP port 8443,",
        "sudo essorun-server first-start",
    ] {
        assert!(shown.contains(part), "{part} is missing in: {shown}");
    }
    // Nothing is left beside the two files.
    for (folder, count) in [("usr/local/bin", 1), ("etc/systemd/system", 3)] {
        assert_eq!(fs::read_dir(machine.path(folder)).unwrap().count(), count);
    }
}

#[test]
fn missing_listener_is_reported_for_an_empty_server() {
    let mut machine = Machine::new();
    machine.status = "Empty. Waiting for the first start.\n\
                      Address 10.0.0.1:443: not open.\n\
                      Address 10.0.0.2:443: open.\n";
    let (shown, result) = machine.install(&plan(&["10.0.0.1:443", "10.0.0.2:443"]), "yes\n");
    result.unwrap();
    for part in [
        "Address 10.0.0.1:443: not open.",
        "The server keeps trying.",
        "Next, run: sudo essorun-server first-start",
        "first-start and address print the first address.",
        "Devices cannot connect with that line until it is open.",
    ] {
        assert!(shown.contains(part), "{part} is missing in: {shown}");
    }
    assert!(!shown.contains("Address 10.0.0.2:443:"), "{shown}");
}

#[test]
fn missing_listener_is_reported_for_a_ready_server() {
    let mut machine = Machine::new();
    machine.status = "Ready. Link 3. 2 devices, 1 machines.\n\
                      Address 10.0.0.1:443: open.\n\
                      Address [fd00::1]:443: not open.\n";
    let (shown, result) = machine.install(&plan(&["10.0.0.1:443", "[fd00::1]:443"]), "yes\n");
    result.unwrap();
    for part in [
        "Address [fd00::1]:443: not open.",
        "The server keeps trying.",
        "Ready. Link 3.",
    ] {
        assert!(shown.contains(part), "{part} is missing in: {shown}");
    }
    assert!(!shown.contains("Address 10.0.0.1:443:"), "{shown}");
    assert!(!shown.contains("first-start"), "{shown}");
}

#[test]
fn a_second_time_updates_its_own_files_and_keeps_the_folder() {
    let mut machine = Machine::new();
    let first = plan(&["10.0.0.1:443"]);
    machine.install(&first, "yes\n").1.unwrap();
    fs::write(machine.path(DATA).join("server.db"), "the data").unwrap();
    fs::write(machine.path("download"), "a newer program").unwrap();
    machine.status = "Ready. Link 3. 2 devices, 1 machines.\nmore\n";

    let second = plan(&["10.0.0.2:8443"]);
    let (shown, result) = machine.install(&second, "yes\n");
    result.unwrap();
    assert_eq!(
        machine.calls,
        [
            ASK_USER, RELOAD, ENABLE, RESTART, ACTIVE, MAIN_PID, ACTIVE, MAIN_PID
        ]
    );
    assert_eq!(
        fs::read(machine.path(INSTALLED)).unwrap(),
        b"a newer program"
    );
    let unit = fs::read_to_string(machine.path(UNIT)).unwrap();
    assert_eq!(unit, second.unit());
    let data = machine.path(DATA).join("server.db");
    assert_eq!(fs::read(data).unwrap(), b"the data");
    assert!(shown.contains("Ready. Link 3."), "{shown}");
    assert!(!shown.contains("first-start"), "{shown}");

    // Now the installed program runs the command itself.
    let before = fs::metadata(machine.path(INSTALLED)).unwrap().ino();
    let (shown, result) = machine.install_from(INSTALLED, &second, "yes\n");
    result.unwrap();
    assert!(!shown.contains("Put this program"), "{shown}");
    assert_eq!(fs::metadata(machine.path(INSTALLED)).unwrap().ino(), before);
    // A program that others may change is replaced by a safe copy.
    fs::set_permissions(machine.path(INSTALLED), Permissions::from_mode(0o775)).unwrap();
    machine.install_from(INSTALLED, &second, "yes\n").1.unwrap();
    assert_eq!(machine.mode(INSTALLED), 0o755);
}

#[test]
fn something_foreign_is_named_and_nothing_changes() {
    type Prepare = fn(&mut Machine);
    let cases: [(Prepare, &str); 12] = [
        (
            |machine| fs::write(machine.path(UNIT), "[Service]\n").unwrap(),
            "did not write",
        ),
        (
            |machine| fs::write(machine.path(UNIT), format!("\n{MARK}\n")).unwrap(),
            "did not write",
        ),
        (
            |machine| symlink("/dev/null", machine.path(UNIT)).unwrap(),
            "did not write",
        ),
        (
            |machine| {
                let folder = machine.path("usr/lib/systemd/system");
                fs::create_dir_all(&folder).unwrap();
                fs::write(folder.join(SERVICE), MARK).unwrap();
            },
            "/usr/lib/systemd/system/essorun-server.service",
        ),
        (
            |machine| fs::create_dir(machine.path(DATA)).unwrap(),
            "belongs to the user",
        ),
        (
            |machine| {
                let other = machine.own_number() + 1;
                machine.user = Some(machine.user_line(other, "/usr/sbin/nologin"));
                fs::create_dir(machine.path(DATA)).unwrap();
            },
            "belongs to the user",
        ),
        (
            |machine| symlink("/tmp", machine.path(DATA)).unwrap(),
            "is not a folder",
        ),
        (
            |machine| machine.user = Some(machine.user_line(machine.own_number(), "/bin/bash")),
            "login shell \"/bin/bash\"",
        ),
        (
            |machine| machine.user = Some(machine.user_line(machine.own_number(), "")),
            "login shell",
        ),
        (
            |machine| machine.user = Some(machine.user_line(0, "/bin/false")),
            "rights of the administrator",
        ),
        (
            |machine| machine.user = Some("essorun-server:x\n".into()),
            "strange answer",
        ),
        (|machine| machine.broken = Some(ASK_USER), "it is broken"),
    ];
    for (number, (prepare, part)) in cases.into_iter().enumerate() {
        let mut machine = Machine::new();
        prepare(&mut machine);
        let before = machine.everything();
        let (shown, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
        let error = result.unwrap_err().to_string();
        assert!(error.contains(part), "case {number}: {error}");
        assert!(error.ends_with("Nothing was changed."), "{error}");
        assert_eq!(shown, "");
        assert_eq!(machine.calls, [ASK_USER], "case {number}");
        assert!(machine.everything() == before, "case {number}");
    }
}

#[test]
fn service_drop_ins_are_named_and_nothing_changes() {
    for folder in [
        "etc/systemd/system",
        "run/systemd/system",
        "usr/local/lib/systemd/system",
        "usr/lib/systemd/system",
        "lib/systemd/system",
        "etc/systemd/system.control",
        "run/systemd/system.control",
        "run/systemd/transient",
        "run/systemd/generator.early",
        "etc/systemd/system.attached",
        "run/systemd/system.attached",
        "run/systemd/generator",
        "run/systemd/generator.late",
    ] {
        let mut machine = Machine::new();
        let path = format!("{folder}/{SERVICE}.d");
        fs::create_dir_all(machine.path(&path)).unwrap();
        let before = machine.everything();

        let (shown, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
        let error = result.expect_err(&path).to_string();
        assert!(error.contains(&format!("/{path}")), "{error}");
        assert!(error.ends_with("Nothing was changed."), "{error}");
        assert_eq!(shown, "");
        assert_eq!(machine.calls, [ASK_USER]);
        assert!(machine.everything() == before);
    }
}

#[test]
fn a_service_that_stops_is_not_accepted() {
    let mut machine = Machine::new();
    machine.active_once = true;
    machine.wait = Duration::from_millis(1500);
    let (_, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
    assert!(result.unwrap_err().to_string().contains("journalctl"));
    assert!(
        machine
            .calls
            .windows(3)
            .any(|calls| calls == [ACTIVE, MAIN_PID, ACTIVE])
    );
}

#[test]
fn a_service_with_a_changed_pid_is_not_accepted() {
    let mut machine = Machine::new();
    machine.first_pid = Some("1234\n");
    machine.wait = Duration::from_millis(1500);
    let (_, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
    assert!(result.unwrap_err().to_string().contains("journalctl"));
    assert!(machine.pid_checks.len() >= 2);
}

#[test]
fn a_service_with_pid_zero_is_not_accepted() {
    let mut machine = Machine::new();
    machine.pid = "0\n";
    machine.wait = Duration::from_millis(1500);
    let (_, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
    assert!(result.unwrap_err().to_string().contains("journalctl"));
    assert!(!machine.pid_checks.is_empty());
}

#[test]
fn the_stability_check_has_to_fit_in_the_wait() {
    let mut machine = Machine::new();
    machine.wait = Duration::from_millis(500);
    let (_, result) = machine.install(&plan(&["10.0.0.1:443"]), "yes\n");
    assert!(result.unwrap_err().to_string().contains("journalctl"));
    assert_eq!(machine.pid_checks.len(), 1);
}

#[test]
fn without_a_clear_yes_nothing_changes() {
    for typed in ["", "\n", "no\n", "y\n", "Yes\n", "yes please\n"] {
        let mut machine = Machine::new();
        let before = machine.everything();
        let (shown, result) = machine.install(&plan(&["10.0.0.1:443"]), typed);
        assert_eq!(result.unwrap_err().to_string(), "Nothing was changed.");
        assert!(shown.ends_with("Type yes to go on.\n"), "{shown}");
        assert_eq!(machine.calls, [ASK_USER]);
        assert!(machine.everything() == before);
    }
}

#[test]
fn after_a_failure_the_next_run_finishes_the_work() {
    type Change = fn(&mut Machine);
    let cases: [(Change, Change, &str, usize); 7] = [
        (
            |machine| machine.broken = Some(MAKE_USER),
            |machine| machine.broken = None,
            "it is broken",
            0,
        ),
        (
            |machine| fs::remove_dir(machine.path("usr/local/bin")).unwrap(),
            |machine| fs::create_dir(machine.path("usr/local/bin")).unwrap(),
            "Could not write /usr/local/bin/essorun-server",
            1,
        ),
        (
            |machine| fs::remove_dir(machine.path("etc/systemd/system")).unwrap(),
            |machine| fs::create_dir(machine.path("etc/systemd/system")).unwrap(),
            "Could not write /etc/systemd/system/essorun-server.service",
            2,
        ),
        (
            |machine| machine.broken = Some(RELOAD),
            |machine| machine.broken = None,
            "it is broken",
            3,
        ),
        (
            |machine| machine.broken = Some(ENABLE),
            |machine| machine.broken = None,
            "it is broken",
            4,
        ),
        (
            |machine| machine.broken = Some(RESTART),
            |machine| machine.broken = None,
            "it is broken",
            5,
        ),
        (
            |machine| machine.broken = Some(ACTIVE),
            |machine| machine.broken = None,
            "journalctl -u essorun-server",
            6,
        ),
    ];
    let plan = plan(&["10.0.0.1:443"]);
    for (spoil, repair, part, done) in cases {
        let mut machine = Machine::new();
        spoil(&mut machine);
        machine.wait = Duration::from_millis(500);
        let (shown, result) = machine.install(&plan, "yes\n");
        let error = result.unwrap_err().to_string();
        assert!(error.contains(part), "{error}");
        assert!(error.contains("run the same command again"), "{error}");
        let (_, end) = shown.split_once("Done before:\n").unwrap();
        let (before, rest) = end.split_once("Not done:\n").unwrap();
        assert_eq!(before.lines().count(), done, "{shown}");
        assert_eq!(rest.matches("- ").count(), 7 - done, "{shown}");

        repair(&mut machine);
        machine.wait = Duration::from_secs(3);
        let (_, result) = machine.install(&plan, "yes\n");
        result.unwrap();
        assert_eq!(machine.calls.contains(&MAKE_USER.to_owned()), done == 0);
        let unit = fs::read_to_string(machine.path(UNIT)).unwrap();
        assert_eq!(unit, plan.unit());
        let installed = fs::read(machine.path(INSTALLED)).unwrap();
        assert_eq!(installed, b"the new program");
    }
}

#[test]
fn a_half_written_file_of_an_earlier_try_is_replaced() {
    let mut machine = Machine::new();
    let half = machine.path("usr/local/bin/.essorun-server.new");
    // It must not be written through a link either.
    let elsewhere = machine.path("elsewhere");
    fs::write(&elsewhere, "keep this").unwrap();
    symlink(&elsewhere, &half).unwrap();
    machine
        .install(&plan(&["10.0.0.1:443"]), "yes\n")
        .1
        .unwrap();
    assert!(fs::symlink_metadata(&half).is_err());
    assert_eq!(fs::read(&elsewhere).unwrap(), b"keep this");
    let installed = fs::read(machine.path(INSTALLED)).unwrap();
    assert_eq!(installed, b"the new program");
}

fn value<'a>(unit: &'a str, name: &str) -> Vec<&'a str> {
    unit.lines()
        .filter_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        .collect()
}

#[test]
fn only_a_low_port_gets_its_one_right() {
    let names = ["CapabilityBoundingSet", "AmbientCapabilities"];
    for (addresses, right) in [
        (&["10.0.0.1:1024"][..], ""),
        (&["10.0.0.1:8443", "10.0.0.2:65535"], ""),
        (&["10.0.0.1:1023"], "CAP_NET_BIND_SERVICE"),
        (&["10.0.0.1:8443", "[fd00::1]:443"], "CAP_NET_BIND_SERVICE"),
    ] {
        let unit = plan(addresses).unit();
        for name in names {
            assert_eq!(value(&unit, name), [right], "{addresses:?}");
        }
    }
}

#[test]
fn the_service_locks_down_runtime_paths_and_ipc() {
    let unit = plan(&["10.0.0.1:443"]).unit();
    assert_eq!(value(&unit, "ReadOnlyPaths"), ["/run"]);
    assert_eq!(value(&unit, "PrivateIPC"), ["yes"]);
    assert_eq!(value(&unit, "InaccessiblePaths"), ["/dev/shm /dev/mqueue"]);
}

#[test]
fn the_service_names_only_checked_addresses() {
    let unit = plan(&["10.0.0.1:443", "[fd00::1%7]:8443"]).unit();
    assert_eq!(unit.lines().next(), Some(MARK));
    assert_eq!(
        value(&unit, "ExecStart"),
        [
            "/usr/local/bin/essorun-server --folder /var/lib/essorun-server run --listen 10.0.0.1:443 --listen [fd00::1]:8443"
        ]
    );
    let private: SocketAddr = "10.0.0.1:443".parse().unwrap();
    let public: SocketAddr = "1.1.1.1:443".parse().unwrap();
    let unit = Plan::new(&[private], true).unwrap().unit();
    assert!(value(&unit, "ExecStart")[0].ends_with("443 --public"));
    for flag in [false, true] {
        let error = Plan::new(&[private, public], flag).err().unwrap();
        assert!(error.to_string().contains("public"), "{error}");
    }
    assert!(Plan::new(&[private; 2], false).is_err());
}
