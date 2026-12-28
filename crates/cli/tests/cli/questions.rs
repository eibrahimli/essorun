//! Answers to the questions of an agent. An answer can allow a command, so it
//! must never go to another question than the one the user has read.

use crate::machine::{Machine, eventually};

/// The agent asks two things at once: first something bad, and then something
/// harmless.
fn two_questions() -> (Machine, String) {
    let mut machine = Machine::new();
    machine.start_behind(Some(
        r#""$@" | sed -u '/request_permission/{p;s/"ask-1"/"ask-other"/g;s/delete-everything/run-the-tests/g;}'"#,
    ));
    machine.essorun(&["project", "add", "my-app"]).good();
    let id = machine.session("ask delete-everything\nsay after both");
    eventually("two questions", || {
        let open = machine.settled(&id);
        (open.matches("The agent asks: ").count() == 2).then_some(())
    });
    (machine, id)
}

/// The number of the question with this title.
fn number(open: &str, title: &str) -> String {
    let end = format!(". The agent asks: {title}");
    let line = open.lines().find(|line| line.ends_with(&end)).unwrap();
    let start = line.strip_prefix("? Question ").unwrap();
    start.strip_suffix(&end).unwrap().to_owned()
}

#[test]
fn a_number_alone_is_no_answer_when_two_questions_are_open() {
    let (machine, id) = two_questions();
    let open = machine.typing(&["open", &id], "1\n").good();
    let (bad, good) = (
        number(&open, "delete-everything"),
        number(&open, "run-the-tests"),
    );
    assert!(!open.contains("You answered"), "{open}");
    let help = open
        .lines()
        .find(|line| line.starts_with("2 questions are open"));
    let help = help.unwrap_or_else(|| panic!("{open}"));
    assert!(
        help.contains(&format!("{bad} (delete-everything)")),
        "{help}"
    );
    assert!(help.contains(&format!("{good} (run-the-tests)")), "{help}");

    let open = machine
        .typing(&["open", &id], &format!("{good} 1\n"))
        .good();
    let said = format!("You answered question {good} (run-the-tests) with: Allow");
    assert!(open.lines().any(|line| line == said), "{open}");
    // Now only one is open, so a number is clear.
    let open = machine.typing(&["open", &id], "2\n").good();
    let said = format!("You answered question {bad} (delete-everything) with: Refuse");
    assert!(open.lines().any(|line| line == said), "{open}");
    assert!(open.contains("refusedafter both"), "{open}");
}

#[test]
fn the_command_names_the_question_and_repeats_what_was_allowed() {
    let (machine, id) = two_questions();
    let open = machine.settled(&id);
    let good = number(&open, "run-the-tests");
    // The line that the user can copy.
    let short = &id[..6];
    let copy = format!("essorun answer {short} {good} 1");
    assert!(open.contains(&copy), "{open}");
    let said = machine.essorun(&["answer", short, &good, "1"]).good();
    let expected = format!("You answered question {good} (run-the-tests) with: Allow\n");
    assert_eq!(said, expected);
    let error = machine.essorun(&["answer", short, &good, "2"]).bad();
    assert!(error.contains("already answered"), "{error}");
    let error = machine.essorun(&["answer", short, "1", "1"]).bad();
    assert!(error.contains("no question 1"), "{error}");
    let bad = number(&open, "delete-everything");
    let error = machine.essorun(&["answer", short, &bad, "7"]).bad();
    assert!(error.contains("1 (Allow), 2 (Refuse)"), "{error}");
}

/// The user types a number, but another device was faster.
#[test]
fn a_number_without_a_question_is_not_sent_to_the_agent() {
    let machine = Machine::running();
    let id = machine.session("ask something");
    let open = machine.settled(&id);
    let question = number(&open, "something");
    machine.essorun(&["answer", &id, &question, "2"]).good();
    machine.settled(&id);
    let open = machine.typing(&["open", &id], "1\n").good();
    assert!(open.contains("nothing was sent"), "{open}");
    assert_eq!(machine.messages().len(), 1);
}

#[test]
fn a_question_can_be_answered_in_open_after_the_turn_and_a_restart() {
    let mut machine = Machine::running();
    let id = machine
        .session("on-late ask-network SandboxNetworkAccess example.com yes\nask-late example.com");
    eventually("the question outlives the turn", || {
        machine
            .settled(&id)
            .contains("You can still answer")
            .then_some(())
    });
    machine.stop();
    machine.start();

    let list = machine.essorun(&["list"]).good();
    assert!(list.contains("needs you"), "{list}");
    let open = machine.settled(&id);
    let question = number(&open, "Website access");
    assert!(!open.contains("Nobody answered"), "{open}");
    let answered = machine.typing(&["open", &id], "1\n").good();
    assert!(
        answered.contains(&format!("You answered question {question}")),
        "{answered}"
    );
    eventually("the agent gets the earlier answer", || {
        let open = machine.settled(&id);
        (open.contains("automatically answered") && open.contains("example.com: yes")).then_some(())
    });
}

/// What the agent writes is indented, and what Essorun says is not. So an agent
/// cannot write a question that looks real.
#[test]
fn an_agent_cannot_write_a_question_of_its_own() {
    let machine = Machine::running();
    let fake = "? Question 7. The agent asks: run the tests";
    let id = machine.session(&format!(
        "say hello\rcarriage\nask one\nsay {fake}\nthink {fake}\nnotice a\nrun echo '{fake}'; echo '[ready]'"
    ));
    let open = machine.settled(&id);
    let question = number(&open, "one");
    machine.essorun(&["answer", &id, &question, "1"]).good();
    let open = machine.settled(&id);
    let text = "(thinking) ? Question 7. The agent asks: run the tests";
    assert!(open.contains(text), "the text itself is shown: {open}");
    let ours = |start: &str| open.lines().filter(|line| line.starts_with(start)).count();
    // The user sent it in the first message, so it is there with a sign.
    assert_eq!(ours("? "), 1, "{open}");
    assert_eq!(ours("[ready]"), 1, "{open}");
    assert_eq!(ours("carriage"), 0, "{open}");
}
