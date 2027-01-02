//! The whole way of a user, from the first project to deleting a session.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::{fs::DirBuilderExt, net::UnixListener},
    process::Stdio,
};

use crate::machine::{Machine, eventually};

#[test]
fn project_change_prints_its_settings_and_can_clear_them() {
    let machine = Machine::running();
    let changed = machine
        .essorun(&[
            "project",
            "change",
            "my-app",
            "--copy",
            ".env",
            "--copy",
            ".cache/stamp",
            "--setup",
            "make setup",
            "--check",
            "make check",
        ])
        .good();
    for text in [
        "my-app",
        "main",
        ".env",
        ".cache/stamp",
        "make setup",
        "make check",
    ] {
        assert!(changed.contains(text), "{changed}");
    }

    let reply = machine.json(&["project", "change", "my-app", "--copy", ".other"]);
    assert_eq!(reply["project"]["copy"], serde_json::json!([".other"]));
    assert_eq!(reply["project"]["setup"], "make setup");
    let cleared = machine.json(&[
        "project",
        "change",
        "my-app",
        "--no-copy",
        "--no-setup",
        "--no-check",
        "--no-main-branch",
    ]);
    assert_eq!(cleared["project"]["copy"], serde_json::json!([]));
    assert!(cleared["project"]["setup"].is_null());
    assert!(cleared["project"]["check"].is_null());
    assert_eq!(cleared["project"]["main_branch"], "main");
    assert!(
        machine
            .essorun(&[
                "project",
                "change",
                "my-app",
                "--setup",
                "true",
                "--no-setup",
            ])
            .bad()
            .contains("cannot be used with")
    );

    // The tool can refuse an empty change before it connects.
    let offline = Machine::new();
    let error = offline.essorun(&["project", "change", "my-app"]).bad();
    assert!(
        error.contains("Name at least one project setting to change."),
        "{error}"
    );
}

#[test]
fn project_change_shows_the_usual_error_from_an_older_daemon() {
    let machine = Machine::new();
    let private = machine.folder().join("private");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&private)
        .unwrap();
    let listener = UnixListener::bind(private.join("daemon.sock")).unwrap();
    let child = machine
        .command(&["project", "change", "my-app", "--no-setup"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut socket = eventually("the tool connects", || listener.accept().ok()).0;
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut request = String::new();
    BufReader::new(&socket).read_line(&mut request).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&request).unwrap(),
        serde_json::json!({
            "change-project": { "project": "my-app", "setup": null }
        })
    );
    socket
        .write_all(
            b"{\"problem\":{\"other\":{\"text\":\"Essorun does not understand this request\"}}}\n",
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("Essorun does not understand this request"),
        "{error}"
    );
}

#[test]
fn the_whole_way() {
    let mut machine = Machine::new();
    machine.start();
    let added = machine.essorun(&["project", "add", "my-app"]).good();
    assert!(added.contains("my-app"), "{added}");
    let list = machine.essorun(&["project", "list"]).good();
    assert!(list.contains("my-app") && list.contains("main"), "{list}");

    let start = ["start", "--project", "my-app", "--agent", "codex"];
    let message = "remember papaya\nask push the branch\nsay done";
    let started = machine.essorun(&[&start[..], &[message]].concat()).good();
    let session = started
        .split("essorun open ")
        .nth(1)
        .expect("it says how to go on");
    let session = session.split_whitespace().next().unwrap();

    // It ends when the agent waits for us.
    let open = machine.settled(session);
    assert!(open.contains("> remember papaya"), "{open}");
    assert!(open.contains("I will remember it"), "{open}");
    assert!(open.contains("push the branch"), "{open}");
    assert!(
        open.contains("1  Allow") && open.contains("2  Refuse"),
        "{open}"
    );
    let list = machine.essorun(&["list"]).good();
    assert!(
        list.contains("needs you") && list.contains(session),
        "{list}"
    );

    let question = open.split("? Question ").nth(1).unwrap();
    let question = question.split('.').next().unwrap();
    machine.essorun(&["answer", session, question, "1"]).good();
    let open = machine.settled(session);
    assert!(open.contains("allowed") && open.contains("done"), "{open}");

    // Close everything, come back and continue.
    machine.stop();
    machine.start();
    machine.essorun(&["say", session, "recall"]).good();
    let open = machine.settled(session);
    assert!(open.contains("papaya\n"), "{open}");
    assert!(open.contains("[ready]"), "{open}");

    machine.essorun(&["archive", session]).good();
    let list = machine.essorun(&["list"]).good();
    assert!(!list.contains(session), "{list}");
    let list = machine.essorun(&["list", "--archived"]).good();
    assert!(list.contains(session), "{list}");
    machine.essorun(&["unarchive", session]).good();
    assert!(machine.essorun(&["list"]).good().contains(session));

    let deleted = machine.essorun(&["delete", session]).good();
    assert!(deleted.contains("deleted"), "{deleted}");
    assert!(!machine.essorun(&["list"]).good().contains(session));
    machine.essorun(&["project", "remove", "my-app"]).good();
    assert_eq!(machine.messages().len(), 2);
}

/// "Try it" of step 2: start a session, close the terminal, come back and
/// continue.
#[test]
fn closing_the_terminal_does_not_stop_the_work() {
    let machine = Machine::running();
    let session = machine.session("say first\nwait 1500\nsay second");
    let mut open = machine
        .command(&["open", &session])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    open.kill().unwrap();
    open.wait().unwrap();
    let all = machine.settled(&session);
    assert!(all.contains("first") && all.contains("second"), "{all}");
}

#[test]
fn messages_and_answers_can_be_typed() {
    let machine = Machine::running();
    let session = machine.session("remember papaya");
    machine.settled(&session);
    let typed = "\nask delete it\n";
    let open = machine.typing(&["open", &session], typed).good();
    assert!(open.contains("The agent asks: delete it"), "{open}");
    // Text is not an answer, so nothing is sent by mistake.
    let open = machine.typing(&["open", &session], "say no\n").good();
    assert!(open.contains("number"), "{open}");
    let open = machine.typing(&["open", &session], "2\n").good();
    assert!(open.contains("refused"), "{open}");
    let open = machine.typing(&["open", &session], "recall\n").good();
    assert!(open.contains("papaya"), "{open}");
    assert_eq!(machine.messages().len(), 3);

    let all = ["start", "--project", "my-app", "--agent", "codex", "--open"];
    let open = machine
        .essorun(&[&all[..], &["say at once"]].concat())
        .good();
    assert!(open.contains("at once\n"), "{open}");
}

#[test]
fn a_session_is_found_by_its_first_letters() {
    let machine = Machine::running();
    let one = machine.session("say one");
    let two = machine.session("say two");
    let same = one.chars().zip(two.chars());
    let same = same.take_while(|(a, b)| a == b).count();
    let open = machine.settled(&one[..=same]);
    assert!(open.contains("one\n"), "{open}");
    let error = machine.essorun(&["open", "zzzzzz"]).bad();
    assert!(error.contains("no session"), "{error}");
    let error = machine.essorun(&["open", ""]).bad();
    assert!(error.contains("2 sessions"), "{error}");
    // Also an archived one.
    machine.essorun(&["archive", &one]).good();
    machine.essorun(&["open", &one[..=same]]).good();
}

/// The user finds the work of the agent.
#[test]
fn the_folder_of_a_session_is_shown() {
    let machine = Machine::running();
    let session = machine.session("write new.txt hello");
    machine.settled(&session);
    // The top shows the state at the moment of opening.
    let open = machine.settled(&session);
    let folder = machine.essorun(&["where", &session[..6]]).good();
    let folder = folder.strip_suffix('\n').unwrap();
    assert!(folder.contains("a home") && !folder.contains('\n'));
    for line in [
        "Project:   my-app",
        "Agent:     codex",
        "Mode:      Ask for approval",
        "State:     ready",
        &format!("Branch:    essorun/session/{session}"),
        &format!("Workspace: {folder}"),
    ] {
        assert!(open.lines().any(|one| one == line), "{line}: {open}");
    }
    let top = open.find("Workspace:").unwrap();
    assert!(
        top < open.find("> write new.txt").unwrap(),
        "it is at the top"
    );

    // As the help says it. The path has a space.
    let shell = std::process::Command::new("/bin/sh")
        .args(["-c", "cd \"$(\"$0\" where \"$1\")\" && cat new.txt"])
        .args([env!("CARGO_BIN_EXE_essorun"), &session[..6]])
        .env_remove("ESSORUN_FOLDER")
        .env("HOME", machine.home())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(shell.stdout).unwrap(), "hello\n");

    let reply = machine.json(&["where", &session]);
    assert_eq!(reply["session"]["workspace"], folder);
    std::fs::remove_dir_all(folder).unwrap();
    let error = machine.essorun(&["where", &session]).bad();
    assert!(error.contains("is not there"), "{error}");
}

#[test]
fn work_that_is_not_merged_is_only_deleted_on_purpose() {
    let machine = Machine::running();
    let session = machine.session("write new.txt hello");
    machine.settled(&session);
    let error = machine.essorun(&["delete", &session]).bad();
    assert!(error.contains("1 changed file"), "{error}");
    assert!(error.contains("--anyway"), "{error}");
    let folder = machine.essorun(&["where", &session]).good();
    assert!(error.contains(folder.trim()), "{error}");
    assert!(machine.essorun(&["list"]).good().contains(&session[..6]));
    machine.essorun(&["delete", &session, "--anyway"]).good();
}

#[test]
fn work_can_be_cancelled() {
    let machine = Machine::running();
    let session = machine.session("say begin\nwait 60000");
    eventually("it works", || {
        let list = machine.essorun(&["list"]).good();
        list.contains("working").then_some(())
    });
    machine.essorun(&["cancel", &session]).good();
    let open = machine.settled(&session);
    assert!(open.contains("You stopped"), "{open}");
}

#[test]
fn cancel_reports_the_queue_that_still_waits_after_a_stop() {
    let machine = Machine::running();
    let session = machine.session("say begin\nwait 60000");
    eventually("it works", || {
        let list = machine.essorun(&["list"]).good();
        list.contains("working").then_some(())
    });
    machine
        .essorun(&["say", &session, "--queue", "say keep me"])
        .good();
    let stopped = machine.essorun(&["cancel", &session]).good();
    let mut lines = stopped.lines();
    assert_eq!(lines.next(), Some("The agent is told to stop."));
    assert!(lines.next().unwrap().starts_with("The queue still waits."));
    assert!(machine.settled(&session).contains("You stopped"));

    let kept = machine.essorun(&["cancel", &session]).good();
    assert!(kept.contains("The queue still waits"), "{kept}");
    assert!(
        kept.contains(&format!("essorun continue {}", &session[..6])),
        "{kept}"
    );
    assert!(!kept.contains("dropped"), "{kept}");
    assert!(!kept.contains("The agent is told to stop."), "{kept}");

    std::thread::sleep(std::time::Duration::from_secs(2));
    let dropped = machine.essorun(&["cancel", &session]).good();
    assert!(dropped.contains("it is dropped"), "{dropped}");
    assert_eq!(
        machine.json(&["queue", &session])["queue"]["messages"],
        serde_json::json!([])
    );
}

/// The agent is signed out, so the message waits. The user signs in and sends it
/// with one command, or drops it.
#[test]
fn what_still_waits_is_sent_or_dropped() {
    let mut machine = Machine::new();
    let signed_in = machine.home().join("signed-in");
    machine.start_behind(Some(&format!(
        r#"if [ -e '{}' ]; then exec "$@"; else exec "$@" --signed-out; fi"#,
        signed_in.display()
    )));
    machine.essorun(&["project", "add", "my-app"]).good();
    let (one, two) = (machine.session("say one"), machine.session("say two"));
    let open = machine.settled(&one);
    assert!(open.contains("\"say one\" was not sent"), "{open}");
    machine.settled(&two);
    std::fs::write(signed_in, "").unwrap();
    machine.essorun(&["continue", &one]).good();
    assert!(machine.settled(&one).contains("one\n"));
    let error = machine.essorun(&["continue", &one]).bad();
    assert!(error.contains("No message waits"), "{error}");

    let said = machine.essorun(&["cancel", &two]).good();
    assert!(said.contains("dropped"), "{said}");
    let open = machine.typing(&["open", &two], "/continue\n").good();
    assert!(open.contains("No message waits"), "{open}");
    assert_eq!(machine.messages(), ["say one"]);
}

/// The daemon saves the message and dies before it answers.
#[test]
fn a_message_that_was_cut_off_may_have_arrived() {
    let machine = Machine::new();
    let private = machine.folder().join("private");
    std::fs::create_dir_all(&private).unwrap();
    let socket = private.join("daemon.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let id = "0123456789abcdef";
    let session = serde_json::json!({
        "id": id, "project": "my-app", "agent": "codex", "title": "t",
        "state": "ready", "archived": false, "created": 0, "changed": 0,
        "branch": "b", "workspace": "/w", "newest": 1, "settings": {},
    });
    let daemon = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut stream = BufReader::new(stream);
            stream.read_line(&mut line).unwrap();
            if line.contains("\"say\"") {
                // Saved. Then it dies, and does not come back.
                std::fs::remove_file(&socket).unwrap();
                return line;
            }
            let sessions = if line.contains("true") {
                vec![]
            } else {
                vec![session.clone()]
            };
            let all = serde_json::json!({ "sessions": sessions });
            writeln!(stream.get_mut(), "{all}").unwrap();
        }
        unreachable!()
    });
    let error = machine.essorun(&["say", id, "pay the bill"]).bad();
    let line = daemon.join().unwrap();
    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
    let sent = request["say"]["id"].as_str().unwrap();
    assert!(error.contains("may have arrived"), "{error}");
    assert!(error.contains("before you try it again"), "{error}");
    let repeat = format!("essorun say 012345 --repeat {sent} ");
    assert!(error.contains(&repeat), "{error}");
}

/// The same id does its work once, and another text with it is refused.
#[test]
fn a_repeated_message_arrives_once() {
    let machine = Machine::running();
    let start = ["start", "--project", "my-app", "--agent", "codex", "--open"];
    let repeat = ["--repeat", "0123456789abcdef"];
    for _ in 0..2 {
        let open = machine
            .essorun(&[&start[..], &repeat, &["say one"]].concat())
            .good();
        assert!(open.contains("one\n"), "{open}");
    }
    let say = |id: &str, text: &str| machine.essorun(&["say", "012345", "--repeat", id, text]);
    say("fedcba9876543210", "say two").good();
    machine.settled("012345");
    say("fedcba9876543210", "say two").good();
    let error = say("fedcba9876543210", "say three").bad();
    assert!(error.contains("id"), "{error}");
    assert!(!say("nonsense", "x").worked);
    assert_eq!(machine.messages(), ["say one", "say two"]);
}

#[test]
fn agents_and_status_are_shown() {
    let machine = Machine::running();
    let agents = machine.essorun(&["agents"]).good();
    for name in [
        "Codex",
        "Claude Code",
        "OpenCode",
        "Antigravity CLI",
        "Gemini CLI",
    ] {
        assert!(agents.contains(name), "{name} is missing from {agents}");
    }
    assert!(
        agents.contains("large") && agents.contains("model"),
        "{agents}"
    );
    let status = machine.essorun(&["status"]).good();
    assert!(status.contains("running"), "{status}");
    assert!(status.contains("at work: 0"), "{status}");
    let status = machine.json(&["status"]);
    assert_eq!(status["status"]["sessions_working"], 0);
}

#[test]
fn a_choice_can_be_made_at_the_start() {
    let machine = Machine::running();
    let start = ["start", "--project", "my-app", "--agent", "codex", "--open"];
    let with = |set: &str| machine.essorun(&[&start[..], &["--set", set, "say hi"]].concat());
    assert!(with("model=large").good().contains("[ready]"));
    assert!(with("model=huge").good().contains("[failed]"));
    let error = with("model").bad();
    assert!(error.contains("model=..."), "{error}");
}

#[test]
fn mistakes_have_clear_texts() {
    let mut machine = Machine::new();
    let error = machine.essorun(&["list"]).bad();
    assert!(error.contains("not running"), "{error}");
    assert!(error.contains("essorun daemon"), "{error}");
    machine.start();
    let error = machine.essorun(&["project", "add", "fake"]).bad();
    assert!(error.contains("git init"), "{error}");
    let error = machine.essorun(&["project", "add", "nothing"]).bad();
    assert!(error.contains("nothing"), "{error}");
    let start = ["start", "--project", "x", "--agent", "codex", "hi"];
    let error = machine.essorun(&start).bad();
    assert!(error.contains("\"x\""), "{error}");
    let list = machine.essorun(&["list"]).good();
    assert!(list.contains("no sessions"), "{list}");
}

#[test]
fn rename_and_start_without_a_new_worktree() {
    let machine = Machine::running();
    let started = machine
        .essorun(&[
            "start",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--no-new-worktree",
            "say hello",
        ])
        .good();
    let session = started
        .split("essorun open ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    assert!(machine.settled(session).contains("your own changes"));
    machine.essorun(&["archive", session]).good();
    machine.essorun(&["rename", session, "A new name"]).good();
    assert!(
        machine
            .essorun(&["list", "--archived"])
            .good()
            .contains("A new name")
    );
}

#[test]
fn files_on_start_and_say_are_checked_before_upload_and_can_be_repeated() {
    let machine = Machine::running();
    let file = machine.home().join("first.txt");
    let second = machine.home().join("second.txt");
    std::fs::write(&file, "hello").unwrap();
    std::fs::write(&second, "bye").unwrap();
    let file = file.to_str().unwrap();
    let second = second.to_str().unwrap();
    let start = [
        "start",
        "--project",
        "my-app",
        "--agent",
        "codex",
        "--file",
        file,
        "--file",
    ];
    let failed = machine
        .essorun(&[&start[..], &["missing.txt", "say hello"]].concat())
        .bad();
    assert!(failed.contains("could not be read"), "{failed}");
    assert_eq!(
        std::fs::read_dir(machine.folder().join("attachments"))
            .unwrap()
            .count(),
        0
    );
    let started = machine.json(&[&start[..], &[second, "say hello"]].concat());
    let session = started["session"]["id"].as_str().unwrap();
    let open = machine.settled(session);
    assert!(
        open.contains("first.txt") && open.contains("second.txt"),
        "{open}"
    );
    let say = [
        "say",
        session,
        "--file",
        file,
        "--repeat",
        "0123456789abcdef",
        "say again",
    ];
    machine.essorun(&say).good();
    machine.settled(session);
    machine.essorun(&say).good();
    assert_eq!(machine.messages(), ["say hello", "say again"]);
}

#[test]
fn a_busy_session_is_checked_before_files_are_uploaded() {
    let machine = Machine::running();
    let session = machine.session("ask continue");
    assert!(machine.settled(&session).contains("needs you"));
    let file = machine.home().join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let error = machine
        .essorun(&["say", &session, "hello", "--file", file.to_str().unwrap()])
        .bad();
    assert!(
        error.contains("busy") || error.contains("working"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_dir(machine.folder().join("attachments"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn the_queue_can_be_seen_and_edited_from_the_command_line() {
    let machine = Machine::running();
    let session = machine.session("ask keep working");
    machine.settled(&session);
    let busy = machine.essorun(&["say", &session, "say hello"]).bad();
    assert!(
        busy.contains("essorun say") && busy.contains("--queue"),
        "{busy}"
    );
    let file = machine.home().join("notes.txt");
    std::fs::write(&file, "notes").unwrap();
    let saved = machine
        .essorun(&[
            "say",
            &session,
            "--queue",
            "say edit me",
            "--file",
            file.to_str().unwrap(),
        ])
        .good();
    assert!(
        saved.contains("Saved. It goes to the agent when the work is done."),
        "{saved}"
    );
    let listed = machine.json(&["queue", &session]);
    let row = &listed["queue"]["messages"][0];
    let id = row["id"].as_str().unwrap();
    assert_eq!(row["text"], "say edit me");
    assert_eq!(row["files"][0]["info"]["name"], "notes.txt");
    let taken = machine
        .essorun(&["queue", &session, "--take-back", &id[..6]])
        .good();
    for word in ["say edit me", "notes.txt", "out of the queue", "--file"] {
        assert!(taken.contains(word), "{taken}");
    }
    assert_eq!(
        machine.json(&["queue", &session])["queue"]["messages"],
        serde_json::json!([])
    );
}
