use std::{sync::Barrier, thread, time::Duration};

use essorun_core::{
    api::{Entry, Item, News, Problem, Reply, Request, RunState, SessionState},
    id::Id,
};
use serde_json::json;

use crate::{
    jobs::{Jobs, pull_request},
    machine::{Machine, eventually},
};

const RETRY: &str = "The user answered after your turn ended.";
const FIRST: &str = "ask-late example.com";
const YES: &str = "on-late ask-network SandboxNetworkAccess example.com yes";

fn late(machine: &Machine, id: &Id) -> Vec<u64> {
    machine.wait_for_word(id, "You can still answer");
    assert_eq!(machine.info(id).state, SessionState::NeedsYou);
    questions(&machine.history(id)).collect()
}

fn wait_until_late(machine: &Machine, id: &Id, question: u64) -> u64 {
    eventually("the newer turn finishes", || {
        machine.history(id).iter().find(|entry| entry.number > question && matches!(
            &entry.item, Item::State { reason: Some(reason), .. } if reason.contains("You can still answer")
        )).map(|entry| entry.number)
    })
}

fn questions(entries: &[Entry]) -> impl Iterator<Item = u64> {
    entries
        .iter()
        .filter_map(|entry| matches!(entry.item, Item::Question { .. }).then_some(entry.number))
}

fn answer(entries: &[Entry], number: u64) -> Option<&Option<String>> {
    entries.iter().find_map(|entry| match &entry.item {
        Item::Answered { question, choice } if *question == number => Some(choice),
        _ => None,
    })
}

fn next_question(machine: &Machine, id: &Id, after: u64) -> u64 {
    eventually("the next open question", || {
        let history = machine.history(id);
        questions(&history).find(|&number| number > after && answer(&history, number).is_none())
    })
}

fn retries(machine: &Machine) -> Vec<String> {
    machine
        .messages()
        .into_iter()
        .filter(|text| text.starts_with(RETRY))
        .collect()
}

#[test]
fn a_late_question_survives_restart_and_the_first_answer_counts() {
    let mut machine = Machine::with_limits(json!({"working": 1, "open": 1}));
    let id = machine.start_session(&format!("{YES}\n{FIRST}"));
    let number = late(&machine, &id)[0];
    assert!(machine.programs().iter().all(|&pid| pid == machine.pid()));
    let other = machine.start_session("say I have a place");
    machine.wait_for(&other, SessionState::Ready);
    machine.restart();
    assert_eq!(late(&machine, &id), [number]);
    assert_eq!(answer(&machine.history(&id), number), None);
    assert!(machine.programs().iter().all(|&pid| pid == machine.pid()));
    assert!(matches!(
        machine.ask(Request::Sessions { archived: false }),
        Reply::Sessions(infos) if infos.iter().any(|info| info.id == id && info.state == SessionState::NeedsYou)
    ));

    let invalid = machine.answer(&id, number, "not offered");
    assert!(matches!(invalid, Reply::Problem(Problem::NotFound { .. })));
    let barrier = Barrier::new(2);
    let decide = || {
        barrier.wait();
        machine.answer(&id, number, "yes")
    };
    thread::scope(|scope| {
        let first = scope.spawn(decide);
        let second = scope.spawn(decide);
        let replies = [first.join().unwrap(), second.join().unwrap()];
        assert!(replies.contains(&Reply::Done), "{replies:?}");
        assert!(replies.contains(&Reply::Problem(Problem::QuestionGone)));
    });
    machine.wait_for(&id, SessionState::Ready);
    let history = machine.history(&id);
    let again = questions(&history).last().unwrap();
    assert_ne!(again, number);
    let yes = Some("yes".into());
    assert_eq!(answer(&history, number), Some(&yes));
    assert_eq!(answer(&history, again), Some(&yes));
    assert_eq!(retries(&machine).len(), 1);
    assert!(retries(&machine)[0].contains("example.com"));
    assert!(machine.story(&id).join("\n").contains("automatically"));
}

#[test]
fn a_late_permission_matches_only_its_tool_input_and_choice_once() {
    let machine = Machine::running();
    let id = machine.start_session(&format!(
        "{FIRST}\non-late ask-network OtherTool example.com yes\n\
         on-late ask-network SandboxNetworkAccess other.example yes\n\
         on-late ask-network SandboxNetworkAccess example.com refuse-yes\n\
         on-late ask-network SandboxNetworkAccess example.com different\n\
         on-late ask-elsewhere SandboxNetworkAccess example.com yes\n{YES}\n{YES}"
    ));
    let number = late(&machine, &id)[0];
    assert_eq!(machine.answer(&id, number, "yes"), Reply::Done);
    let mut after = number;
    for (tool, host, choice) in [
        ("OtherTool", "example.com", "no"),
        ("SandboxNetworkAccess", "other.example", "no"),
        ("SandboxNetworkAccess", "example.com", "no"),
        ("SandboxNetworkAccess", "example.com", "different"),
        ("SandboxNetworkAccess", "example.com", "no"),
        ("SandboxNetworkAccess", "example.com", "no"),
    ] {
        let question = next_question(&machine, &id, after);
        let entries = machine.history(&id);
        let entry = &entries[usize::try_from(question - 1).unwrap()];
        let Item::Question { step, choices } = &entry.item else {
            panic!("{entry:?}");
        };
        assert_eq!(step.name.as_deref(), Some(tool));
        assert_eq!(
            step.input.as_deref(),
            Some(json!({"host": host}).to_string().as_str())
        );
        assert!(choices.iter().any(|one| one.id == choice));
        assert_eq!(machine.answer(&id, question, choice), Reply::Done);
        after = question;
    }
    machine.wait_for(&id, SessionState::Ready);
    let entries = machine.history(&id);
    let matched = questions(&entries).nth(6).unwrap();
    assert_eq!(answer(&entries, matched), Some(&Some("yes".into())));
    assert_eq!(questions(&entries).count(), 8);
    assert_eq!(
        machine
            .story(&id)
            .join("\n")
            .matches("automatically")
            .count(),
        1
    );
}

#[test]
fn an_unused_permission_expires_with_its_retry_turn() {
    let machine = Machine::running();
    let id = machine.start_session(FIRST);
    let number = late(&machine, &id)[0];
    assert_eq!(machine.answer(&id, number, "yes"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    machine.say(&id, "ask-network SandboxNetworkAccess example.com yes");
    let question = next_question(&machine, &id, number);
    assert_eq!(machine.answer(&id, question, "no"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert!(!machine.story(&id).join("\n").contains("automatically"));
}

#[test]
fn several_late_answers_make_one_message_and_denial_alone_makes_none() {
    let mut machine = Machine::running();
    let id = machine.start_session(&format!("{YES}\n{FIRST}\nask-late other.example"));
    let numbers = late(&machine, &id);
    assert_eq!(numbers.len(), 2);
    assert_eq!(machine.answer(&id, numbers[0], "yes"), Reply::Done);
    assert_eq!(machine.info(&id).state, SessionState::NeedsYou);
    assert!(retries(&machine).is_empty());
    machine.restart();
    assert_eq!(machine.answer(&id, numbers[1], "no"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    let sent = retries(&machine);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("example.com"));
    assert!(!sent[0].contains("other.example"));

    let id = machine.start_session(FIRST);
    let number = late(&machine, &id)[0];
    let sent = machine.messages();
    assert_eq!(machine.answer(&id, number, "no"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(machine.messages(), sent);
}

#[test]
fn a_job_waits_without_working_and_both_late_choices_let_it_finish() {
    for choice in ["yes", "no"] {
        let mut jobs = Jobs::new(
            Some("test -f work.txt && touch checked"),
            json!({"work": 600}),
        );
        let mut job = pull_request(&format!(
            "write work.txt work\n{YES}\non-late write retry.txt resumed\n{FIRST}"
        ));
        job.check = true;
        jobs.add(&job);
        let id = jobs.run_now(&job);
        let number = late(&jobs.machine, &id)[0];
        thread::sleep(Duration::from_millis(650));
        let waiting = jobs.wait_for(&job, RunState::NeedsYou);
        assert!(waiting.ended.is_none());
        assert!(waiting.commit.is_none());
        assert!(jobs.pushed().is_empty());
        assert!(!jobs.machine.info(&id).workspace.join("checked").exists());
        jobs.machine.restart();
        assert_eq!(jobs.wait_for(&job, RunState::NeedsYou).id, id);
        assert_eq!(jobs.machine.answer(&id, number, choice), Reply::Done);
        let finished = jobs.wait_for(&job, RunState::Finished);
        assert_eq!(finished.id, id);
        assert!(finished.commit.is_some());
        assert!(finished.pull_request.is_some());
        assert_eq!(
            jobs.files(&finished).iter().any(|file| file == "retry.txt"),
            choice == "yes"
        );
        assert_eq!(retries(&jobs.machine).len(), usize::from(choice == "yes"));
    }
}

#[test]
fn a_late_answer_and_the_retry_arrive_in_order() {
    let machine = Machine::running();
    let id = machine.start_session(&format!("{YES}\n{FIRST}"));
    let number = late(&machine, &id)[0];
    let mut watch = machine.device();
    watch.send(b"\"watch\"\n");
    loop {
        let Some(Reply::News(news)) = watch.next() else {
            panic!("no news")
        };
        if let News::Session(session) = news
            && session.info.id == id
        {
            assert_eq!(session.info.state, SessionState::NeedsYou);
            break;
        }
    }
    let mut follow = machine.device().follow(&id, 0);
    let mut entries = follow.until(SessionState::NeedsYou);
    assert_eq!(answer(&entries, number), None);
    assert_eq!(machine.answer(&id, number, "yes"), Reply::Done);
    entries.extend(follow.until(SessionState::Ready));
    let original = entries
        .iter()
        .position(
            |entry| matches!(&entry.item, Item::Answered { question, .. } if *question == number),
        )
        .unwrap();
    let sent = entries
        .iter()
        .position(|entry| matches!(&entry.item, Item::Notice { text } if text.contains(RETRY)))
        .unwrap();
    let again = questions(&entries).last().unwrap();
    let automatic = entries
        .iter()
        .position(
            |entry| matches!(&entry.item, Item::Answered { question, .. } if *question == again),
        )
        .unwrap();
    assert!(original < sent && sent < automatic, "{entries:?}");
}

#[test]
fn session_commands_while_a_late_question_waits() {
    let machine = Machine::running();
    let id = machine.start_session(FIRST);
    let number = late(&machine, &id)[0];
    let continued = machine.ask(Request::Continue {
        session: id.clone(),
    });
    assert!(
        matches!(continued, Reply::Problem(Problem::Other { text }) if text.starts_with("Answer"))
    );
    assert_eq!(answer(&machine.history(&id), number), None);
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    assert!(machine.info(&id).archived);
    assert_eq!(answer(&machine.history(&id), number), None);
    assert_eq!(machine.answer(&id, number, "no"), Reply::Done);

    machine.say(&id, FIRST);
    let number = next_question(&machine, &id, number);
    wait_until_late(&machine, &id, number);
    assert_eq!(
        machine.ask(Request::Cancel {
            session: id.clone()
        }),
        Reply::Done
    );
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(answer(&machine.history(&id), number), Some(&None));

    machine.say(&id, FIRST);
    let number = next_question(&machine, &id, number);
    let late_entry = wait_until_late(&machine, &id, number);
    machine.say(&id, "say new message");
    machine.wait_for(&id, SessionState::Ready);
    let history = machine.history(&id);
    assert_eq!(answer(&history, number), Some(&None));
    let after: Vec<_> = history
        .iter()
        .filter(|entry| entry.number > late_entry)
        .collect();
    assert!(matches!(
        &after[0].item,
        Item::Answered { choice: None, .. }
    ));
    assert!(matches!(&after[1].item, Item::User { text, .. } if text == "say new message"));

    machine.say(&id, FIRST);
    let number = next_question(&machine, &id, number);
    wait_until_late(&machine, &id, number);
    let deleted = machine.ask(Request::Delete {
        session: id.clone(),
        anyway: false,
    });
    assert_eq!(deleted, Reply::Done);
    assert!(matches!(
        machine.answer(&id, number, "yes"),
        Reply::Problem(Problem::NotFound { .. })
    ));
    assert!(retries(&machine).is_empty());
}

#[test]
fn talking_after_a_late_question_leaves_the_job_stopped() {
    let jobs = Jobs::new(None, json!({}));
    let job = pull_request(&format!("write work.txt work\n{FIRST}"));
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let number = late(&jobs.machine, &id)[0];
    jobs.machine.say(&id, "say just a conversation");
    jobs.machine.wait_for(&id, SessionState::Ready);
    jobs.wait_for(&job, RunState::Interrupted);
    assert!(jobs.pushed().is_empty());
    assert_eq!(answer(&jobs.machine.history(&id), number), Some(&None));
    jobs.machine.say(&id, &format!("{YES}\n{FIRST}"));
    let second = next_question(&jobs.machine, &id, number);
    wait_until_late(&jobs.machine, &id, second);
    assert_eq!(jobs.machine.answer(&id, second, "yes"), Reply::Done);
    jobs.machine.wait_for(&id, SessionState::Ready);
    jobs.wait_for(&job, RunState::Interrupted);
    assert_eq!(retries(&jobs.machine).len(), 1);
    assert!(jobs.pushed().is_empty());
    assert_eq!(
        jobs.machine.ask(Request::Continue { session: id }),
        Reply::Done
    );
    jobs.wait_for(&job, RunState::FinishedNotChecked);
}

#[test]
fn an_agent_error_closes_its_open_question() {
    let machine = Machine::running();
    let id = machine.start_session(&format!("{FIRST}\nfail the agent failed"));
    machine.wait_for(&id, SessionState::Failed);
    let history = machine.history(&id);
    let number = questions(&history).next().unwrap();
    assert_eq!(answer(&history, number), Some(&None));
    assert_eq!(
        machine.answer(&id, number, "yes"),
        Reply::Problem(Problem::QuestionGone)
    );
    assert!(retries(&machine).is_empty());
}

fn crash_during_retry(point: &str, sent: usize, recovers_waiting: bool) {
    let mut machine = Machine::running();
    let id = machine.start_session(&format!("{YES}\n{FIRST}"));
    let number = late(&machine, &id)[0];
    machine.stop();
    machine.start_and_die_at(point);
    machine.wait_until_answers();
    let mut device = machine.device();
    device.send(
        format!(
            "{}\n",
            serde_json::to_string(&Request::Answer {
                session: id.clone(),
                question: number,
                choice: "yes".into(),
            })
            .unwrap()
        )
        .as_bytes(),
    );
    machine.wait_until_dead();
    machine.start();
    if recovers_waiting {
        let next = next_question(&machine, &id, number);
        assert_eq!(machine.answer(&id, next, "no"), Reply::Done);
        machine.wait_for(&id, SessionState::Ready);
    } else {
        machine.wait_for(&id, SessionState::Interrupted);
    }
    let history = machine.history(&id);
    assert_eq!(answer(&history, number), Some(&Some("yes".into())));
    let auto_saved = history.iter().any(
        |entry| matches!(&entry.item, Item::Notice { text } if text.contains("automatically")),
    );
    assert_eq!(auto_saved, point == "automatic-answer-saved");
    assert_eq!(
        machine.answer(&id, number, "yes"),
        Reply::Problem(Problem::QuestionGone)
    );
    assert_eq!(retries(&machine).len(), sent);
    machine.restart();
    assert_eq!(retries(&machine).len(), sent);
}

#[test]
fn crash_before_saving_the_late_answer_leaves_it_open() {
    let mut machine = Machine::running();
    let id = machine.start_session(&format!("{YES}\n{FIRST}"));
    let number = late(&machine, &id)[0];
    machine.stop();
    machine.start_and_die_at("before-late-answer");
    machine.wait_until_answers();
    let mut device = machine.device();
    device.send(
        format!(
            "{}\n",
            serde_json::to_string(&Request::Answer {
                session: id.clone(),
                question: number,
                choice: "yes".into(),
            })
            .unwrap()
        )
        .as_bytes(),
    );
    machine.wait_until_dead();
    machine.start();
    assert_eq!(answer(&machine.history(&id), number), None);
    assert!(retries(&machine).is_empty());
    assert_eq!(machine.answer(&id, number, "yes"), Reply::Done);
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(retries(&machine).len(), 1);
}

#[test]
fn crash_after_late_answer_is_saved_sends_without_a_grant() {
    crash_during_retry("late-answer-saved", 1, true);
}

#[test]
fn crash_after_late_retry_is_marked_sending_leaves_it_unknown() {
    crash_during_retry("sending-saved", 0, false);
}

#[test]
fn crash_before_automatic_answer_does_not_send_the_retry_again() {
    crash_during_retry("before-automatic-answer", 1, false);
}

#[test]
fn crash_after_automatic_answer_does_not_send_the_retry_again() {
    crash_during_retry("automatic-answer-saved", 1, false);
}
