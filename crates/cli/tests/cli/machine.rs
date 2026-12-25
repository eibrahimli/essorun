//! A made-up machine with the real daemon. The tool finds it on its own, by the
//! home folder.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

/// Builds the daemon when needed and says where it is.
fn daemon_program() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            // With the whole workspace in mind, finished libraries are used again.
            .args(["build", "--quiet", "--workspace", "--bin", "essorun-daemon"])
            .args(["--message-format", "json-render-diagnostics"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success(), "the daemon could not be built");
        let text = String::from_utf8(output.stdout).unwrap();
        let lines = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok());
        let mut programs =
            lines.filter_map(|line: Value| Some(PathBuf::from(line["executable"].as_str()?)));
        let is_daemon = |path: &PathBuf| path.ends_with("essorun-daemon");
        programs.find(is_daemon).expect("cargo names the program")
    })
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
    home: tempfile::TempDir,
    daemon: Option<Child>,
}

impl Machine {
    /// Nothing runs yet.
    pub fn new() -> Self {
        // The usual place on a Mac has a name that is too long for a socket.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        for name in ["my-app", "fake"] {
            let mut make = std::fs::DirBuilder::new();
            make.mode(0o700).create(home.path().join(name)).unwrap();
        }
        let project = home.path().join("my-app");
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
        Self { home, daemon: None }
    }

    pub fn running() -> Self {
        let mut machine = Self::new();
        machine.start();
        machine.essorun(&["project", "add", "my-app"]).good();
        machine
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    pub fn start(&mut self) {
        let settings = json!({
            "agent": [
                essorun_fake_agent::path(),
                "--state",
                self.home().join("fake"),
            ],
            "plain_workspaces": true,
        });
        let daemon = Command::new(daemon_program())
            .env_remove("ESSORUN_FOLDER")
            .env("HOME", self.home())
            .env("ESSORUN_TEST", settings.to_string())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        self.daemon = Some(daemon.unwrap());
        let place = if cfg!(target_os = "macos") {
            "Library/Application Support/Essorun/private/daemon.sock"
        } else {
            ".local/share/essorun/private/daemon.sock"
        };
        let socket = self.home().join(place);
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

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_essorun"));
        command
            .args(args)
            .current_dir(self.home())
            .env_remove("ESSORUN_FOLDER")
            .env("HOME", self.home());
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
