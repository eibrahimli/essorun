//! Text from an agent, from a project or from an error must never control the
//! terminal.

use crate::machine::Machine;

/// Clears the screen, sets the title, moves the cursor, rings, changes colours,
/// and turns the direction of the text around.
const BAD: &str =
    "\u{1b}[2J\u{1b}]0;owned\u{7}\u{1b}[31mred\u{1b}[0m\u{9b}5n\u{8}\u{7f}\u{202e}evil";

#[track_caller]
fn assert_clean(what: &str, text: &str) {
    let bad = text.chars().find(|&letter| {
        letter.is_control() && letter != '\n' && letter != '\t'
            || ('\u{202a}'..='\u{202e}').contains(&letter)
            || ('\u{2066}'..='\u{2069}').contains(&letter)
    });
    assert_eq!(bad, None, "{what}: {text:?}");
}

#[test]
fn no_command_shows_control_signs() {
    let machine = Machine::running();
    let message = format!(
        "say {BAD}\nthink {BAD}\nnotice {BAD}\nrun printf '{BAD}'\nwrite a.txt {BAD}\n\
         read a.txt\nask {BAD}"
    );
    let session = machine.session(&message);
    let session = session.as_str();
    let open = machine.settled(session);
    assert_clean("open", &open);
    assert!(open.contains("evil"), "the text itself is shown: {open}");
    let question = open.split("? Question ").nth(1).unwrap();
    let question = question.split('.').next().unwrap().to_owned();
    let setting = format!("model={BAD}");
    let commands: &[&[&str]] = &[
        &["open", session, "--all", "--full"],
        &["list"],
        &["where", session],
        &["where", BAD],
        &["answer", session, "1", BAD],
        &["answer", session, &question, BAD],
        &["continue", session],
        &["say", session, BAD],
        &["open", BAD],
        &["start", "--project", BAD, "--agent", "codex", "x"],
        &["start", "--project", "my-app", "--agent", BAD, "x"],
        &["project", "add", "my-app", "--name", BAD],
        &["project", "add", BAD],
        &["project", "remove", BAD],
        &["delete", session],
        &["answer", session, &question, "2"],
        &["set", session, BAD],
        &["set", session, &setting],
        &[BAD],
        &["status"],
        &["agents"],
        &["project", "list"],
    ];
    for command in commands {
        for json in [false, true] {
            let mut args = command.to_vec();
            if json {
                args.insert(0, "--json");
            }
            let said = machine.essorun(&args);
            let what = format!("{args:?}");
            assert_clean(&what, &said.out);
            assert_clean(&what, &said.error);
        }
    }
}

/// An agent that fails can also put text into the reason.
#[test]
fn the_reason_of_a_failure_is_clean() {
    let machine = Machine::running();
    let session = machine.session(&format!("fail {BAD}"));
    let open = machine.settled(&session);
    assert!(open.contains("[failed]"), "{open}");
    assert_clean("open", &open);
}

/// `essorun list | head -1` must not end with a fault.
#[test]
fn a_reader_that_goes_away_is_no_problem() {
    let machine = Machine::running();
    machine.session("say hi");
    let mut command = machine.command(&["list"]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = command
        .stdout(writer)
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}
