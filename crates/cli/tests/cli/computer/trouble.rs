//! Restart the processes used by a remote computer, keeping their own databases.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use essorun_connection::Kind;
use essorun_core::{
    api::{Entry, Item, Reply, Request, RunInfo, RunState},
    id::Id,
};
use serde_json::{Value, json};

use crate::machine::Said;

use super::{
    Machine, Process, Relay, Terminal, admin, approve, enter_start_code, eventually, pair_machine,
    save_words, server, target,
};

const MACHINE: &[&str] = &["--machine", "Build machine"];

struct Pair {
    runner: Machine,
    computer: Machine,
    address: String,
    folder: PathBuf,
    _root: tempfile::TempDir,
}

impl Pair {
    fn new() -> (Self, Process, Relay) {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let folder = root.path().join("server");
        let (server, address) = server(&folder, None, false);
        let relay = Relay::start(&folder, target(&address));
        let computer = Machine::computer();
        let mut runner = Machine::new();
        runner.start_through(relay.address);
        runner.essorun(&["project", "add", "my-app"]).good();
        let (mut local, code) = admin(&folder, "first-start");
        let mut setup = Terminal::run(&computer, &["setup", "--server", &address]);
        enter_start_code(&mut setup, &code);
        save_words(&mut setup);
        approve(&mut setup, &mut local);
        pair_machine(&computer, &runner, &address);
        (
            Self {
                runner,
                computer,
                address,
                folder,
                _root: root,
            },
            server,
            relay,
        )
    }

    fn remote(&self, args: &[&str]) -> Value {
        self.computer.json(&[MACHINE, args].concat())
    }

    fn wait_remote<T>(
        &self,
        what: &str,
        args: &[&str],
        mut look: impl FnMut(Value) -> Option<T>,
    ) -> T {
        let args = [&["--json"], MACHINE, args].concat();
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            let out = self.computer.essorun(&args);
            if out.worked
                && let Some(found) = look(serde_json::from_str(&out.out).unwrap())
            {
                return found;
            }
            assert!(
                Instant::now() < end,
                "this did not happen: {what}\nstdout: {}\nstderr: {}",
                out.out,
                out.error
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn wait_online(&self) {
        eventually("the restarted daemon connects to the server", || {
            (self.runner.json(&["status"])["status"]["server"]["connected"] == true).then_some(())
        });
    }

    fn open_remotely(&self, id: &str) -> Said {
        self.computer
            .essorun(&[MACHINE, &["--json", "open", id, "--all"]].concat())
    }

    fn copied(&self, session: &str) {
        self.copied_through(session, 0);
    }

    fn copied_through(&self, session: &str, newest: u64) {
        self.wait_remote("the server lists the session", &["list"], |reply| {
            reply["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|info| info["id"] == session && info["newest"].as_u64().unwrap() >= newest)
                .then_some(())
        });
    }

    fn lose_answer(&self, relay: &Relay, args: &[&str], kind: &str) -> (String, Process) {
        // Run first asks the daemon to look up the job by name.
        relay
            .loss
            .store(if kind == "run-job" { 3 } else { 1 }, Ordering::SeqCst);
        let tool = Process(
            self.computer
                .command(&[MACHINE, args].concat())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        eventually("the relay dropped the command reply", || {
            (relay.loss.load(Ordering::SeqCst) == 2).then_some(())
        });
        let saved = self.remote(&["retry-saved"]);
        let [row] = saved.as_array().unwrap().as_slice() else {
            panic!("expected one saved request: {saved}");
        };
        assert_eq!(row["kind"], kind);
        (row["id"].as_str().unwrap().to_owned(), tool)
    }
}

fn history(output: &str) -> Vec<Entry> {
    output
        .lines()
        .flat_map(|line| match serde_json::from_str::<Reply>(line).unwrap() {
            Reply::History { entries, .. } => entries,
            other => panic!("expected history, got {other:?}"),
        })
        .collect()
}

fn local_history(machine: &Machine, session: &str) -> Vec<Entry> {
    history(
        &machine
            .essorun(&["--json", "open", session, "--all"])
            .good(),
    )
}

fn question(machine: &Machine, session: &str, title: &str) -> String {
    let session = Id::try_from(session.to_owned()).unwrap();
    let socket = machine.folder().join("private/daemon.sock");
    eventually(title, || {
        let mut daemon = BufReader::new(UnixStream::connect(&socket).unwrap());
        daemon
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let read = Request::Read {
            session: session.clone(),
            after: 0,
            most: 200,
        };
        writeln!(
            daemon.get_mut(),
            "{}",
            serde_json::to_string(&read).unwrap()
        )
        .unwrap();
        let mut line = String::new();
        daemon.read_line(&mut line).unwrap();
        let Reply::History { entries, .. } = serde_json::from_str(&line).unwrap() else {
            return None;
        };
        entries.into_iter().find_map(|entry| match entry.item {
            Item::Question { step, .. } if step.title.as_deref() == Some(title) => {
                Some(entry.number)
            }
            _ => None,
        })
    })
    .to_string()
}

fn answer(machine: &Machine, session: &str, title: &str) {
    let question = question(machine, session, title);
    machine.essorun(&["answer", session, &question, "1"]).good();
}

fn answer_before_crash(machine: &Machine, session: &str, title: &str) -> Process {
    let question = question(machine, session, title);
    // The test point may be reached before the local CLI gets its reply.
    Process(
        machine
            .command(&["answer", session, &question, "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn runs(reply: Value) -> Vec<RunInfo> {
    let Reply::Runs(runs) = serde_json::from_value(reply).unwrap() else {
        panic!("expected runs");
    };
    runs
}

fn schedule(pair: &Pair, name: &str, task: &str) {
    assert_eq!(
        pair.remote(&[
            "schedule",
            "--project",
            "my-app",
            "--agent",
            "codex",
            "--name",
            name,
            "--every",
            "24h",
            task,
        ])["job"]["job"]["name"],
        name
    );
}

fn git(machine: &Machine, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(machine.home().join("my-app"))
        .env("HOME", machine.home())
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn finished_run(pair: &Pair, job: &str, id: &str, contents: &str) -> RunInfo {
    let observed = pair.wait_remote(
        "the computer can see a finished run",
        &["runs", job],
        |reply| {
            let all = runs(reply);
            let [run] = all.as_slice() else {
                panic!("expected one run: {all:?}");
            };
            (run.state.is_over()).then(|| run.clone())
        },
    );
    assert_eq!(observed.id.as_str(), id);
    assert_eq!(observed.session.as_ref(), Some(&observed.id));
    assert_eq!(observed.state, RunState::FinishedNotChecked, "{observed:?}");
    let branch = observed.branch.as_deref().unwrap();
    assert_eq!(
        git(
            &pair.runner,
            &["rev-list", "--count", &format!("main..{branch}")]
        ),
        "1\n"
    );
    let marker = format!("Essorun-Run: {id}");
    assert_eq!(
        git(&pair.runner, &["log", "--all", "--format=%b"])
            .lines()
            .filter(|line| *line == marker)
            .count(),
        1
    );
    assert_eq!(
        git(&pair.runner, &["rev-parse", branch]).trim(),
        observed.commit.as_deref().unwrap()
    );
    assert_eq!(
        git(&pair.runner, &["show", &format!("{branch}:result.txt")]),
        format!("{contents}\n")
    );
    observed
}

fn check_copy(pair: &mut Pair, id: &str) -> Vec<Entry> {
    let expected = local_history(&pair.runner, id);
    assert!(expected.len() > 1);
    pair.copied_through(id, expected.last().unwrap().number);
    // The full history must come from the server with the daemon offline.
    pair.runner.stop();
    let remote = history(&pair.open_remotely(id).good());
    assert_eq!(remote, expected);
    remote
}

fn crash_point(mut seed: u64) -> &'static str {
    // One xorshift step. The seeds exercise separate boundaries and replay
    // the same failures without waiting for a random number of milliseconds.
    seed ^= seed << 13;
    seed ^= seed >> 7;
    seed ^= seed << 17;
    let points = [
        "question-saved:2",
        "turn-ended",
        "done-saved",
        "committed",
        "commit-saved",
    ];
    points[usize::try_from(seed % 5).unwrap()]
}

#[test]
fn remote_job_survives_the_daemon_server_and_link_dying_together() {
    let (mut pair, mut running, mut relay) = Pair::new();
    pair.runner.stop();
    let mut prompt_count = 0;
    let mut commits = Vec::new();
    for seed in [2701, 2759, 2788, 2846, 2904] {
        let point = crash_point(seed);
        eprintln!("seed {seed}: {point}");
        pair.runner.start_stopping_at(relay.address, point);
        pair.wait_online();
        assert_eq!(pair.runner.messages().len(), prompt_count);
        let job = format!("trouble-{seed}");
        let contents = format!("work-from-seed-{seed}");
        let task =
            format!("ask begin-work\nwrite result.txt {contents}\nsay worked-{seed}\nask end-work");
        schedule(&pair, &job, &task);
        let (id, command) = pair.lose_answer(&relay, &["job", "run", &job], "run-job");
        let answering = if point == "question-saved:2" {
            answer_before_crash(&pair.runner, &id, "begin-work")
        } else {
            answer(&pair.runner, &id, "begin-work");
            answer_before_crash(&pair.runner, &id, "end-work")
        };
        pair.runner.wait_until_stopped();
        assert_eq!(
            pair.runner.messages()[prompt_count..],
            [task.replace('\n', " | ")]
        );
        // Cut the transport independently. Kill both processes before letting
        // either one deal with the lost connection, and abandon the old CLI.
        drop(relay);
        pair.runner.kill();
        drop(running);
        drop(command);
        drop(answering);

        let address;
        (running, address) = server(&pair.folder, Some(&pair.address), false);
        assert!(address == pair.address, "the restarted server line changed");
        relay = Relay::start(&pair.folder, target(&pair.address));
        pair.runner.start_through(relay.address);
        pair.wait_online();
        let retry = pair.remote(&["retry-saved", &id]);
        assert_eq!(retry["run"]["id"], id, "{point}: {retry}");
        assert_eq!(pair.remote(&["retry-saved"]), json!([]));
        let finished = finished_run(&pair, &job, &id, &contents);

        let messages = &pair.runner.messages()[prompt_count..];
        assert_eq!(messages[0], task.replace('\n', " | "));
        if matches!(point, "question-saved:2" | "turn-ended") {
            assert_eq!(messages.len(), 2, "{messages:?}");
            assert!(messages[1].contains("Do not repeat what is done"));
        } else {
            assert_eq!(messages.len(), 1, "{messages:?}");
        }
        prompt_count += messages.len();
        let copied = check_copy(&mut pair, &id);
        let branch = finished.branch.as_deref().unwrap();
        assert!(
            copied.iter().any(|entry| match &entry.item {
                Item::State {
                    reason: Some(text), ..
                }
                | Item::Notice { text } => {
                    text.contains("The work is committed on the branch") && text.contains(branch)
                }
                _ => false,
            }),
            "{copied:?}"
        );
        commits.push((branch.to_owned(), finished.commit.unwrap()));
    }
    assert_eq!(pair.runner.messages().len(), prompt_count);
    for (branch, commit) in commits {
        assert_eq!(git(&pair.runner, &["rev-parse", &branch]).trim(), commit);
    }
}

#[test]
fn a_saved_remote_enqueue_survives_a_lost_reply_and_daemon_kill() {
    let (mut pair, _server, relay) = Pair::new();
    let id = pair.runner.session("ask keep-the-turn-open");
    assert!(pair.runner.settled(&id).contains("keep-the-turn-open"));
    pair.copied(&id);
    let text = "say queued work should run once";
    let mid = Id::random();
    let (saved, command) = pair.lose_answer(
        &relay,
        &["say", &id, "--queue", "--repeat", mid.as_str(), text],
        "message",
    );
    assert_eq!(saved, mid.as_str());
    pair.runner.kill();
    drop(command);
    pair.runner.start();
    pair.wait_online();

    let result = pair.remote(&["retry-saved", &saved]);
    assert!(
        result == json!("done") || result["queued"]["id"] == saved,
        "{result}"
    );
    let queue = pair.remote(&["queue", &id]);
    assert_eq!(queue["queue"]["paused"], true, "{queue}");
    let [message] = queue["queue"]["messages"].as_array().unwrap().as_slice() else {
        panic!("expected one queued message: {queue}");
    };
    assert_eq!(message["id"], saved);
    assert_eq!(message["text"], text);
    assert_eq!(pair.runner.messages(), ["ask keep-the-turn-open"]);

    assert_eq!(pair.remote(&["continue", &id]), json!("done"));
    assert!(
        pair.runner
            .settled(&id)
            .contains("queued work should run once")
    );
    assert_eq!(pair.runner.messages(), ["ask keep-the-turn-open", text]);
    assert_eq!(pair.remote(&["queue", &id])["queue"]["messages"], json!([]));
    check_copy(&mut pair, &id);
}

#[test]
fn a_copy_survives_both_processes_dying_before_its_acknowledgement() {
    let (mut pair, running, relay) = Pair::new();
    let id = pair.runner.session("say copied before the crash");
    let baseline = local_history(&pair.runner, &id);
    pair.copied_through(&id, baseline.last().unwrap().number);
    // On this small session Entry is the state that makes already uploaded
    // history visible. Hold its acknowledgement after the server saves it.
    relay.withhold(Kind::Entry);
    pair.runner
        .essorun(&["say", &id, "say kept in both databases"])
        .good();
    let expected = local_history(&pair.runner, &id);
    assert!(expected.iter().any(|entry| matches!(
        &entry.item,
        Item::Text { text } if text.contains("kept in both databases")
    )));
    eventually(
        "the server accepted a newer state but the daemon has no reply",
        || relay.withheld().then_some(()),
    );
    drop(relay);
    pair.runner.kill();
    drop(running);
    let (_server, _) = server(&pair.folder, Some(&pair.address), false);

    // Check the server's own recovered rows before the daemon can refill them.
    let stored = history(&pair.open_remotely(&id).good());
    assert!(stored.len() > baseline.len(), "{stored:?}");
    assert!(expected.starts_with(&stored), "{stored:?}");
    pair.runner.start();
    check_copy(&mut pair, &id);
    assert_eq!(
        pair.runner.messages(),
        ["say copied before the crash", "say kept in both databases"]
    );
}

#[test]
fn a_job_finishes_while_the_server_is_down_and_copies_its_history_afterwards() {
    let (mut pair, running, _relay) = Pair::new();
    let task = "ask finish-without-server\nwrite result.txt independently";
    schedule(&pair, "independent", task);
    let start = pair.remote(&["job", "run", "independent"]);
    let id = start["run"]["id"].as_str().unwrap();
    eventually("the live job asks before the server dies", || {
        runs(pair.runner.json(&["runs", "independent"]))
            .iter()
            .any(|run| run.state == RunState::NeedsYou)
            .then_some(())
    });
    drop(running);
    answer(&pair.runner, id, "finish-without-server");
    let end = eventually("the job finishes with the server down", || {
        let [run]: [RunInfo; 1] = runs(pair.runner.json(&["runs", "independent"]))
            .try_into()
            .expect("one run");
        (run.state.is_over()).then_some(run)
    });
    assert_eq!(end.state, RunState::FinishedNotChecked);
    let (_server, _) = server(&pair.folder, Some(&pair.address), false);
    let remote = finished_run(&pair, "independent", id, "independently");
    assert_eq!(remote.commit, end.commit);
    assert_eq!(pair.runner.messages(), [task.replace('\n', " | ")]);
    check_copy(&mut pair, id);
}
