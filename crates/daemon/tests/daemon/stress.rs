//! Random kills.
//!
//! Three devices work without a pause, each with a session of its own, while
//! the daemon is killed or stopped at random moments. A device that gets no
//! answer asks again with the same id, and sometimes twice at the same moment.
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use essorun_core::{
    api::{NewSession, Problem, Reply, Request, SessionState},
    id::Id,
};
use serde_json::json;

use crate::machine::{Machine, eventually};

struct Chance(u64);

impl Chance {
    fn below(&mut self, most: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % most
    }
}

fn once(socket: &Path, request: &Request) -> Option<Reply> {
    let mut stream = UnixStream::connect(socket).ok()?;
    let line = serde_json::to_string(request).unwrap() + "\n";
    stream.write_all(line.as_bytes()).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    line.ends_with('\n')
        .then(|| serde_json::from_str(&line).unwrap())
}

/// Asks until there is a real answer. Sometimes two of them ask at once.
fn ask(socket: &Path, request: &Request, twice: bool) -> Reply {
    loop {
        let other = twice.then(|| {
            let (socket, request) = (socket.to_owned(), request.clone());
            std::thread::spawn(move || once(&socket, &request))
        });
        let mine = once(socket, request);
        let other = other.and_then(|other| other.join().unwrap());
        let is_stopping = |reply: &Reply| matches!(reply, Reply::Problem(Problem::Other { text, .. }) if text.contains("stopping"));
        let real = |reply: &Option<Reply>| reply.as_ref().is_some_and(|one| !is_stopping(one));
        if real(&mine) {
            return mine.unwrap();
        }
        if real(&other) {
            return other.unwrap();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fate {
    Accepted,
    /// A cancel came after it, so it may be dropped.
    MaybeDropped,
}

/// The work of one device. Returns its session and its messages.
fn device(
    socket: PathBuf,
    number: u64,
    seed: u64,
    stop: Arc<AtomicBool>,
) -> (Id, Vec<(String, Fate)>) {
    let mut chance = Chance(seed.wrapping_mul(number * 2 + 3) | 1);
    let id = Id::random();
    let mut said = Vec::new();
    let first = format!("say d{number}-start");
    let start = Request::Start(NewSession {
        files: Vec::new(),
        id: id.clone(),
        project: "my-app".into(),
        agent: "codex".into(),
        message: first.clone(),
        new_worktree: true,
        settings: Default::default(),
        permission: None,
    });
    let reply = ask(&socket, &start, chance.below(2) == 0);
    assert!(matches!(reply, Reply::Session(_)), "{reply:?}");
    said.push((first, Fate::Accepted));
    let mut round = 0;
    while !stop.load(Ordering::SeqCst) {
        round += 1;
        let what = match chance.below(10) {
            0 => "\ncrash",
            1 => "\nfail on purpose",
            2..=4 => "\nwait 40",
            5 => "\nwrite made.txt x\nwait 5",
            _ => "",
        };
        let text = format!("say d{number}-{round}{what}");
        let request = Request::Say {
            queue: false,
            files: Vec::new(),
            id: Id::random(),
            session: id.clone(),
            text: text.clone(),
        };
        loop {
            match ask(&socket, &request, chance.below(3) == 0) {
                Reply::Done => {
                    said.push((text, Fate::Accepted));
                    break;
                }
                Reply::Problem(Problem::Busy) if !stop.load(Ordering::SeqCst) => {
                    std::thread::sleep(Duration::from_millis(chance.below(15)));
                }
                Reply::Problem(Problem::Busy) => break,
                other => panic!("{other:?}"),
            }
        }
        if chance.below(5) == 0 {
            std::thread::sleep(Duration::from_millis(chance.below(20)));
            let cancel = Request::Cancel {
                session: id.clone(),
            };
            assert_eq!(ask(&socket, &cancel, false), Reply::Done);
            if let Some(last) = said.last_mut() {
                last.1 = Fate::MaybeDropped;
            }
        }
        std::thread::sleep(Duration::from_millis(chance.below(30)));
    }
    (id, said)
}

#[test]
fn nothing_is_sent_twice_or_lost() {
    let seed = std::env::var("ESSORUN_SEED").ok();
    let seed = seed
        .and_then(|seed| seed.parse().ok())
        .unwrap_or_else(|| essorun_core::api::Moment::now().0.unsigned_abs() | 1);
    let rounds = std::env::var("ROUNDS").ok();
    let rounds: u32 = rounds.and_then(|rounds| rounds.parse().ok()).unwrap_or(12);
    eprintln!("ESSORUN_SEED={seed} ROUNDS={rounds}");
    let mut chance = Chance(seed);
    let mut machine = Machine::with_limits(json!({
        "collect": 20, "look": 100, "idle": 150, "cancel": 400, "working": 2, "open": 2,
    }));
    let socket = machine.folder().join("private/daemon.sock");
    let stop = Arc::new(AtomicBool::new(false));
    let devices: Vec<_> = (0..3)
        .map(|number| {
            let (socket, stop) = (socket.clone(), stop.clone());
            std::thread::spawn(move || device(socket, number, seed, stop))
        })
        .collect();
    for _ in 0..rounds {
        std::thread::sleep(Duration::from_millis(chance.below(900)));
        if chance.below(4) == 0 {
            assert!(machine.stop().0.success());
        } else {
            machine.kill();
        }
        machine.start();
    }
    stop.store(true, Ordering::SeqCst);
    let all: Vec<_> = devices.into_iter().map(|one| one.join().unwrap()).collect();
    let mut counted: BTreeMap<String, u32> = BTreeMap::new();
    let (mut lost, mut twice) = (Vec::new(), Vec::new());
    for (id, _) in &all {
        eventually("it comes to rest", || {
            let state = machine.info(id).state;
            matches!(
                state,
                SessionState::Ready | SessionState::Interrupted | SessionState::Failed
            )
            .then_some(())
        });
    }
    let sent = machine.messages();
    for (id, said) in &all {
        let story = machine.story(id);
        for (text, fate) in said {
            let line = text.replace('\n', " | ");
            let times = sent.iter().filter(|one| **one == line).count();
            let users = story
                .iter()
                .filter(|one| **one == format!("user: {text}"))
                .count();
            assert_eq!(users, 1, "{text} is in the history {users} times");
            let from = story
                .iter()
                .position(|one| *one == format!("user: {text}"))
                .unwrap();
            let end = story[from..].iter().find(|line| {
                ["Ready", "Interrupted", "Failed"]
                    .iter()
                    .any(|word| line.starts_with(word))
            });
            let end = end.unwrap_or_else(|| panic!("{text} has no end")).clone();
            let word = end.split(':').next().unwrap().to_owned();
            *counted
                .entry(format!("{word} {fate:?} sent {times}"))
                .or_default() += 1;
            if times > 1 {
                twice.push(text.clone());
            }
            // A message that never arrived must be named: by its own end, when
            // the daemon died just before it was sent, or by the last line of the
            // history, when it still waits.
            let name = format!("\"{}\"", text.lines().next().unwrap());
            let last = story.last().map_or("", String::as_str);
            let is_named = end.contains(&name) || last.contains(&name);
            if times == 0 && !is_named && *fate == Fate::Accepted {
                lost.push(format!("{text}: {end}"));
            }
            // An answer that is finished is in the history.
            if end == "Ready" {
                let answer = text.lines().next().unwrap().replacen("say ", "text: ", 1);
                assert!(
                    story[from..].iter().any(|one| one.starts_with(&answer)),
                    "{text}"
                );
            }
        }
    }
    eprintln!("{counted:#?}\n{} messages", sent.len());
    assert!(twice.is_empty(), "twice: {twice:?}");
    assert!(lost.is_empty(), "lost: {lost:?}");
}
