//! A made-up machine: a folder for Essorun, a small Git project, the fake agent
//! and the real program `essorun-daemon`.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::DirBuilderExt,
        net::UnixStream,
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use essorun_agent::process;
use essorun_core::{
    api::{Entry, Item, NewSession, ProjectSettings, Reply, Request, SessionInfo, SessionState},
    id::Id,
};
use essorun_store::daemon::DaemonStore;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use serde_json::{Value, json};

/// No step of a test may take longer than this.
const PATIENCE: Duration = Duration::from_secs(40);

pub struct Machine {
    /// Removed at the end.
    _folder: tempfile::TempDir,
    /// The same folder, without links.
    home: PathBuf,
    /// What the daemon reads from `ESSORUN_TEST`.
    pub settings: Value,
    /// What the running daemon got.
    started_with: String,
    pub no_agent_control_group: bool,
    daemon: Option<Child>,
}

impl Machine {
    /// Everything is there, but the daemon does not run yet.
    pub fn new() -> Self {
        Self::with_real_workspaces(real_workspaces())
    }

    pub fn with_real_workspaces(real: bool) -> Self {
        // The usual place on a Mac has a name that is too long for a socket. The
        // real sandbox hides `/tmp`, so it needs a folder somewhere else.
        let place = if real {
            std::env::var_os("ESSORUN_TEST_WORKSPACES")
                .map_or_else(|| std::env::home_dir().unwrap(), PathBuf::from)
        } else {
            "/tmp".into()
        };
        let temporary = tempfile::tempdir_in(place).unwrap();
        let home = temporary.path().canonicalize().unwrap();
        let folder = |name: &str| {
            let folder = home.join(name);
            let mut make = std::fs::DirBuilder::new();
            make.mode(0o700).create(&folder).unwrap();
            folder
        };
        folder("essorun");
        folder("fake");
        make_project(&folder("my-app"));
        let mut machine = Self {
            _folder: temporary,
            home,
            // The disk of the machine that tests must not decide about a test.
            settings: json!({ "plain_workspaces": !real, "limits": { "disk_percent": 0 } }),
            started_with: String::new(),
            no_agent_control_group: false,
            daemon: None,
        };
        machine.set_agent(&[]);
        machine
    }

    /// With a running daemon and the project `my-app`.
    pub fn running() -> Self {
        let mut machine = Self::new();
        machine.start();
        machine.add_project();
        machine
    }

    pub fn with_limits(limits: Value) -> Self {
        let mut machine = Self::new();
        machine.settings["limits"] = limits;
        machine.start();
        machine.add_project();
        machine
    }

    /// The fake agent, with extra options. Counts from the next start on.
    pub fn set_agent(&mut self, extra: &[&str]) {
        let mut agent = vec![
            essorun_fake_agent::path().display().to_string(),
            "--state".into(),
            self.fake().display().to_string(),
        ];
        agent.extend(extra.iter().map(|&option| option.into()));
        self.settings["agent"] = json!(agent);
    }

    /// The fake agent behind a shell command. `$@` in it starts the agent.
    pub fn set_agent_behind(&mut self, shell: &str) {
        let shell = json!(["/bin/sh", "-c", shell, "sh"]);
        let agent = self.settings["agent"].as_array().unwrap().clone();
        let all = shell.as_array().unwrap().iter().cloned().chain(agent);
        self.settings["agent"] = all.collect();
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn folder(&self) -> PathBuf {
        self.home().join("essorun")
    }

    pub fn project(&self) -> PathBuf {
        self.home().join("my-app")
    }

    pub fn fake(&self) -> PathBuf {
        self.home().join("fake")
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.home().join("daemon.log")).unwrap_or_default()
    }

    /// Everything that helps to understand a test that failed on a machine that
    /// we cannot look at. It must work in every state, so nothing here can fail.
    fn describe(&self) -> String {
        let mut text = format!("\n=== the machine ===\nsettings: {}\n", self.started_with);
        text += &match self.daemon.as_ref().map(|daemon| daemon.id() as i32) {
            Some(pid) => {
                let all = process::list();
                let alive = all.map(|all| all.iter().any(|one| one.pid == pid));
                format!("the daemon: {pid}, alive: {alive:?}\n")
            }
            None => "the daemon: not running\n".into(),
        };
        let socket = self.folder().join("private/daemon.sock");
        let answers = answers_within(&socket, Duration::from_secs(3));
        text += &format!("it answers: {}\n", answers.is_some());
        text += &format!("messages that reached the agent: {:?}\n", self.messages());
        let ps = Command::new("ps")
            .args(["-axww", "-o", "pid=,ppid=,pgid=,etime=,command="])
            .output();
        let all = ps.map(|ps| String::from_utf8_lossy(&ps.stdout).into_owned());
        let home = self.home.display().to_string();
        let family = self
            .daemon
            .as_ref()
            .and_then(|one| process::family(one.id() as i32));
        let family = family.unwrap_or_default();
        for line in all.unwrap_or_default().lines() {
            let pid = line
                .split_whitespace()
                .next()
                .and_then(|pid| pid.parse().ok());
            if line.contains(&home) || family.iter().any(|one| Some(one.pid) == pid) {
                text += &format!("program: {}\n", line.chars().take(300).collect::<String>());
            }
        }
        text += &self
            .describe_store()
            .unwrap_or_else(|error| format!("database: {error}\n"));
        text + "the log of the daemon:\n" + &self.log()
    }

    fn describe_store(&self) -> essorun_store::Result<String> {
        let file = self.folder().join("private/daemon.db");
        if !file.exists() {
            return Ok("database: none\n".into());
        }
        let store = DaemonStore::open_to_read(&file)?;
        let mut text = String::new();
        for job in store.jobs()? {
            text += &format!("job: {job:?}\n");
        }
        for info in [store.sessions(false)?, store.sessions(true)?].concat() {
            let details = store.details(&info.id)?;
            text += &format!("session: {details:?}\n");
            text += &format!("  a message waits: {}\n", store.has_waiting(&info.id)?);
            let entries = store.read(&info.id, info.newest.saturating_sub(30), 30)?;
            for line in story(&entries.unwrap_or((info, Vec::new())).1) {
                let line: String = line.chars().take(300).collect();
                text += &format!("  {line:?}\n");
            }
        }
        Ok(text + &format!("saved programs: {:?}\n", store.programs(&boot())?))
    }

    /// Everything that really reached the agent.
    pub fn messages(&self) -> Vec<String> {
        essorun_fake_agent::messages(&self.fake())
    }

    pub fn command(&self) -> Command {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home().join("daemon.log"))
            .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_essorun-daemon"));
        command
            .env("ESSORUN_FOLDER", self.folder())
            .env("ESSORUN_TEST", self.settings.to_string())
            .env("PATH", self.path())
            .env("ESSORUN_SILENT_PS", self.silent_ps())
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            // As systemd and launchd start it.
            .process_group(0);
        if self.no_agent_control_group {
            command.env("ESSORUN_TEST_NO_AGENT_CGROUP", "1");
        }
        command
    }

    /// While this file exists, the system does not tell the daemon which
    /// programs run, as with a `ps` that hangs.
    pub fn silent_ps(&self) -> PathBuf {
        self.home().join("silent-ps")
    }

    /// The programs in this folder go before those of the system.
    pub fn programs_first(&self) -> PathBuf {
        self.home().join("bin")
    }

    fn path(&self) -> std::ffi::OsString {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let ours = std::iter::once(self.programs_first());
        std::env::join_paths(ours.chain(std::env::split_paths(&path))).unwrap()
    }

    pub fn start(&mut self) {
        self.spawn();
        let socket = self.folder().join("private/daemon.sock");
        eventually("the daemon answers", || {
            let ended = self.daemon.as_mut().unwrap().try_wait().unwrap();
            assert!(ended.is_none(), "it ended with {ended:?}: {}", self.log());
            answers(&socket)
        });
    }

    /// Does not wait until the daemon answers. It may even die before that.
    pub fn spawn(&mut self) {
        assert!(self.daemon.is_none(), "it runs already");
        self.started_with = self.settings.to_string();
        self.daemon = Some(self.command().spawn().unwrap());
    }

    /// Starts the daemon so that it kills itself at this point.
    pub fn start_and_die_at(&mut self, point: &str) {
        self.settings["die_at"] = json!(point);
        self.spawn();
        self.settings["die_at"] = Value::Null;
    }

    pub fn wait_until_answers(&self) {
        let socket = self.folder().join("private/daemon.sock");
        eventually("the daemon answers", || answers(&socket));
    }

    /// Waits for the daemon that kills itself.
    pub fn wait_until_dead(&mut self) {
        // It stays ours until it is dead, so that a failed test leaves nothing.
        let daemon = self.daemon.as_mut().unwrap();
        let ended = eventually("the daemon dies", || daemon.try_wait().unwrap());
        self.daemon = None;
        assert_eq!(ended.signal(), Some(9), "{}", self.log());
    }

    /// Waits for the daemon that ends by itself.
    pub fn wait_until_ended(&mut self) -> ExitStatus {
        let daemon = self.daemon.as_mut().unwrap();
        let ended = eventually("the daemon ends", || daemon.try_wait().unwrap());
        self.daemon = None;
        ended
    }

    pub fn pid(&self) -> i32 {
        self.daemon.as_ref().unwrap().id() as i32
    }

    /// Whether the daemon has written down this program of its own.
    pub fn is_saved(&self, pid: i32) -> bool {
        let file = self.folder().join("private/daemon.db");
        let store = DaemonStore::open_to_read(&file);
        let saved = store.and_then(|store| store.programs(&boot()));
        saved.is_ok_and(|saved| saved.iter().any(|one| one.pid == pid))
    }

    pub fn wait_until_saved(&self, pid: i32) {
        eventually("the program is written down", || {
            self.is_saved(pid).then_some(())
        });
    }

    /// `kill -9`, as when the system has no memory left.
    pub fn kill(&mut self) {
        let mut daemon = self.daemon.take().unwrap();
        daemon.kill().unwrap();
        daemon.wait().unwrap();
    }

    /// The normal way to stop.
    pub fn stop(&mut self) -> (ExitStatus, Duration) {
        let began = Instant::now();
        kill(Pid::from_raw(self.pid()), Signal::SIGTERM).unwrap();
        let daemon = self.daemon.as_mut().unwrap();
        let ended = eventually("the daemon stops", || daemon.try_wait().unwrap());
        self.daemon = None;
        (ended, began.elapsed())
    }

    pub fn restart(&mut self) {
        assert!(self.stop().0.success(), "{}", self.log());
        self.start();
    }

    pub fn device(&self) -> Device {
        Device::connect(&self.folder().join("private/daemon.sock"))
    }

    pub fn ask(&self, request: Request) -> Reply {
        self.device().ask(&request)
    }

    pub fn add_project(&self) {
        let reply = self.ask(Request::AddProject(self.project_settings()));
        assert_eq!(reply, Reply::Done);
    }

    pub fn project_settings(&self) -> ProjectSettings {
        ProjectSettings {
            name: "my-app".into(),
            folder: self.project(),
            main_branch: None,
            copy: Vec::new(),
            setup: None,
            check: None,
        }
    }

    pub fn new_session(&self, message: &str) -> NewSession {
        NewSession {
            files: Vec::new(),
            id: Id::random(),
            project: "my-app".into(),
            agent: "codex".into(),
            message: message.into(),
            new_worktree: true,
            settings: Default::default(),
            permission: None,
        }
    }

    pub fn start_session(&self, message: &str) -> Id {
        let new = self.new_session(message);
        let id = new.id.clone();
        let reply = self.ask(Request::Start(new));
        assert!(matches!(reply, Reply::Session(_)), "{reply:?}");
        id
    }

    pub fn try_to_say(&self, session: &Id, text: &str) -> Reply {
        self.ask(Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: session.clone(),
            text: text.into(),
        })
    }

    pub fn say(&self, session: &Id, text: &str) {
        assert_eq!(self.try_to_say(session, text), Reply::Done, "{text}");
    }

    pub fn info(&self, session: &Id) -> SessionInfo {
        self.read(session, 0, 1).0
    }

    pub fn read(&self, session: &Id, after: u64, most: u32) -> (SessionInfo, Vec<Entry>) {
        let request = Request::Read {
            session: session.clone(),
            after,
            most,
        };
        match self.ask(request) {
            Reply::History { session, entries } => (session, entries),
            other => panic!("{other:?}"),
        }
    }

    /// The whole history. Its numbers have no gaps.
    pub fn history(&self, session: &Id) -> Vec<Entry> {
        let mut all: Vec<Entry> = Vec::new();
        loop {
            let after = all.last().map_or(0, |entry| entry.number);
            let (_, part) = self.read(session, after, 1000);
            if part.is_empty() {
                break;
            }
            all.extend(part);
        }
        for (entry, expected) in all.iter().zip(1..) {
            assert_eq!(entry.number, expected, "a gap or a repeated number");
        }
        all
    }

    /// The history in short words, to compare it.
    pub fn story(&self, session: &Id) -> Vec<String> {
        story(&self.history(session))
    }

    pub fn wait_for(&self, session: &Id, state: SessionState) -> SessionInfo {
        let mut last = None;
        let began = Instant::now();
        while began.elapsed() < PATIENCE {
            let info = self.info(session);
            if info.state == state {
                return info;
            }
            last = Some(info.state);
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "it is {last:?} and not {state:?}: {:#?}",
            self.story(session)
        );
    }

    /// Waits for an entry of the history that does not come from the user.
    pub fn wait_for_word(&self, session: &Id, word: &str) {
        eventually(word, || {
            self.story(session)
                .iter()
                .any(|line| line.contains(word) && !line.starts_with("user: "))
                .then_some(())
        });
    }

    /// The number of the question that is open now.
    pub fn wait_for_question(&self, session: &Id) -> u64 {
        self.wait_for(session, SessionState::NeedsYou);
        let is_question = |entry: &&Entry| matches!(entry.item, Item::Question { .. });
        let history = self.history(session);
        history.iter().rfind(is_question).unwrap().number
    }

    pub fn answer(&self, session: &Id, question: u64, choice: &str) -> Reply {
        self.ask(Request::Answer {
            session: session.clone(),
            question,
            choice: choice.into(),
        })
    }

    /// Programs that belong to this machine: agents and what they started.
    #[cfg(target_os = "linux")]
    pub fn programs(&self) -> Vec<i32> {
        let temp = format!("TMPDIR={}", self.home.display());
        let ours = |pid: &i32| {
            let environment = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let mut all = environment.split(|byte| *byte == 0);
            // Git and its hooks work in the project.
            let works_here = std::fs::read_link(format!("/proc/{pid}/cwd"));
            all.any(|one| one.starts_with(temp.as_bytes()))
                || works_here.is_ok_and(|folder| folder.starts_with(&self.home))
        };
        let all = process::list().unwrap();
        let all = all.into_iter().map(|process| process.pid);
        all.filter(ours).collect()
    }

    /// The Mac does not show the environment, so only the agents are found, by
    /// the folder of this test in their arguments.
    #[cfg(not(target_os = "linux"))]
    pub fn programs(&self) -> Vec<i32> {
        let output = Command::new("/bin/ps")
            .args(["-axww", "-o", "pid=,command="])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let state = format!("--state {}", self.fake().display());
        let ours = text.lines().filter(|line| line.contains(&state));
        ours.filter_map(|line| line.split_whitespace().next()?.parse().ok())
            .collect()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}", self.describe());
        }
        if let Some(mut daemon) = self.daemon.take() {
            let _ = kill(Pid::from_raw(daemon.id() as i32), Signal::SIGTERM);
            let end = Instant::now() + Duration::from_secs(12);
            while Instant::now() < end && matches!(daemon.try_wait(), Ok(None)) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        for pid in self.programs() {
            let _ = kill(Pid::from_raw(pid), Signal::SIGKILL);
        }
    }
}

pub fn story(history: &[Entry]) -> Vec<String> {
    let mut story: Vec<String> = Vec::new();
    let mut text_goes_on = false;
    for entry in history {
        let is_text = matches!(entry.item, Item::Text { .. });
        let line = match &entry.item {
            Item::Text { text } if text_goes_on => {
                story.last_mut().unwrap().push_str(text);
                continue;
            }
            Item::Text { text } => format!("text: {text}"),
            Item::User { text, .. } => format!("user: {text}"),
            Item::Thought { text } => format!("thought: {text}"),
            Item::Tool(step) => format!("tool: {step:?}"),
            Item::Plan { steps } => format!("plan: {steps:?}"),
            Item::Notice { text } => format!("notice: {text}"),
            Item::Question { step, .. } => {
                format!("question: {}", step.title.as_deref().unwrap_or_default())
            }
            Item::Answered { choice, .. } => {
                format!("answered: {}", choice.as_deref().unwrap_or("-"))
            }
            Item::State { state, reason } => match reason {
                Some(reason) => format!("{state:?}: {reason}"),
                None => format!("{state:?}"),
            },
        };
        story.push(line);
        text_goes_on = is_text;
    }
    story
}

/// Only a real answer counts. For a moment after a kill, the system still takes
/// a line to the old daemon.
fn answers(socket: &Path) -> Option<()> {
    answers_within(socket, PATIENCE)
}

fn answers_within(socket: &Path, time: Duration) -> Option<()> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(time)).ok()?;
    stream.write_all(b"\"projects\"\n").ok()?;
    let mut line = String::new();
    let read = BufReader::new(stream).read_line(&mut line).ok()?;
    (read > 0).then_some(())
}

/// One line to the daemon.
pub struct Device {
    stream: BufReader<UnixStream>,
}

impl Device {
    pub fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        let stream = BufReader::new(stream);
        Self { stream }
    }

    pub fn send(&mut self, line: &[u8]) {
        self.stream.get_mut().write_all(line).unwrap();
    }

    /// `false` when the daemon has hung up.
    pub fn try_send(&mut self, part: &[u8]) -> bool {
        self.stream.get_mut().write_all(part).is_ok()
    }

    pub fn ask(&mut self, request: &Request) -> Reply {
        let line = serde_json::to_string(request).unwrap() + "\n";
        self.send(line.as_bytes());
        self.next().expect("the daemon answers")
    }

    /// `None` means that the daemon ended the line.
    pub fn next(&mut self) -> Option<Reply> {
        let mut line = String::new();
        match self.stream.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => None,
            Err(error) => panic!("no answer: {error}"),
        }
    }

    pub fn follow(mut self, session: &Id, after: u64) -> Self {
        let request = Request::Follow {
            session: session.clone(),
            after,
        };
        let line = serde_json::to_string(&request).unwrap() + "\n";
        self.send(line.as_bytes());
        self
    }

    /// Collects what comes until the session has this state.
    pub fn until(&mut self, wanted: SessionState) -> Vec<Entry> {
        let mut all = Vec::new();
        loop {
            match self.next() {
                Some(Reply::History { entries, .. }) => all.extend(entries),
                other => panic!("{other:?}"),
            }
            let last = all.iter().rev().find_map(|entry: &Entry| match entry.item {
                Item::State { state, .. } => Some(state),
                _ => None,
            });
            if last == Some(wanted) {
                return all;
            }
        }
    }
}

/// With `ESSORUN_REAL_WORKSPACES=1`, all tests run with the workspaces and the
/// sandbox of `essorun_workspace` instead of plain Git worktrees.
pub fn real_workspaces() -> bool {
    std::env::var_os("ESSORUN_REAL_WORKSPACES").is_some()
}

/// The name of the present start of the machine, as the daemon finds it.
pub fn boot() -> String {
    let name = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap()
    } else {
        let mut sysctl = Command::new("/usr/sbin/sysctl");
        let output = sysctl.args(["-n", "kern.bootsessionuuid"]).output();
        String::from_utf8(output.unwrap().stdout).unwrap()
    };
    name.trim().to_owned()
}

pub fn alive(pid: i32) -> bool {
    let all = eventually("the system lists the programs", process::list);
    all.iter().any(|one| one.pid == pid)
}

/// Tries again and again until there is an answer.
pub fn eventually<T>(what: &str, look: impl FnMut() -> Option<T>) -> T {
    eventually_within(PATIENCE, what, look)
}

pub fn eventually_within<T>(
    patience: Duration,
    what: &str,
    mut look: impl FnMut() -> Option<T>,
) -> T {
    let end = Instant::now() + patience;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "this did not happen: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn git(folder: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "git {args:?}: {error}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn make_project(folder: &Path) {
    git(folder, &["init", "--quiet", "--initial-branch", "main"]);
    git(folder, &["config", "user.name", "Test"]);
    git(folder, &["config", "user.email", "test@example.com"]);
    std::fs::write(folder.join("AGENTS.md"), "Always be kind.\n").unwrap();
    std::fs::write(folder.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(folder.join(".env"), "KEY=1\n").unwrap();
    git(folder, &["add", "."]);
    git(folder, &["commit", "--quiet", "--message", "first"]);
}
