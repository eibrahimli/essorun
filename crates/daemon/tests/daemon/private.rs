//! The private folder, the line to the daemon, its log, and what is left
//! running.

use std::{os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};

use essorun_agent::process;
use essorun_core::api::{Problem, Reply, Request, SessionState};
use serde_json::json;

use crate::machine::Machine;
#[cfg(target_os = "linux")]
use crate::machine::eventually;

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
        process::list().iter().any(|one| one.pid == self.pid())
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

#[test]
fn a_very_long_message_is_refused_with_a_reason() {
    let machine = Machine::running();
    let new = machine.new_session(&"x".repeat(2 * 1024 * 1024));
    let Reply::Problem(Problem::Other { text }) = machine.ask(Request::Start(new)) else {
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
        "#!/bin/sh\nif [ -e '{0}' ]; then echo $$ > '{0}.pid'; while :; do sleep 1; done; fi\n\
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
    // It names our private folder too, but it is not a sandbox. It could be an
    // editor of the user.
    let private = machine.folder().join("private");
    let other = Other::start(
        Command::new("/bin/sh")
            .args(["-c", "sleep 300; true"])
            .arg(&private),
    );
    let runs = |pid: i32| process::list().iter().any(|one| one.pid == pid);

    machine.kill();
    std::thread::sleep(Duration::from_millis(300));
    assert!(runs(pid), "the test proves something");
    std::fs::remove_file(&wait).unwrap();
    machine.start();
    assert!(!runs(pid), "the sandbox still waits");
    assert!(runs(other.pid()), "a program of the user was ended");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), ["say hello"]);
}

/// A number that belongs to another program now must be left alone.
#[test]
fn a_number_that_was_used_again_is_left_alone() {
    let mut machine = Machine::running();
    let other = Other::start(Command::new("/bin/sleep").arg("300"));
    machine.kill();
    let file = machine.folder().join("private/daemon.db");
    let mut store = essorun_store::daemon::DaemonStore::open(&file).unwrap();
    let old = essorun_store::daemon::Program {
        pid: other.pid(),
        started: 1,
    };
    let id = essorun_core::id::Id::random();
    store.set_programs(&id, &[old]).unwrap();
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
