//! A made-up machine with the real daemon. The tool finds it on its own, by the
//! home folder.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

/// This test program can also be the daemon. A second `cargo build` for the real
/// program would compile nearly everything once more, because it needs other
/// parts of the libraries. The tests of the daemon use the real program, and
/// both do nothing but call this function.
#[test]
#[ignore = "the other tests start this as their daemon"]
fn the_daemon() {
    // Somebody who runs all tests by hand must not get a daemon for the real
    // home folder.
    if std::env::var_os("ESSORUN_TEST").is_none() {
        return;
    }
    let worked = essorun_daemon::run_until_stopped() == ExitCode::SUCCESS;
    std::process::exit(if worked { 0 } else { 1 });
}

fn daemon_program() -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["machine::the_daemon", "--exact", "--ignored", "--nocapture"]);
    command.stdout(Stdio::null());
    command
}

pub struct Said {
    pub worked: bool,
    pub out: String,
    pub error: String,
}

impl Said {
    /// The output of a command that must have worked.
    #[track_caller]
    pub fn good(self) -> String {
        assert!(self.worked, "{}{}", self.out, self.error);
        self.out
    }

    /// The error of a command that must not have worked.
    #[track_caller]
    pub fn bad(self) -> String {
        assert!(!self.worked, "it worked: {}", self.out);
        self.error
    }
}

pub struct Machine {
    #[cfg(target_os = "macos")]
    keychain: Option<essorun_client::computer::TestKeychain>,
    /// Removed at the end.
    _folder: tempfile::TempDir,
    /// Its name has a space, as the usual folder of Essorun on a Mac.
    home: PathBuf,
    daemon: Option<Child>,
    /// The only server name that the tool can find, when there is one.
    #[cfg(target_os = "linux")]
    pub known_name: Option<&'static str>,
}

impl Machine {
    /// Nothing runs yet.
    pub fn new() -> Self {
        // The usual place on a Mac has a name that is too long for a socket.
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let home = folder.path().canonicalize().unwrap().join("a home");
        for name in ["my-app", "fake"] {
            let mut make = std::fs::DirBuilder::new();
            make.recursive(true).mode(0o700);
            make.create(home.join(name)).unwrap();
        }
        let project = home.join("my-app");
        let git = |args: &[&str]| {
            let git = Command::new("git")
                .args(args)
                .current_dir(&project)
                .output();
            assert!(git.unwrap().status.success(), "git {args:?}");
        };
        git(&["init", "--quiet", "--initial-branch", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(project.join("README.md"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "--message", "first"]);
        Self {
            #[cfg(target_os = "macos")]
            keychain: None,
            _folder: folder,
            home,
            daemon: None,
            #[cfg(target_os = "linux")]
            known_name: None,
        }
    }

    pub fn computer() -> Self {
        let machine = Self::new();
        #[cfg(target_os = "macos")]
        {
            let mut machine = machine;
            machine.keychain =
                Some(essorun_client::computer::TestKeychain::new(machine.home()).unwrap());
            machine
        }
        #[cfg(not(target_os = "macos"))]
        machine
    }

    pub fn running() -> Self {
        let mut machine = Self::new();
        machine.start();
        machine.essorun(&["project", "add", "my-app"]).good();
        machine
    }

    #[cfg(target_os = "macos")]
    pub fn keychain_scope(&self) -> essorun_client::computer::TestKeychainGuard {
        let keychain = self
            .keychain
            .as_ref()
            .expect("this test machine needs a fixture Keychain");
        essorun_client::computer::use_test_keychain(keychain.path())
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Where the tool and the daemon find each other.
    pub fn folder(&self) -> PathBuf {
        self.home().join(if cfg!(target_os = "macos") {
            "Library/Application Support/Essorun"
        } else {
            ".local/share/essorun"
        })
    }

    pub fn start(&mut self) {
        self.start_behind(None);
    }

    /// `shell` can change what the agent says. `$@` in it starts the agent.
    pub fn start_behind(&mut self, shell: Option<&str>) {
        self.start_with(shell, None, None);
    }

    pub fn start_through(&mut self, proxy: std::net::SocketAddr) {
        self.start_with(None, Some(proxy), None);
    }

    pub fn start_stopping_at(&mut self, proxy: std::net::SocketAddr, point: &str) {
        self.start_with(None, Some(proxy), Some(point));
    }

    fn start_with(
        &mut self,
        shell: Option<&str>,
        proxy: Option<std::net::SocketAddr>,
        stop_at: Option<&str>,
    ) {
        let mut agent = json!([
            essorun_fake_agent::path(),
            "--state",
            self.home().join("fake"),
        ]);
        if let Some(shell) = shell {
            let mut all = json!(["/bin/sh", "-c", shell, "sh"]);
            let agent = agent.as_array_mut().unwrap();
            all.as_array_mut().unwrap().append(agent);
            *agent = all.as_array().unwrap().clone();
        }
        let settings = json!({
            "agent": agent,
            "plain_workspaces": true,
            "remote_proxy": proxy,
            "stop_at": stop_at,
        });
        let daemon = daemon_program()
            .env_remove("ESSORUN_FOLDER")
            .env("HOME", self.home())
            .env("ESSORUN_TEST", settings.to_string())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        self.daemon = Some(daemon.unwrap());
        let socket = self.folder().join("private/daemon.sock");
        eventually("the daemon answers", || {
            let mut stream = UnixStream::connect(&socket).ok()?;
            stream.write_all(b"\"projects\"\n").ok()?;
            let mut line = String::new();
            let read = BufReader::new(stream).read_line(&mut line).ok()?;
            (read > 0).then_some(())
        });
    }

    /// The way in which the system stops it.
    pub fn stop(&mut self) {
        let mut daemon = self.daemon.take().unwrap();
        let pid = nix::unistd::Pid::from_raw(daemon.id() as i32);
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
        assert!(daemon.wait().unwrap().success());
    }

    /// Wait for the process to reach its test point. It stays stopped until killed.
    pub fn wait_until_stopped(&mut self) {
        use nix::{
            sys::{
                signal::Signal,
                wait::{WaitPidFlag, WaitStatus, waitpid},
            },
            unistd::Pid,
        };

        let pid = Pid::from_raw(self.daemon.as_ref().unwrap().id().cast_signed());
        eventually("the daemon stops at the test point", || {
            match waitpid(pid, Some(WaitPidFlag::WUNTRACED | WaitPidFlag::WNOHANG)).unwrap() {
                WaitStatus::Stopped(_, Signal::SIGSTOP) => Some(()),
                WaitStatus::StillAlive => None,
                status => {
                    if matches!(status, WaitStatus::Exited(..) | WaitStatus::Signaled(..)) {
                        // waitpid already collected it.
                        self.daemon = None;
                    }
                    panic!("unexpected daemon status: {status:?}");
                }
            }
        });
    }

    pub fn kill(&mut self) {
        use std::os::unix::process::ExitStatusExt;

        let mut daemon = self.daemon.take().unwrap();
        daemon.kill().unwrap();
        assert_eq!(daemon.wait().unwrap().signal(), Some(9));
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = self.tool();
        command
            .args(args)
            .current_dir(self.home())
            .env_remove("ESSORUN_FOLDER")
            .env("HOME", self.home());
        command
    }

    fn tool(&self) -> Command {
        #[cfg(target_os = "macos")]
        if let Some(keychain) = &self.keychain {
            let mut command = Command::new(computer_test_tool());
            command.arg(keychain.path());
            return command;
        }
        #[cfg(target_os = "linux")]
        if let Some(name) = self.known_name {
            return self.tool_that_knows(name);
        }
        Command::new(env!("CARGO_BIN_EXE_essorun"))
    }

    /// The real program with other files for the lookup of names. It asks no DNS
    /// server, and only `name` is found.
    #[cfg(target_os = "linux")]
    fn tool_that_knows(&self, name: &str) -> Command {
        let (hosts, order) = (self.home().join("hosts"), self.home().join("order"));
        std::fs::write(&hosts, format!("127.0.0.1 localhost {name}\n")).unwrap();
        std::fs::write(&order, "hosts: files\n").unwrap();
        let mut command = Command::new("bwrap");
        command.args(["--dev-bind", "/", "/", "--ro-bind"]);
        command.arg(hosts).args(["/etc/hosts", "--ro-bind"]);
        command.arg(order).arg("/etc/nsswitch.conf");
        command.args(["--", env!("CARGO_BIN_EXE_essorun")]);
        command
    }

    /// Runs the tool in the home folder, without anything to type.
    pub fn essorun(&self, args: &[&str]) -> Said {
        self.typing(args, "")
    }

    pub fn typing(&self, args: &[&str], typed: &str) -> Said {
        let mut command = self.command(args);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // It may end before it reads everything.
        let _ = stdin.write_all(typed.as_bytes());
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        Said {
            worked: output.status.success(),
            out: String::from_utf8(output.stdout).unwrap(),
            error: String::from_utf8(output.stderr).unwrap(),
        }
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let out = self.essorun(&[&["--json"], args].concat()).good();
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("not JSON: {out}"))
    }

    /// Starts a session and returns its whole name.
    pub fn session(&self, message: &str) -> String {
        let start = ["start", "--project", "my-app", "--agent", "codex", message];
        let reply = self.json(&start);
        reply["session"]["id"].as_str().unwrap().to_owned()
    }

    /// Waits until the agent is done, as a script would do it.
    pub fn settled(&self, session: &str) -> String {
        self.essorun(&["open", session]).good()
    }

    pub fn messages(&self) -> Vec<String> {
        essorun_fake_agent::messages(&self.home().join("fake"))
    }
}

#[cfg(target_os = "macos")]
fn computer_test_tool() -> &'static Path {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--example",
                "computer-test-tool",
                "--message-format",
                "json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .expect("cargo can be started");
        assert!(output.status.success(), "the test CLI could not be built");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|value| Some(PathBuf::from(value["executable"].as_str()?)))
            .expect("cargo names the test CLI")
    })
}

impl Drop for Machine {
    fn drop(&mut self) {
        if self.daemon.is_some() && !std::thread::panicking() {
            self.stop();
        } else if let Some(mut daemon) = self.daemon.take() {
            // The agents end when their input is closed.
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
    }
}

pub fn eventually<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "this did not happen: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}
