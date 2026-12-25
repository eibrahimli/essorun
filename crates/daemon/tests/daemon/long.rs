//! Long sessions stay small and fast.

use std::time::{Duration, Instant};

use essorun_core::api::{Item, Reply, Request, SessionState};

use crate::machine::Machine;

/// Half of them are text, and half of them are lines of a command.
const PIECES: usize = 100_000;

/// The highest memory of the daemon so far, in MB.
#[cfg(target_os = "linux")]
fn most_memory(machine: &Machine) -> usize {
    let status = std::fs::read_to_string(format!("/proc/{}/status", machine.pid())).unwrap();
    let mut lines = status.lines();
    let line = lines.find(|line| line.starts_with("VmHWM")).unwrap();
    let kilobytes = line.split_whitespace().nth(1).unwrap();
    kilobytes.parse::<usize>().unwrap() / 1024
}

/// Without optimization, this test needs about a minute.
#[test]
fn a_hundred_thousand_pieces_make_few_entries() {
    let machine = Machine::running();
    let half = PIECES / 2;
    let new = machine.new_session(&format!("{}run seq {half}", "say abc\n".repeat(half)));
    let id = new.id.clone();
    assert!(matches!(
        machine.ask(Request::Start(new)),
        Reply::Session(_)
    ));
    let followed = machine.device().follow(&id, 0).until(SessionState::Ready);
    let history = machine.history(&id);
    assert!(followed == history, "a device that follows sees the same");
    assert!(history.len() < 3_000, "{} entries", history.len());

    let (mut text, mut output) = (String::new(), String::new());
    for entry in &history {
        match &entry.item {
            Item::Text { text: piece } => {
                assert!(piece.len() <= 4096);
                text.push_str(piece);
            }
            Item::Tool(step) => output.push_str(step.more_output.as_deref().unwrap_or_default()),
            _ => {}
        }
    }
    assert!(text == "abc".repeat(half), "a piece of the text is missing");
    let expected: String = (1..=half).map(|number| format!("{number}\n")).collect();
    assert!(output == expected, "a piece of the output is missing");

    let newest = machine.info(&id).newest;
    let began = Instant::now();
    for _ in 0..50 {
        assert_eq!(machine.read(&id, newest - 20, 10).1.len(), 10);
    }
    let took = began.elapsed() / 50;
    // The other tests keep the machine busy. The store has a stricter test.
    assert!(took < Duration::from_millis(500), "{took:?} for one part");

    #[cfg(target_os = "linux")]
    {
        let memory = most_memory(&machine);
        eprintln!("highest memory of the daemon: {memory} MB");
        assert!(memory < 100, "{memory} MB");
    }
}

#[test]
fn an_answer_shows_up_while_the_agent_still_works() {
    let machine = Machine::running();
    let id = machine.start_session("say first\nwait 60000");
    machine.wait_for_word(&id, "text: first");
    assert_eq!(machine.info(&id).state, SessionState::Working);
}

#[test]
fn a_huge_output_is_cut_in_the_middle() {
    let machine = Machine::running();
    let id = machine.start_session("run head -c 900000 /dev/zero | tr '\\0' x > big\nread big");
    machine.wait_for(&id, SessionState::Ready);
    let history = machine.history(&id);
    let output = history.iter().find_map(|entry| match &entry.item {
        Item::Tool(step) => step.output.as_deref(),
        _ => None,
    });
    let output = output.unwrap();
    assert!(output.len() < 100_000, "{}", output.len());
    assert!(output.contains("left out"));
}
