//! Pairing asks the user, so these tests have a terminal, and a made-up daemon
//! that says what a test wants.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixListener,
    thread::JoinHandle,
};

use essorun_core::address::{DoorKey, ServerAddress, ServerKey};
use serde_json::{Value, json};

use crate::machine::Machine;

fn pair_in_terminal(machine: &Machine, typed: &str) -> (bool, String) {
    let address = "10.0.0.1:7000"
        .parse::<ServerAddress>()
        .unwrap()
        .with_keys(ServerKey::from_bytes([1; 16]), DoorKey::random());
    in_terminal(
        machine,
        &[
            "pair",
            "--server",
            &address.to_secret_text(),
            "--name",
            "Office Mac",
        ],
        typed,
    )
}

/// Gives these replies, one after the other, and returns the requests.
fn daemon(machine: &Machine, replies: Vec<Value>) -> JoinHandle<Vec<Value>> {
    let private = machine.folder().join("private");
    std::fs::create_dir_all(&private).unwrap();
    let listener = UnixListener::bind(private.join("daemon.sock")).unwrap();
    std::thread::spawn(move || {
        let answer = |reply| {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            writeln!(stream.get_mut(), "{reply}").unwrap();
            serde_json::from_str(&line).unwrap()
        };
        replies.into_iter().map(answer).collect()
    })
}

/// The start of a pairing, up to the question.
fn started() -> Vec<Value> {
    let ticket = "0123456789abcdef";
    vec![
        json!({"pair-offer": {"ticket": ticket, "code": "the-code", "words": "six words"}}),
        json!({"pair-words": {"words": "six other words"}}),
    ]
}

/// Runs the tool in a terminal in which the user types this.
fn in_terminal(machine: &Machine, args: &[&str], typed: &str) -> (bool, String) {
    let pty = nix::pty::openpty(None, None).unwrap();
    let (mut master, slave) = (File::from(pty.master), File::from(pty.slave));
    let mut command = machine.command(args);
    command
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave);
    let mut tool = command.spawn().unwrap();
    drop(command);
    master.write_all(typed.as_bytes()).unwrap();
    let mut shown = Vec::new();
    let mut part = [0; 4096];
    // Linux ends this with an error when the tool is gone, and a Mac without one.
    while let Ok(length @ 1..) = master.read(&mut part) {
        shown.extend_from_slice(&part[..length]);
    }
    let worked = tool.wait().unwrap().success();
    (worked, String::from_utf8_lossy(&shown).into_owned())
}

#[test]
fn a_yes_that_failed_can_be_said_again() {
    let machine = Machine::new();
    let mut replies = started();
    replies.push(json!({"pairing-review": {"deletions": 0}}));
    replies.push(json!({"problem": {"other": {"text": "The connection timed out."}}}));
    replies.push(json!({"pairing-review": {"deletions": 0}}));
    replies.push(json!("done"));
    let daemon = daemon(&machine, replies);
    let (worked, shown) = pair_in_terminal(&machine, "yes\nyes\n");
    assert!(worked, "{shown}");
    for text in [
        "the-code",
        "six words",
        "six other words",
        "It did not work. The connection timed out.\r\n",
        "This machine is paired.",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    let asked = daemon.join().unwrap();
    assert_eq!(asked[0]["pair-start"]["name"], "Office Mac");
    assert_eq!(asked[2], json!("pairing-review"));
    assert_eq!(asked[2], asked[4]);
    assert_eq!(asked[3], asked[5]);
    assert!(asked[3]["pair-agree-reviewed"]["ticket"].is_string());
}

#[test]
fn pairing_reviews_deletions_before_replacing_the_keys() {
    let machine = Machine::new();
    let mut replies = started();
    replies[0]["pair-offer"]["replacing"] = json!("10.0.0.2:7000");
    replies.push(json!({"pairing-review": {"deletions": 2}}));
    replies.push(json!("done"));
    let daemon = daemon(&machine, replies);
    let (worked, shown) = pair_in_terminal(&machine, "yes\nyes\nyes\n");
    assert!(worked, "{shown}");
    assert!(shown.contains("2 session copy deletions have not reached the server."));
    let asked = daemon.join().unwrap();
    assert_eq!(asked[2], json!("pairing-review"));
    assert_eq!(asked[3]["pair-agree-reviewed"]["deletions"], 2);
}

#[test]
fn a_no_says_that_the_other_device_knows_this_machine() {
    let machine = Machine::new();
    let daemon = daemon(&machine, started());
    let (worked, shown) = pair_in_terminal(&machine, "no\n");
    assert!(!worked);
    assert!(shown.contains("remove it there with a computer"), "{shown}");
    assert_eq!(daemon.join().unwrap().len(), 2);
}

#[test]
fn pairing_again_asks_before_showing_the_new_code() {
    let machine = Machine::new();
    let mut replies = started();
    replies[0]["pair-offer"]["replacing"] = json!("10.0.0.2:7000");
    replies.truncate(1);
    let daemon = daemon(&machine, replies);
    let (worked, shown) = pair_in_terminal(&machine, "no\n");
    assert!(!worked);
    let question = shown.find("Replace this pairing").expect(&shown);
    assert!(shown.find("10.0.0.2:7000").unwrap() < question);
    assert!(shown.find("old list until a computer removes it").unwrap() < question);
    assert!(!shown.contains("the-code"), "{shown}");
    assert_eq!(daemon.join().unwrap().len(), 1);
}

#[test]
fn unpair_says_that_the_machine_stays_in_the_list() {
    let machine = Machine::new();
    let daemon = daemon(
        &machine,
        vec![json!({"pairing-review": {"deletions": 0}}), json!("done")],
    );
    let shown = machine.essorun(&["unpair"]).good();
    assert!(
        shown.contains("still in the list of your devices"),
        "{shown}"
    );
    assert_eq!(
        daemon.join().unwrap(),
        [
            json!("pairing-review"),
            json!({"unpair-reviewed": {"deletions": 0}})
        ]
    );
}

#[test]
fn a_name_that_nobody_could_read_is_refused_before_anything_is_sent() {
    let machine = Machine::new();
    let bad = machine.essorun(&["pair", "--server", "10.0.0.1:7000", "--name", "\u{202e}x"]);
    assert!(bad.bad().contains("a name has 1 to 100 letters"));
}
