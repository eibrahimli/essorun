//! The private folder, the line to the daemon, its log, and what is left
//! running.

use std::{os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

use essorun_agent::process;
use essorun_core::{
    api::{Problem, Reply, Request, RunState, SessionState},
    id::Id,
};
use essorun_store::daemon::{DaemonStore, Program};
use serde_json::json;

use crate::{
    jobs::{Jobs, job, pull_request, reason},
    machine::{Machine, alive, boot, eventually, git},
};

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A program that has nothing to do with Essorun. It ends with the test, also
/// when the test fails.
struct Other(std::process::Child);

impl Other {
    fn start(command: &mut Command) -> Self {
        use std::os::unix::process::CommandExt;
        Self(command.process_group(0).spawn().unwrap())
    }

    fn pid(&self) -> i32 {
        self.0.id() as i32
    }

    fn runs(&self) -> bool {
        alive(self.pid())
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let group = nix::unistd::Pid::from_raw(self.pid());
        let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        let _ = self.0.wait();
    }
}

/// Starts a daemon that must refuse to run, and returns what it says.
fn refused(mut command: Command) -> String {
    let output = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success(), "it started");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn only_the_user_can_open_anything() {
    let machine = Machine::running();
    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
    let base = machine.folder();
    let mut files = 0;
    let mut open = vec![base.join("private")];
    while let Some(folder) = open.pop() {
        assert_eq!(mode(&folder), 0o700, "{}", folder.display());
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let data = std::fs::symlink_metadata(&path).unwrap();
            if data.is_dir() {
                open.push(path);
            } else if !data.is_symlink() {
                assert_eq!(mode(&path), 0o600, "{}", path.display());
                files += 1;
            }
        }
    }
    // The database with its two extra files, the socket and the lock.
    assert!(files >= 5, "{files}");
    for name in ["", "workspaces", "temp"] {
        assert_eq!(mode(&base.join(name)), 0o700, "{name}");
    }
    assert_eq!(mode(&base.join("temp").join(id.as_str())), 0o700);
}

/// It holds the text of the sessions, and later keys.
#[cfg(target_os = "linux")]
#[test]
fn the_memory_of_the_daemon_is_closed() {
    let machine = Machine::running();
    let read = |what: &str| std::fs::read_to_string(format!("/proc/{}/{what}", machine.pid()));
    let limits = read("limits").unwrap();
    let core = limits
        .lines()
        .find(|line| line.starts_with("Max core file size"));
    let words: Vec<&str> = core.unwrap().split_whitespace().collect();
    assert_eq!(words[4..6], ["0", "0"], "{core:?}");
    if nix::unistd::getuid().is_root() {
        eprintln!("not tested here: this is the administrator, who may read everything");
        return;
    }
    // The system asks the same question for the environment and for the memory.
    let error = read("environ").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    // Its agents work as before.
    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
}

#[test]
fn a_second_daemon_is_refused_and_does_no_harm() {
    let machine = Machine::running();
    let said = refused(machine.command());
    assert!(said.contains("already running"), "{said}");
    let id = machine.start_session("say still here");
    machine.wait_for(&id, SessionState::Ready);
}

#[test]
fn an_open_folder_is_refused() {
    let machine = Machine::new();
    let private = machine.folder().join("private");
    std::fs::create_dir(&private).unwrap();
    for bad in [0o755, 0o710, 0o701] {
        set_mode(&private, bad);
        let said = refused(machine.command());
        assert!(said.contains("chmod 700"), "{bad:o}: {said}");
    }
    set_mode(&private, 0o700);
    set_mode(&machine.folder(), 0o770);
    assert!(refused(machine.command()).contains("chmod 700"));
    set_mode(&machine.folder(), 0o700);
    // A link could lead to a folder of somebody else.
    std::fs::remove_dir(&private).unwrap();
    std::os::unix::fs::symlink(machine.fake(), &private).unwrap();
    assert!(refused(machine.command()).contains("not a folder"));
}

#[test]
fn a_folder_of_somebody_else_is_refused() {
    let machine = Machine::new();
    if nix::unistd::getuid().is_root() {
        eprintln!("not tested here: this is the administrator, who owns everything");
        return;
    }
    let mut command = machine.command();
    command.env("ESSORUN_FOLDER", "/usr");
    let said = refused(command);
    assert!(said.contains("belongs to somebody else"), "{said}");
}

#[test]
fn nonsense_on_the_line_does_not_hurt() {
    let machine = Machine::running();
    let mut device = machine.device();
    for line in [
        "",
        "{",
        "[]",
        "\"nothing\"",
        "{\"read\":{\"session\":\"../..\"}}",
    ] {
        device.send(format!("{line}\n").as_bytes());
        let reply = device.next().unwrap();
        assert!(matches!(reply, Reply::Problem(_)), "{line}: {reply:?}");
    }
    device.send(&[0xff, 0xfe, 0x00, b'\n']);
    assert!(matches!(device.next(), Some(Reply::Problem(_))));
    // The same line still works.
    assert!(matches!(device.ask(&Request::Status), Reply::Status(_)));
    // A device that hangs up in the middle of a line.
    let mut half = machine.device();
    half.send(b"{\"read\":");
    drop(half);

    // More than 16 MB without an end.
    let mut endless = machine.device();
    let part = vec![b'x'; 1024 * 1024];
    let mut stream_open = true;
    for _ in 0..17 {
        // The daemon may hang up before we are done.
        stream_open = stream_open && endless.try_send(&part);
    }
    assert!(
        matches!(endless.next(), None | Some(Reply::Problem(_))),
        "it was accepted"
    );
    assert_eq!(endless.next(), None, "the line has ended");
    assert!(matches!(machine.ask(Request::Status), Reply::Status(_)));
}

/// As when the user presses Enter and closes the terminal. The daemon may see
/// the device only when it is already gone.
#[test]
fn a_request_counts_also_when_the_device_hangs_up_at_once() {
    let machine = Machine::running();
    let sent: Vec<_> = (0..20)
        .map(|number| {
            let mut settings = machine.project_settings();
            settings.name = format!("project-{number}");
            let line = serde_json::to_string(&Request::AddProject(settings)).unwrap() + "\n";
            machine.device().send(line.as_bytes());
        })
        .collect();
    eventually("all requests are carried out", || {
        let Reply::Projects(projects) = machine.ask(Request::Projects) else {
            panic!("no list")
        };
        (projects.len() == sent.len() + 1).then_some(())
    });
    assert!(!machine.log().contains("refused"), "{}", machine.log());
}

#[test]
fn a_very_long_message_is_refused_with_a_reason() {
    let machine = Machine::running();
    let new = machine.new_session(&"x".repeat(2 * 1024 * 1024));
    let Reply::Problem(Problem::Other { text, .. }) = machine.ask(Request::Start(new)) else {
        panic!("it was accepted")
    };
    assert!(text.contains("too long"), "{text}");
}

#[test]
fn the_log_holds_nothing_from_a_session() {
    let secret = "very-private-word";
    let mut machine = Machine::running();
    let mut settings = machine.project_settings();
    settings.name = format!("{secret}-project");
    settings.setup = Some(format!("echo {secret}; exit 1"));
    machine.ask(Request::AddProject(settings));
    let mut fails = machine.new_session(&format!("say {secret}"));
    fails.project = format!("{secret}-project");
    let failed = fails.id.clone();
    machine.ask(Request::Start(fails));
    machine.wait_for(&failed, SessionState::Failed);

    let id = machine.start_session(&format!("say {secret}\nfail {secret}"));
    machine.wait_for(&id, SessionState::Failed);
    machine.say(&id, &format!("run echo {secret} >&2; exit 3\nask {secret}"));
    let question = machine.wait_for_question(&id);
    machine.answer(&id, question, secret);
    let mut device = machine.device();
    device.send(format!("{{\"{secret}\n").as_bytes());
    device.next();
    machine.kill();
    machine.start();
    machine.say(&id, &format!("say {secret}\ncrash"));
    machine.wait_for(&id, SessionState::Interrupted);
    let session = id.clone();
    machine.ask(Request::Delete {
        session,
        anyway: true,
    });
    machine.stop();
    let log = machine.log();
    assert!(!log.is_empty(), "it says at least that it started");
    assert!(!log.contains(secret), "{log}");
}

#[cfg(target_os = "linux")]
#[test]
fn nothing_is_left_running_after_a_normal_stop() {
    let mut machine = Machine::running();
    let works = machine.start_session("leave 300\nwait 60000");
    let idle = machine.start_session("leave 300");
    machine.wait_for_word(&works, "text: ");
    machine.wait_for(&idle, SessionState::Ready);
    assert_eq!(machine.programs().len(), 4);
    let (ended, took) = machine.stop();
    assert!(ended.success());
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(machine.programs().is_empty());
}

/// The new daemon ends what the old one left, and nothing else. On the Mac, the
/// test cannot find these programs.
#[cfg(target_os = "linux")]
#[test]
fn nothing_is_left_running_after_a_kill() {
    let mut machine = Machine::running();
    let id = machine.start_session("leave 300\nrun setsid sleep 300 & echo\nwait 60000");
    machine.wait_for_word(&id, "text: ");
    eventually("both programs run", || {
        (machine.programs().len() >= 3).then_some(())
    });
    // It has the same name, but it is not ours.
    let other = Other::start(Command::new("/bin/sleep").arg("300"));
    machine.kill();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!machine.programs().is_empty(), "the test proves something");
    machine.start();
    let left = machine.programs();
    assert!(left.is_empty(), "{left:?}");
    assert!(other.runs(), "a program of somebody else was ended");
}

/// The daemon dies in the moment in which a sandbox starts. Then its own rule to
/// end with the daemon does not count yet, and it can wait for ever. Here,
/// bubblewrap is a script that waits in exactly this moment.
#[cfg(target_os = "linux")]
#[test]
fn a_sandbox_that_was_just_starting_is_ended() {
    let works = Command::new("bwrap")
        .args([
            "--ro-bind",
            "/",
            "/",
            "--unshare-user",
            "--unshare-pid",
            "true",
        ])
        .status();
    if !works.is_ok_and(|status| status.success()) {
        eprintln!("NOT TESTED HERE: bubblewrap does not work on this machine");
        return;
    }
    let mut machine = Machine::with_real_workspaces(true);
    // Only the last way to find it is tested here, not the saved number.
    machine.settings["limits"] = json!({ "look": 600_000 });
    let (bin, wait) = (machine.programs_first(), machine.home().join("wait"));
    std::fs::create_dir(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" != --version ] && [ -e '{0}' ]; then echo $$ > '{0}.pid'; while :; do sleep 1; done; fi\n\
         PATH=${{PATH#*:}}\nexec bwrap \"$@\"\n",
        wait.display()
    );
    std::fs::write(bin.join("bwrap"), script).unwrap();
    set_mode(&bin.join("bwrap"), 0o700);
    machine.start();
    machine.add_project();
    std::fs::write(&wait, "").unwrap();
    let id = machine.start_session("say hello");
    let pid = eventually("a sandbox waits", || {
        let text = std::fs::read_to_string(wait.with_extension("pid")).ok()?;
        text.trim().parse::<i32>().ok()
    });
    // It works on the same workspace, but it could be an editor of the user.
    let workspace = machine.info(&id).workspace;
    let other = Other::start(
        Command::new("/bin/sh")
            .args(["-c", "sleep 300; true"])
            .arg(&workspace),
    );

    machine.kill();
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(pid), "the test proves something");
    std::fs::remove_file(&wait).unwrap();
    machine.start();
    assert!(!alive(pid), "the sandbox still waits");
    assert!(other.runs(), "a program of the user was ended");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);
}

/// An agent works and has left a program behind, whose number is saved.
fn with_a_saved_program() -> (Machine, Id, i32) {
    let machine = Machine::with_limits(json!({ "look": 50 }));
    let id = machine.start_session("leave 300\nwait 60000");
    let left = eventually("the program runs", || {
        let story = machine.story(&id);
        story
            .iter()
            .find_map(|line| line.strip_prefix("text: ")?.parse().ok())
    });
    machine.wait_until_saved(left);
    (machine, id, left)
}

fn warns(machine: &Machine, text: &str) -> bool {
    let Reply::Status(status) = machine.ask(Request::Status) else {
        panic!("no status")
    };
    status.warnings.iter().any(|one| one.contains(text))
}

/// With an answer again, the next daemon ends the program and forgets it.
fn assert_the_next_start_ends_it(mut machine: Machine, left: i32) {
    machine.kill();
    std::fs::remove_file(machine.silent_ps()).unwrap();
    machine.start();
    assert!(!alive(left) && !machine.is_saved(left));
}

/// Without a list of the programs, nobody knows that they have ended.
#[test]
fn an_agent_that_ends_without_a_list_keeps_its_saved_programs() {
    let (machine, session, left) = with_a_saved_program();
    std::fs::write(machine.silent_ps(), "").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(machine.is_saved(left), "a look without an answer forgot it");
    let cancel = Request::Cancel {
        session: session.clone(),
    };
    assert_eq!(machine.ask(cancel), Reply::Done);
    machine.wait_for(&session, SessionState::Ready);
    assert!(machine.is_saved(left), "the end of the turn forgot it");
    assert_eq!(machine.ask(Request::Archive { session }), Reply::Done);
    assert!(machine.is_saved(left), "the end of the agent forgot it");
    assert!(warns(&machine, "programs of an agent have ended"));
    assert_the_next_start_ends_it(machine, left);
}

#[test]
fn a_new_daemon_without_a_list_keeps_the_saved_programs() {
    let (mut machine, _, left) = with_a_saved_program();
    machine.kill();
    std::fs::write(machine.silent_ps(), "").unwrap();
    machine.start();
    assert!(alive(left), "the test proves something");
    assert!(machine.is_saved(left), "the new daemon forgot it");
    assert!(warns(&machine, "from before the last start may still run"));
    assert_the_next_start_ends_it(machine, left);
}

/// A number that belongs to another program now must be left alone.
#[test]
fn a_number_that_was_used_again_is_left_alone() {
    let mut machine = Machine::running();
    let other = Other::start(Command::new("/bin/sleep").arg("300"));
    let now = process::list()
        .unwrap()
        .into_iter()
        .find(|one| one.pid == other.pid());
    let started = now.unwrap().started;
    machine.kill();
    let file = machine.folder().join("private/daemon.db");
    let mut store = DaemonStore::open(&file).unwrap();
    // After a start of the machine, all start times begin again, so even both
    // numbers together can belong to another program.
    for (boot, started) in [(boot(), started ^ 1), ("an-earlier-start".into(), started)] {
        let pid = other.pid();
        let old = Program { pid, started };
        store.set_programs(&Id::random(), &boot, &[old]).unwrap();
    }
    drop(store);
    machine.start();
    assert!(other.runs(), "it was ended");
}

#[test]
fn a_stop_does_not_wait_for_an_agent_that_hangs() {
    let mut machine = Machine::with_limits(json!({}));
    let id = machine.start_session("run trap '' TERM; while true; do sleep 1; done");
    machine.wait_for_word(&id, "trap");
    let (ended, took) = machine.stop();
    assert!(ended.success());
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert!(machine.programs().is_empty());
}

#[cfg(target_os = "linux")]
/// Files of the daemon stay with the daemon.
#[test]
fn no_open_file_of_the_daemon_is_passed_on() {
    let mut machine = Machine::with_real_workspaces(true);
    machine.start();
    let mut settings = machine.project_settings();
    settings.setup = Some(
        "ls -l /proc/self/fd > handles.txt; env > env.txt; ls /proc > proc.txt; \
         (cat /proc/1/cmdline | tr '\\0' ' ') > first.txt 2>&1; ls -la \"$HOME\" > /dev/null"
            .into(),
    );
    assert_eq!(machine.ask(Request::AddProject(settings)), Reply::Done);
    let id = machine.start_session(
        "run ls -l /proc/self/fd > agent-handles.txt; ls -l /proc/$PPID/fd > parent.txt; env > agent-env.txt",
    );
    let info = machine.wait_for(&id, SessionState::Ready);
    for name in ["handles.txt", "agent-handles.txt", "parent.txt"] {
        let text = std::fs::read_to_string(info.workspace.join(name)).unwrap();
        assert!(!text.contains("daemon."), "{name}");
    }
    for name in ["env.txt", "agent-env.txt"] {
        let text = std::fs::read_to_string(info.workspace.join(name)).unwrap();
        assert!(!text.contains("ESSORUN_TEST="), "{name}");
    }
}

/// What Essorun writes into the Git folder of the user keeps the rights that
/// the user's own Git would give.
#[test]
fn new_folders_in_the_git_folder_can_be_read_as_before() {
    let mut machine = Machine::with_real_workspaces(true);
    let remote = machine.home().join("remote.git");
    let place = machine.home().to_owned();
    git(
        &place,
        &["clone", "--quiet", "--bare", "my-app", "remote.git"],
    );
    let project = machine.project();
    git(
        &project,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&project, &["fetch", "--quiet"]);
    git(&place, &["clone", "--quiet", "remote.git", "colleague"]);
    let colleague = place.join("colleague");
    git(&colleague, &["config", "user.name", "Test"]);
    git(&colleague, &["config", "user.email", "test@example.com"]);
    std::fs::write(colleague.join("newer"), "x\n").unwrap();
    git(&colleague, &["add", "."]);
    git(&colleague, &["commit", "--quiet", "--message", "newer"]);
    git(&colleague, &["push", "--quiet", "origin", "main"]);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say hi");
    machine.wait_for(&id, SessionState::Ready);
    let mut closed = Vec::new();
    for entry in std::fs::read_dir(project.join(".git/objects"))
        .unwrap()
        .flatten()
    {
        if entry.metadata().unwrap().permissions().mode() & 0o077 == 0 {
            closed.push(entry.file_name());
        }
    }
    assert!(closed.is_empty(), "closed for others: {closed:?}");
}

/// Everything in the database, also what is only in its extra files.
fn database_has(jobs: &Jobs, word: &str) -> bool {
    let folder = jobs.machine.folder().join("private");
    let files = std::fs::read_dir(folder).unwrap().flatten();
    let files = files.filter(|file| file.file_name().to_string_lossy().starts_with("daemon.db"));
    files.into_iter().any(|file| {
        let bytes = std::fs::read(file.path()).unwrap();
        bytes
            .windows(word.len())
            .any(|part| part == word.as_bytes())
    })
}

/// Changes the remote to an address with a password. Without the rules of the user it
/// still leads to the second repository on this machine.
fn with_a_password(jobs: &Jobs) -> &'static str {
    let there = jobs.machine.home().join("remote.git");
    let real = format!(
        "url.file://me:hunter2-is-private@localhost{}.insteadOf",
        there.display()
    );
    let address = "https://github.com/ada/my-app.git";
    jobs.git(&[
        "config",
        "--remove-section",
        &format!("url.{}", there.display()),
    ]);
    jobs.git(&["config", &real, address]);
    "hunter2-is-private"
}

/// The address of the remote can hold a password.
#[test]
fn a_deleted_session_leaves_no_password_in_the_database() {
    let jobs = Jobs::new(None, json!({}));
    let secret = with_a_password(&jobs);
    let job = pull_request("write new x");
    jobs.add(&job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert!(
        database_has(&jobs, secret),
        "the test looks in the wrong place"
    );
    jobs.delete(&run.session.unwrap());
    assert!(!database_has(&jobs, secret));
}

/// "Removed for good" is also true for its message.
#[test]
fn a_removed_job_leaves_no_text_in_the_database() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("say for-my-secret-customer");
    jobs.add(&job);
    assert!(database_has(&jobs, "secret-customer"));
    let remove = Request::RemoveJob {
        job: job.id.clone(),
        delete_here: false,
        delete_pushed: false,
        anyway: false,
        agreed: vec![],
    };
    assert!(matches!(jobs.machine.ask(remove), Reply::JobRemoved(_)));
    assert!(!database_has(&jobs, "secret-customer"));
}

/// A text of `gh` or of the agent can be the reason why a run failed.
#[test]
fn deleting_a_session_removes_private_text_from_its_failed_run_reason() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write new x");
    jobs.add(&job);
    let private = "a private part of a rejected request";
    jobs.write(
        "gh-says",
        &format!("GitHub rejected this value: {private}\n"),
    );
    let session = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, RunState::Failed);
    assert!(failed.pull_request.is_none());
    jobs.delete(&session);

    let remaining = jobs.last_run(&job).unwrap();
    assert!(remaining.session.is_none(), "{remaining:?}");
    assert!(!reason(&remaining).contains(private), "{remaining:?}");
    assert!(!database_has(&jobs, private));
}

/// A long read stops SQLite from emptying the file in which the text still is. The
/// daemon does it later by itself.
#[test]
fn a_reader_does_not_keep_the_text_of_a_removed_job() {
    let jobs = Jobs::new(None, json!({}));
    let job = job("say for-my-secret-customer");
    jobs.add(&job);
    let file = jobs.machine.folder().join("private/daemon.db");
    let mut reader = rusqlite::Connection::open(file).unwrap();
    let reads = reader.transaction().unwrap();
    let read = reads.query_row("SELECT count(*) FROM jobs", [], |row| row.get(0));
    assert_eq!(read, Ok(1));
    let remove = Request::RemoveJob {
        job: job.id.clone(),
        delete_here: false,
        delete_pushed: false,
        anyway: false,
        agreed: vec![],
    };
    assert!(matches!(jobs.machine.ask(remove), Reply::JobRemoved(_)));
    assert!(database_has(&jobs, "secret-customer"));
    drop(reads);
    eventually("the text is gone", || {
        (!database_has(&jobs, "secret-customer")).then_some(())
    });
}
