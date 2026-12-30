use essorun_core::{
    api::{Item, Problem, Reply, Request, SessionState},
    id::Id,
};
use serde_json::{Value, json};

use crate::machine::{Machine, eventually};

fn ask(machine: &Machine, request: Value) -> Value {
    let mut device = machine.device();
    device.send(format!("{request}\n").as_bytes());
    serde_json::to_value(device.next().expect("a reply")).unwrap()
}

fn say(session: &Id, id: &Id, text: &str) -> Value {
    json!({"say": {"session": session, "id": id, "text": text, "queue": true}})
}

fn enqueue(machine: &Machine, session: &Id, text: &str) -> Id {
    let id = Id::random();
    let reply = ask(machine, say(session, &id, text));
    assert_eq!(reply["queued"]["id"], json!(id), "{reply}");
    id
}

fn queue(machine: &Machine, session: &Id) -> Value {
    ask(machine, json!({"queue": {"session": session}}))["queue"].clone()
}

fn continue_session(machine: &Machine, session: &Id) {
    assert_eq!(
        machine.ask(Request::Continue {
            session: session.clone()
        }),
        Reply::Done,
    );
}

#[test]
fn changed_files_leaves_waiting_and_sending_messages_alone() {
    let machine = Machine::running();
    let session = machine.start_session("write new.txt hello\nask first question");
    let first = machine.wait_for_question(&session);
    let sending = enqueue(&machine, &session, "ask second question");
    let taken = enqueue(&machine, &session, "write taken.txt unused");
    let review = || {
        machine.ask(Request::ChangedFiles {
            session: session.clone(),
        })
    };
    let before = queue(&machine, &session);
    let Reply::ChangedFiles(files) = review() else {
        panic!("expected a diff of the workspace");
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "new.txt");
    assert_eq!(queue(&machine, &session), before);

    let take = Request::TakeBack {
        session: session.clone(),
        message: taken,
        id: Id::random(),
    };
    let receipt = machine.ask(take.clone());
    assert!(matches!(receipt, Reply::TakenBack(_)));
    assert_eq!(review(), Reply::ChangedFiles(files.clone()));
    assert_eq!(machine.ask(take), receipt);

    assert_eq!(machine.answer(&session, first, "yes"), Reply::Done);
    machine.wait_for_word(&session, "second question");
    assert_eq!(review(), Reply::ChangedFiles(files));
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
    assert_eq!(
        machine.ask(Request::TakeBack {
            session,
            message: sending,
            id: Id::random()
        }),
        Reply::Problem(Problem::MessageSending)
    );
}

#[test]
fn the_queue_is_separate_from_the_history_and_goes_in_order() {
    let machine = Machine::running();
    let session = machine.start_session("ask first");
    let question = machine.wait_for_question(&session);
    assert_eq!(
        machine.try_to_say(&session, "say ordinary"),
        Reply::Problem(Problem::Busy)
    );
    let before = machine.info(&session);
    let first = enqueue(&machine, &session, "say queued one");
    let second = enqueue(&machine, &session, "say queued two");
    assert_eq!(
        ask(&machine, say(&session, &first, "say queued one"))["queued"]["id"],
        json!(first),
    );
    let mut plain = say(&session, &first, "say queued one");
    plain["say"].as_object_mut().unwrap().remove("queue");
    assert_eq!(ask(&machine, plain), json!("done"));
    let saved = queue(&machine, &session);
    assert_eq!(saved["messages"][0]["id"], json!(first));
    assert_eq!(saved["messages"][1]["id"], json!(second));
    assert_eq!(saved["paused"], false);
    let after = machine.info(&session);
    assert_eq!(after.newest, before.newest);
    let summary = serde_json::to_value(after).unwrap();
    assert_eq!(summary["queue"]["waiting"], 2);
    assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
    machine.wait_for_word(&session, "text: queued two");
    assert_eq!(
        machine.messages(),
        ["ask first", "say queued one", "say queued two"]
    );
    let history = machine.history(&session);
    let answer = history
        .iter()
        .position(|e| matches!(e.item, Item::Answered { .. }))
        .unwrap();
    let first = history
        .iter()
        .position(|e| matches!(&e.item, Item::User { text, .. } if text == "say queued one"))
        .unwrap();
    assert!(answer < first);
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
}

#[test]
fn restart_pauses_at_every_boundary_and_never_resends() {
    for point in [
        "done-saved",
        "before-sending:2",
        "sending-saved:2",
        "sent:2",
        "turn-ended:2",
        "done-saved:2",
    ] {
        let mut machine = Machine::running();
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        let session = machine.start_session("ask first");
        let question = machine.wait_for_question(&session);
        enqueue(&machine, &session, "say boundary");
        enqueue(&machine, &session, "say after boundary");
        let _ = machine.answer(&session, question, "yes");
        machine.wait_until_dead();
        machine.start();
        let saved = queue(&machine, &session);
        assert_eq!(saved["paused"], true, "{point}");
        assert_eq!(
            saved["messages"].as_array().unwrap().last().unwrap()["text"],
            "say after boundary",
            "{point}"
        );
        assert!(
            !machine
                .messages()
                .iter()
                .any(|text| text == "say after boundary"),
            "{point}"
        );
        assert!(
            !matches!(
                machine.info(&session).state,
                SessionState::Preparing | SessionState::Waiting | SessionState::Working
            ),
            "{point}"
        );

        let saved_user = machine
            .history(&session)
            .iter()
            .filter(
                |entry| matches!(&entry.item, Item::User { text, .. } if text == "say boundary"),
            )
            .count();
        let still_waits = saved["messages"].as_array().unwrap().len() == 2;
        assert_eq!(saved_user, usize::from(!still_waits), "{point}");

        machine.say(&session, "say only this");
        machine.wait_for_word(&session, "text: only this");
        assert_eq!(queue(&machine, &session)["paused"], true, "{point}");
        let before = machine
            .messages()
            .iter()
            .filter(|text| *text == "say boundary")
            .count();
        machine.wait_for(&session, SessionState::Ready);
        continue_session(&machine, &session);
        machine.wait_for_word(&session, "text: after boundary");
        let messages = machine.messages();
        assert_eq!(
            messages
                .iter()
                .filter(|text| *text == "say boundary")
                .count(),
            if saved["messages"].as_array().unwrap().len() == 2 {
                1
            } else {
                before
            },
            "{point}"
        );
        assert!(before <= 1, "{point}");
        assert_eq!(
            messages
                .iter()
                .filter(|text| *text == "say after boundary")
                .count(),
            1,
            "{point}"
        );
    }
}

#[test]
fn take_back_is_repeatable_and_keeps_the_upload_after_restart() {
    let mut machine = Machine::running();
    let session = machine.start_session("ask first");
    machine.wait_for_question(&session);
    let file = Id::random();
    assert_eq!(
        machine.ask(Request::AddFile {
            id: file.clone(),
            name: "notes.txt".into(),
            size: 1,
            offset: 0,
            bytes: "eA==".into(),
        }),
        Reply::Done
    );
    let message = Id::random();
    let original = json!({"say": {"session": session, "id": message, "text": "say edit me", "queue": true, "files": [file]}});
    assert_eq!(
        ask(&machine, original.clone())["queued"]["id"],
        json!(message)
    );
    let take = json!({"take-back": {"session": session, "message": message, "id": Id::random()}});
    let reply = ask(&machine, take.clone());
    assert_eq!(reply["taken-back"]["text"], "say edit me", "{reply}");
    assert_eq!(reply["taken-back"]["files"][0]["id"], json!(file));
    machine.restart();
    assert_eq!(ask(&machine, take), reply);
    assert_eq!(
        ask(
            &machine,
            json!({"take-back": {"session": session, "message": message, "id": Id::random()}})
        ),
        json!({"problem": "message-gone"})
    );
    assert_eq!(ask(&machine, original), json!("done"));
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
    assert_eq!(queue(&machine, &session)["paused"], false);
    machine.say(&session, "ask before resend");
    machine.wait_for_question(&session);
    let new = Id::random();
    let resent = json!({"say": {"session": session, "id": new, "text": "say edited", "queue": true, "files": [file]}});
    assert_eq!(ask(&machine, resent)["queued"]["id"], json!(new));
    let twice = json!({"say": {"session": session, "id": Id::random(), "text": "say again", "queue": true, "files": [file]}});
    assert!(ask(&machine, twice).get("problem").is_some());
}

#[test]
fn a_paused_queue_has_a_limit_and_can_be_dropped_at_rest() {
    let machine = Machine::running();
    let session = machine.start_session("ask first");
    machine.wait_for_question(&session);
    let first = enqueue(&machine, &session, "say first queued");
    for i in 1..50 {
        enqueue(&machine, &session, &format!("say queued {i}"));
    }
    let refused = ask(&machine, say(&session, &Id::random(), "say overflow"));
    assert_eq!(refused, json!({"problem": "queue-full"}));
    assert_eq!(
        machine.ask(Request::Cancel {
            session: session.clone()
        }),
        Reply::Done
    );
    eventually("the queue is paused", || {
        (queue(&machine, &session)["paused"] == true).then_some(())
    });
    assert_eq!(
        queue(&machine, &session)["messages"]
            .as_array()
            .unwrap()
            .len(),
        50
    );
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(
        machine.ask(Request::Cancel {
            session: session.clone()
        }),
        Reply::Done
    );
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
    assert!(
        machine
            .story(&session)
            .join("\n")
            .contains("say first queued")
    );
    assert_eq!(
        ask(&machine, say(&session, &first, "say first queued")),
        json!("done")
    );
    assert!(
        ask(&machine, say(&session, &first, "say another text"))
            .get("problem")
            .is_some()
    );
}

#[test]
fn the_last_late_answer_releases_the_queue_with_essoruns_retry_first() {
    for choice in ["yes", "no"] {
        let machine = Machine::running();
        let session = machine.start_session("ask-late example.com");
        let question = machine.wait_for_question(&session);
        machine.wait_for_word(&session, "You can still answer");
        enqueue(&machine, &session, "say after late answer");
        assert_eq!(machine.answer(&session, question, choice), Reply::Done);
        machine.wait_for_word(&session, "text: after late answer");
        let sent = machine.messages();
        assert_eq!(sent.len(), if choice == "yes" { 3 } else { 2 }, "{sent:?}");
        if choice == "yes" {
            assert!(sent[1].starts_with("The user answered after your turn ended."));
        }
        assert_eq!(sent.last().unwrap(), "say after late answer");
    }
}

#[test]
fn a_job_publishes_before_the_queue_and_the_queue_is_just_a_talk() {
    use crate::jobs::{Jobs, pull_request};

    let jobs = Jobs::new(Some("test -f work.txt"), json!({}));
    let mut job = pull_request("ask work\nwrite work.txt from-work\nsay published answer");
    job.check = true;
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let machine = &jobs.machine;
    let question = machine.wait_for_question(&id);
    enqueue(machine, &id, "write talk.txt from-talk\nsay talk answer");
    let refused = ask(
        machine,
        json!({"say": {
            "session": id, "id": Id::random(), "text": "with file", "queue": true,
            "files": [Id::random()],
        }}),
    );
    assert!(
        refused
            .to_string()
            .contains("job cannot have attached files"),
        "{refused}"
    );
    assert_eq!(machine.answer(&id, question, "yes"), Reply::Done);
    let run = jobs.over(&job);
    assert!(run.pull_request.is_some(), "{run:?}");
    machine.wait_for_word(&id, "text: talk answer");
    assert!(machine.info(&id).workspace.join("talk.txt").is_file());
    assert!(jobs.files(&run).iter().all(|file| file != "talk.txt"));
    assert!(!jobs.read("pull-text").contains("talk answer"));
}

#[test]
fn a_crashed_agent_pauses_the_queue_and_a_normal_say_leaves_it_paused() {
    let machine = Machine::running();
    let session = machine.start_session("ask first\ncrash");
    let question = machine.wait_for_question(&session);
    enqueue(&machine, &session, "say after crash");
    assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
    machine.wait_for(&session, SessionState::Interrupted);
    let new = Id::random();
    assert_eq!(
        ask(&machine, say(&session, &new, "say after first in queue"))["queued"]["paused"],
        true
    );
    machine.say(&session, "say by itself");
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(machine.messages(), ["ask first | crash", "say by itself"]);
    assert_eq!(
        machine.ask(Request::Archive {
            session: session.clone()
        }),
        Reply::Done
    );
    assert!(machine.info(&session).archived);
    assert_eq!(queue(&machine, &session)["paused"], true);
    continue_session(&machine, &session);
    machine.wait_for_word(&session, "text: after first in queue");
    assert_eq!(
        &machine.messages()[2..],
        ["say after crash", "say after first in queue"]
    );
    machine.wait_for(&session, SessionState::Ready);
    let immediate = Id::random();
    assert_eq!(
        ask(&machine, say(&session, &immediate, "say at rest")),
        json!("done")
    );
    machine.wait_for_word(&session, "text: at rest");
    let take = ask(
        &machine,
        json!({"take-back": {
            "id": Id::random(), "session": session, "message": immediate
        }}),
    );
    assert_eq!(take, json!({"problem": "message-sending"}));
    assert_eq!(
        ask(&machine, say(&session, &immediate, "say at rest")),
        json!("done")
    );
    machine.wait_for(&session, SessionState::Ready);
    machine.say(&session, "ask before delete");
    machine.wait_for_question(&session);
    enqueue(&machine, &session, "say delete this queued text");
    assert_eq!(
        machine.ask(Request::Delete {
            session: session.clone(),
            anyway: true
        }),
        Reply::Done
    );
    assert!(
        ask(&machine, json!({"queue": {"session": session}}))
            .get("problem")
            .is_some()
    );
}

#[test]
fn follow_and_watch_report_queue_changes_without_new_history() {
    use essorun_core::api::News;

    let machine = Machine::running();
    let session = machine.start_session("ask first");
    machine.wait_for_question(&session);
    let initial = machine.info(&session);
    let mut follow = machine.device().follow(&session, initial.newest);
    assert!(matches!(follow.next(), Some(Reply::History { .. })));
    let mut watch = machine.device();
    watch.send(b"\"watch\"\n");
    while watch.next().expect("the Watch snapshot stays open") != Reply::News(News::SnapshotDone) {}

    let id = enqueue(&machine, &session, "say waiting");
    let Some(Reply::History {
        session: updated,
        entries,
    }) = follow.next()
    else {
        panic!("no Follow update");
    };
    assert!(entries.is_empty());
    assert_eq!(updated.queue.waiting, 1);
    assert!(updated.queue.version > initial.queue.version);
    loop {
        if let Reply::News(News::Session(row)) = watch.next().expect("the Watch stream stays open")
            && row.info.id == session
            && row.info.queue.waiting == 1
        {
            assert_eq!(row.info.queue, updated.queue);
            break;
        }
    }

    assert_eq!(
        ask(
            &machine,
            json!({"take-back": {
                "id": Id::random(), "session": session, "message": id,
            }})
        )["taken-back"]["message"],
        json!(id)
    );
    let Some(Reply::History {
        session: taken,
        entries,
    }) = follow.next()
    else {
        panic!("no Follow update after take-back");
    };
    assert!(entries.is_empty());
    assert_eq!(taken.queue.waiting, 0);
    assert!(taken.queue.version > updated.queue.version);
}

#[test]
fn a_large_queue_can_be_read_one_page_at_a_time() {
    let machine = Machine::running();
    let session = machine.start_session("ask first");
    machine.wait_for_question(&session);
    let text = "\u{1}".repeat(1024 * 1024);
    let ids: Vec<_> = (0..3).map(|_| enqueue(&machine, &session, &text)).collect();
    let page = queue(&machine, &session);
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
    assert_eq!(page["next"], json!(ids[1]));
    let last = ask(
        &machine,
        json!({"queue": {"session": session, "after": ids[1]}}),
    );
    let last = &last["queue"];
    assert_eq!(last["version"], page["version"]);
    assert_eq!(last["messages"].as_array().unwrap().len(), 1);
    assert_eq!(last["messages"][0]["id"], json!(ids[2]));
    assert_eq!(last["messages"][0]["text"].as_str(), Some(text.as_str()));
}

#[test]
fn a_cancelled_turn_after_a_refused_permission_pauses_the_queue() {
    let mut machine = Machine::new();
    machine.set_agent_behind(
        r#""$@" | sed -u 's/"stopReason":"end_turn"/"stopReason":"cancelled"/g'"#,
    );
    machine.start();
    machine.add_project();
    let session = machine.start_session("ask first");
    let question = machine.wait_for_question(&session);
    enqueue(&machine, &session, "say after refusal");
    assert_eq!(machine.answer(&session, question, "no"), Reply::Done);
    machine.wait_for(&session, SessionState::Ready);
    let saved = queue(&machine, &session);
    assert_eq!(saved["paused"], true);
    assert_eq!(saved["messages"][0]["text"], "say after refusal");
    assert_eq!(machine.messages(), ["ask first"]);
}

#[test]
fn a_failed_job_can_be_retried_without_releasing_its_queue() {
    use crate::jobs::{Jobs, pull_request};

    let jobs = Jobs::new(None, json!({}));
    jobs.write("gh-says", "temporarily unavailable");
    let job = pull_request("ask work\nwrite work.txt from-work");
    jobs.add(&job);
    let session = jobs.run_now(&job);
    let machine = &jobs.machine;
    let question = machine.wait_for_question(&session);
    enqueue(machine, &session, "say after retry");
    assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
    let failed = jobs.over(&job);
    assert_eq!(failed.state, essorun_core::api::RunState::Failed);
    assert_eq!(queue(machine, &session)["paused"], true);
    std::fs::remove_file(machine.home().join("gh-says")).unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    jobs.wait_for(&job, essorun_core::api::RunState::FinishedNotChecked);
    assert_eq!(
        queue(machine, &session)["messages"][0]["text"],
        "say after retry"
    );
    assert_eq!(queue(machine, &session)["paused"], true);
    assert_eq!(machine.messages().len(), 1);
    continue_session(machine, &session);
    machine.wait_for_word(&session, "text: after retry");
    assert_eq!(machine.messages().len(), 2);
}

#[test]
fn setup_and_waiting_for_a_place_keep_queued_messages_off_the_agent() {
    let machine = Machine::with_limits(json!({"working": 1}));
    let busy = machine.start_session("say working\nwait 60000");
    machine.wait_for_word(&busy, "text: working");
    let gate = machine.home().join("release-setup");
    let mut project = machine.project_settings();
    project.name = "slow".into();
    project.setup = Some(format!(
        "touch setup-started; while [ ! -e '{}' ]; do sleep 0.1; done",
        gate.display(),
    ));
    assert_eq!(machine.ask(Request::AddProject(project)), Reply::Done);
    let mut start = machine.new_session("ask first");
    start.project = "slow".into();
    let session = start.id.clone();
    assert!(matches!(
        machine.ask(Request::Start(start)),
        Reply::Session(_)
    ));
    let work = machine.info(&session).workspace;
    eventually("setup is still running", || {
        work.join("setup-started").exists().then_some(())
    });
    assert_eq!(machine.info(&session).state, SessionState::Preparing);
    enqueue(&machine, &session, "say from setup");
    std::fs::write(gate, "").unwrap();
    machine.wait_for(&session, SessionState::Waiting);
    enqueue(&machine, &session, "say from waiting");
    assert_eq!(
        machine.ask(Request::Set {
            session: session.clone(),
            setting: "model".into(),
            value: "large".into(),
        }),
        Reply::Done
    );
    assert_eq!(machine.messages().len(), 1);
    assert_eq!(machine.ask(Request::Cancel { session: busy }), Reply::Done);
    let question = machine.wait_for_question(&session);
    assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
    machine.wait_for_word(&session, "text: from waiting");
    assert_eq!(
        &machine.messages()[2..],
        ["say from setup", "say from waiting"]
    );

    let db = essorun_store::daemon::DaemonStore::open_to_read(
        &machine.folder().join("private/daemon.db"),
    )
    .unwrap();
    let conversation = db.details(&session).unwrap().unwrap().conversation.unwrap();
    let state: Value = serde_json::from_slice(
        &std::fs::read(machine.fake().join(format!("{conversation}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(state["model"], "large");
}

#[test]
fn two_cancels_while_the_agent_is_stopping_leave_a_paused_queue() {
    let machine = Machine::with_limits(json!({"cancel": 10000}));
    let release = machine.home().join("release-turn");
    let session = machine.start_session(&format!(
        "run while [ ! -e '{}' ]; do sleep 0.1; done",
        release.display(),
    ));
    machine.wait_for_word(&session, "release-turn");
    enqueue(&machine, &session, "say still waiting");
    let cancel = Request::Cancel {
        session: session.clone(),
    };
    assert_eq!(machine.ask(cancel.clone()), Reply::Done);
    assert_eq!(machine.ask(cancel.clone()), Reply::Done);
    std::fs::write(release, "").unwrap();
    machine.wait_for(&session, SessionState::Ready);
    let waiting = queue(&machine, &session);
    assert_eq!(waiting["paused"], true);
    assert_eq!(waiting["messages"][0]["text"], "say still waiting");
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(machine.ask(cancel), Reply::Done);
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
}

#[test]
fn an_agent_that_cannot_start_leaves_the_queue_paused() {
    let mut machine = Machine::new();
    let release = machine.home().join("release-agent");
    machine.set_agent_behind(&format!(
        r#"while [ ! -e '{}' ]; do sleep 0.1; done; exec "$@" --signed-out"#,
        release.display(),
    ));
    machine.start();
    machine.add_project();
    let session = machine.start_session("say first");
    machine.wait_for(&session, SessionState::Working);
    enqueue(&machine, &session, "say after first");
    std::fs::write(release, "").unwrap();
    machine.wait_for(&session, SessionState::Failed);
    assert_eq!(queue(&machine, &session)["paused"], true);
    assert_eq!(
        queue(&machine, &session)["messages"][0]["text"],
        "say after first"
    );
    assert!(machine.messages().is_empty());
}

fn next_work(machine: &Machine, session: &Id, paused: bool) {
    machine.say(session, "ask next");
    let question = machine.wait_for_question(session);
    let id = enqueue(machine, session, "say new follow-up");
    let queue = queue(machine, session);
    assert_eq!(queue["paused"], paused);
    assert_eq!(
        queue["messages"].as_array().unwrap().last().unwrap()["id"],
        json!(id)
    );
    assert_eq!(machine.answer(session, question, "yes"), Reply::Done);
    if paused {
        machine.wait_for(session, SessionState::Ready);
        assert!(
            machine
                .messages()
                .iter()
                .all(|text| text != "say new follow-up")
        );
    } else {
        machine.wait_for_word(session, "text: new follow-up");
    }
}

#[test]
fn new_work_clears_an_empty_pause_after_stop() {
    check_after_turn("wait 60000", SessionState::Ready, true);
}

#[test]
fn new_work_clears_an_empty_pause_after_failure() {
    check_after_turn("fail after question", SessionState::Failed, false);
}

fn check_after_turn(last: &str, state: SessionState, stops: bool) {
    let machine = Machine::running();
    // Check an originally nonempty queue first.
    for keep in [true, false] {
        let session = machine.start_session(&format!("ask first\n{last}"));
        let question = machine.wait_for_question(&session);
        if keep {
            enqueue(&machine, &session, "say old follow-up");
        }
        let reply = if stops {
            machine.ask(Request::Cancel {
                session: session.clone(),
            })
        } else {
            machine.answer(&session, question, "yes")
        };
        assert_eq!(reply, Reply::Done);
        machine.wait_for(&session, state);
        assert_eq!(queue(&machine, &session)["paused"], true);
        if !keep {
            let at_rest = enqueue(&machine, &session, "say before work starts");
            let taken = ask(
                &machine,
                json!({"take-back": {
                    "id": Id::random(), "session": session, "message": at_rest,
                }}),
            );
            assert_eq!(taken["taken-back"]["message"], json!(at_rest));
            assert_eq!(queue(&machine, &session)["paused"], true);
        }
        next_work(&machine, &session, keep);
    }
}

#[test]
fn restart_pauses_only_a_nonempty_queue() {
    let mut machine = Machine::running();
    let pending = machine.start_session("ask first");
    machine.wait_for_question(&pending);
    enqueue(&machine, &pending, "say before restart");
    let empty = machine.start_session("ask stop");
    machine.wait_for_question(&empty);
    assert_eq!(
        machine.ask(Request::Cancel {
            session: empty.clone()
        }),
        Reply::Done
    );
    machine.wait_for(&empty, SessionState::Ready);
    assert_eq!(queue(&machine, &empty)["paused"], true);
    let resting = machine.start_session("say resting");
    machine.wait_for(&resting, SessionState::Ready);

    machine.restart();
    assert_eq!(queue(&machine, &pending)["paused"], true);
    next_work(&machine, &pending, true);
    assert_eq!(queue(&machine, &empty)["paused"], false);
    assert_eq!(
        ask(&machine, say(&resting, &Id::random(), "say straight away")),
        json!("done")
    );
    machine.wait_for_word(&resting, "text: straight away");
    next_work(&machine, &empty, false);
}

#[test]
fn new_work_clears_an_empty_pause_after_an_idle_agent_ends() {
    for keep in [true, false] {
        let machine = Machine::running();
        let session = machine.start_session("ask first");
        machine.wait_for_question(&session);
        if keep {
            enqueue(&machine, &session, "say old follow-up");
        }
        assert_eq!(
            machine.ask(Request::Cancel {
                session: session.clone()
            }),
            Reply::Done
        );
        machine.wait_for(&session, SessionState::Ready);
        machine.say(&session, "say before agent ends");
        machine.wait_for_word(&session, "text: before agent ends");
        machine.wait_for(&session, SessionState::Ready);
        for pid in machine
            .programs()
            .into_iter()
            .filter(|&pid| pid != machine.pid())
        {
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            )
            .unwrap();
        }
        machine.wait_for_word(&session, "The agent ended while it had nothing to do");
        assert_eq!(queue(&machine, &session)["paused"], true);
        next_work(&machine, &session, keep);
    }
}

#[test]
fn late_yes_clears_only_an_empty_pause() {
    for keep in [true, false] {
        let machine = Machine::running();
        let session = machine.start_session("ask first");
        machine.wait_for_question(&session);
        let id = enqueue(&machine, &session, "say old follow-up");
        assert_eq!(
            machine.ask(Request::Cancel {
                session: session.clone()
            }),
            Reply::Done
        );
        machine.wait_for(&session, SessionState::Ready);
        machine.say(
            &session,
            "on-late ask during the retry\nask-late example.com",
        );
        machine.wait_for_word(&session, "You can still answer");
        let question = machine.wait_for_question(&session);
        if !keep {
            let take = ask(
                &machine,
                json!({"take-back": {
                    "id": Id::random(), "session": session, "message": id
                }}),
            );
            assert_eq!(take["taken-back"]["message"], json!(id));
        }
        assert_eq!(queue(&machine, &session)["paused"], true);
        assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
        assert_eq!(queue(&machine, &session)["paused"], keep);
        if !keep {
            let retry = machine.wait_for_question(&session);
            enqueue(&machine, &session, "say after late yes");
            assert_eq!(machine.answer(&session, retry, "yes"), Reply::Done);
            machine.wait_for_word(&session, "text: after late yes");
        }
    }
}

#[test]
fn repeating_a_run_clears_an_empty_pause() {
    use crate::jobs::{Jobs, pull_request};

    use std::os::unix::fs::PermissionsExt;

    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write work.txt from-work");
    jobs.add(&job);
    jobs.write("gh-says", "temporarily unavailable");
    let session = jobs.run_now(&job);
    let failed = jobs.wait_for(&job, essorun_core::api::RunState::Failed);
    assert_eq!(queue(&jobs.machine, &session)["paused"], true);
    std::fs::remove_file(jobs.machine.home().join("gh-says")).unwrap();

    let gh = jobs.machine.programs_first().join("gh");
    std::fs::rename(&gh, gh.with_file_name("gh-original")).unwrap();
    std::fs::write(
        &gh,
        r#"#!/bin/sh
        cd "$(dirname "$0")/.."
        while [ ! -e release-retry ]; do sleep 0.1; done
        exec "$(dirname "$0")/gh-original" "$@""#,
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(jobs.retry(&failed), Reply::Run(_)));
    enqueue(&jobs.machine, &session, "say after repeated run");
    assert_eq!(queue(&jobs.machine, &session)["paused"], false);
    assert_eq!(jobs.machine.messages().len(), 1);
    jobs.write("release-retry", "");
    jobs.wait_for(&job, essorun_core::api::RunState::FinishedNotChecked);
    jobs.machine
        .wait_for_word(&session, "text: after repeated run");
}

const RETRIED: &str = "say retried once";

fn retry_fixture(stops: u32) -> Machine {
    let mut machine = Machine::new();
    machine.settings["stop_before_queued_send"] = json!(stops);
    machine
}

fn start_retry(machine: &Machine) -> (Id, Id) {
    let session = machine.start_session("ask first");
    let question = machine.wait_for_question(&session);
    let id = enqueue(machine, &session, RETRIED);
    enqueue(machine, &session, "say after retry");
    assert_eq!(machine.answer(&session, question, "yes"), Reply::Done);
    (session, id)
}

fn user_entries(machine: &Machine, session: &Id) -> usize {
    machine
        .history(session)
        .iter()
        .filter(|entry| matches!(&entry.item, Item::User { text, .. } if text == RETRIED))
        .count()
}

#[test]
fn a_stopped_idle_connector_gets_one_retry_of_a_queued_send() {
    let mut machine = retry_fixture(1);
    machine.start();
    machine.add_project();
    let (session, _) = start_retry(&machine);
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(
        machine.messages(),
        ["ask first", RETRIED, "say after retry"]
    );
    assert_eq!(user_entries(&machine, &session), 1);
}

#[test]
fn failed_reopen_keeps_the_retried_message_first_and_continue_sends_it_once() {
    let mut machine = retry_fixture(1);
    let opened = machine.home().join("opened");
    let allow = machine.home().join("allow");
    machine.set_agent_behind(&format!(
        r#"if [ -e '{opened}' ] && [ ! -e '{allow}' ]; then exit 7; fi
           touch '{opened}'; exec "$@""#,
        opened = opened.display(),
        allow = allow.display(),
    ));
    machine.start();
    machine.add_project();
    let (session, id) = start_retry(&machine);
    machine.wait_for(&session, SessionState::Failed);
    let saved = queue(&machine, &session);
    assert_eq!(saved["paused"], true);
    assert_eq!(saved["messages"][0]["id"], json!(id));
    assert_eq!(user_entries(&machine, &session), 1);
    assert_eq!(machine.messages(), ["ask first"]);
    std::fs::write(allow, "").unwrap();
    continue_session(&machine, &session);
    machine.wait_for_word(&session, "text: after retry");
    assert_eq!(
        machine.messages(),
        ["ask first", RETRIED, "say after retry"]
    );
    assert_eq!(user_entries(&machine, &session), 1);
}

#[test]
fn two_unsent_attempts_leave_the_first_message_available_to_take_back() {
    let mut machine = retry_fixture(2);
    machine.start();
    machine.add_project();
    let (session, id) = start_retry(&machine);
    machine.wait_for(&session, SessionState::Failed);
    let saved = queue(&machine, &session);
    assert_eq!(saved["paused"], true);
    assert_eq!(saved["messages"][0]["id"], json!(id));
    let taken = ask(
        &machine,
        json!({"take-back": {
            "id": Id::random(), "session": session, "message": id
        }}),
    );
    assert_eq!(taken["taken-back"]["text"], RETRIED);
    assert_eq!(
        queue(&machine, &session)["messages"][0]["text"],
        "say after retry"
    );
    assert_eq!(user_entries(&machine, &session), 1);
    assert_eq!(machine.messages(), ["ask first"]);
}

#[test]
fn restart_at_each_retry_step_never_resends_a_queued_message() {
    for (point, waits) in [
        ("give-back-saved", true),
        ("before-sending:3", true),
        ("sending-saved:2", false),
        ("before-give-back", false),
        ("sending-saved:3", false),
        ("sent:2", false),
        ("done-saved:2", false),
    ] {
        let mut machine = retry_fixture(1);
        machine.start();
        machine.add_project();
        machine.stop();
        machine.start_and_die_at(point);
        machine.wait_until_answers();
        let (session, id) = start_retry(&machine);
        machine.wait_until_dead();
        machine.settings["stop_before_queued_send"] = json!(0);
        machine.start();
        let saved = queue(&machine, &session);
        assert_eq!(saved["paused"], true, "{point}");
        assert_eq!(saved["messages"][0]["id"] == json!(id), waits, "{point}");
        assert_eq!(user_entries(&machine, &session), 1, "{point}");
        let before = machine
            .messages()
            .iter()
            .filter(|text| *text == RETRIED)
            .count();
        match point {
            "sent:2" => assert!(before <= 1, "{point}"),
            "done-saved:2" => assert_eq!(before, 1, "{point}"),
            _ => assert_eq!(before, 0, "{point}"),
        }
        assert!(
            machine
                .messages()
                .iter()
                .all(|text| text != "say after retry"),
            "{point}"
        );
        continue_session(&machine, &session);
        machine.wait_for_word(&session, "text: after retry");
        assert_eq!(
            machine
                .messages()
                .iter()
                .filter(|text| *text == RETRIED)
                .count(),
            before + usize::from(waits),
            "{point}"
        );
        assert_eq!(user_entries(&machine, &session), 1, "{point}");
    }
}

#[test]
fn a_second_cancel_after_stop_keeps_the_queue_during_the_grace_period() {
    let machine = Machine::running();
    let session = machine.start_session("ask stop");
    machine.wait_for_question(&session);
    enqueue(&machine, &session, "say kept for later");
    let cancel = Request::Cancel {
        session: session.clone(),
    };
    assert_eq!(machine.ask(cancel.clone()), Reply::Done);
    machine.wait_for(&session, SessionState::Ready);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(machine.ask(cancel.clone()), Reply::Done);
    assert_eq!(
        queue(&machine, &session)["messages"][0]["text"],
        "say kept for later"
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(machine.ask(cancel), Reply::Done);
    assert_eq!(queue(&machine, &session)["messages"], json!([]));
    machine.wait_for_word(&session, "You dropped what still waited");
    assert!(
        machine
            .story(&session)
            .join("\n")
            .contains("say kept for later")
    );
}

#[test]
fn a_skipped_run_keeps_its_session_and_does_not_send_its_task() {
    use crate::jobs::{Jobs, job};
    use essorun_core::api::RunState;

    let machine = Machine::new();
    let mut project = machine.project_settings();
    let release = machine.home().join("release-setup");
    project.setup = Some(format!(
        "while [ ! -e '{}' ]; do sleep 0.1; done",
        release.display(),
    ));
    let mut jobs = Jobs::with_project(machine, project, json!({}));
    let job = job("say the old job task");
    jobs.add(&job);
    jobs.set_clock(15);
    let id = jobs.wait_for(&job, RunState::Preparing).session.unwrap();
    let queued = enqueue(&jobs.machine, &id, "say kept after skip");
    jobs.machine.kill();
    jobs.set_clock(26);
    jobs.machine.start();
    let run = jobs.wait_for(&job, RunState::Skipped);
    assert_eq!(run.session.as_ref(), Some(&id));
    assert_eq!(
        queue(&jobs.machine, &id)["messages"][0]["id"],
        json!(queued)
    );
    assert_eq!(queue(&jobs.machine, &id)["paused"], true);
    jobs.machine.wait_for_word(&id, "more than 10 minutes late");
    assert!(jobs.machine.messages().is_empty());
    std::fs::write(release, "").unwrap();
    continue_session(&jobs.machine, &id);
    jobs.machine.wait_for_word(&id, "text: kept after skip");
    assert_eq!(jobs.machine.messages(), ["say kept after skip"]);
    assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Skipped);
}

fn stopped_job() -> (crate::jobs::Jobs, essorun_core::api::JobSettings, Id) {
    use crate::jobs::{Jobs, pull_request};

    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("write work.txt from-work\nask whether to finish");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    jobs.machine.wait_for_question(&id);
    enqueue(
        &jobs.machine,
        &id,
        "write talk.txt from-talk\nsay talk answer",
    );
    jobs.cancel(&id);
    jobs.wait_for(&job, essorun_core::api::RunState::Interrupted);
    (jobs, job, id)
}

#[test]
fn dropping_only_the_queue_keeps_a_started_run_resumable() {
    use essorun_core::api::RunState;

    let (jobs, job, id) = stopped_job();
    std::thread::sleep(std::time::Duration::from_millis(2100));
    jobs.cancel(&id);
    assert_eq!(queue(&jobs.machine, &id)["messages"], json!([]));
    assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Interrupted);
    continue_session(&jobs.machine, &id);
    jobs.wait_for(&job, RunState::FinishedNotChecked);
}

#[test]
fn continue_finishes_an_interrupted_run_before_sending_the_queue() {
    use essorun_core::api::RunState;

    let (jobs, job, id) = stopped_job();
    continue_session(&jobs.machine, &id);
    jobs.machine.wait_for_word(&id, "text: talk answer");
    let run = jobs.last_run(&job).unwrap();
    assert_eq!(run.state, RunState::FinishedNotChecked);
    assert!(run.pull_request.is_some());
    assert!(jobs.files(&run).iter().all(|file| file != "talk.txt"));
    assert!(jobs.machine.messages()[1].contains("finish the task"));
    assert!(jobs.machine.messages()[2].contains("write talk.txt"));
    check_continue_after_a_failed_run_sends_the_queue_as_talk();
}

fn check_continue_after_a_failed_run_sends_the_queue_as_talk() {
    use crate::jobs::{Jobs, pull_request};
    use essorun_core::api::RunState;

    let jobs = Jobs::new(None, json!({}));
    let job = pull_request("ask first\nwrite work.txt from-work");
    jobs.add(&job);
    jobs.write("gh-says", "temporarily unavailable");
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    enqueue(&jobs.machine, &id, "say after failed run");
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    jobs.wait_for(&job, RunState::Failed);
    assert_eq!(queue(&jobs.machine, &id)["paused"], true);
    continue_session(&jobs.machine, &id);
    jobs.machine.wait_for_word(&id, "text: after failed run");
    assert_eq!(jobs.last_run(&job).unwrap().state, RunState::Failed);
}

fn disk_gate(machine: &mut Machine) -> std::path::PathBuf {
    let gate = machine.home().join("disk-full");
    machine.settings["full_disk_gate"] = json!(gate);
    gate
}

#[test]
fn an_interrupted_run_keeps_its_queue_paused_after_a_plain_say() {
    use crate::jobs::{Jobs, pull_request};
    use essorun_core::api::RunState;

    let mut jobs = Jobs::new(None, json!({}));
    let job = pull_request("write work.txt from-work\nask whether to finish");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    jobs.machine.wait_for_question(&id);
    jobs.cancel(&id);
    jobs.wait_for(&job, RunState::Interrupted);
    jobs.machine.say(&id, "say ordinary talk");
    jobs.machine.wait_for_word(&id, "text: ordinary talk");
    jobs.machine.wait_for(&id, SessionState::Ready);

    let assert_queued_paused = |machine: &Machine, text| {
        let message = Id::random();
        let reply = ask(machine, say(&id, &message, text));
        assert_eq!(reply, json!({"queued": {"id": message, "paused": true}}));
        message
    };
    let message = assert_queued_paused(&jobs.machine, "say taken back");
    assert!(matches!(
        jobs.machine.ask(Request::TakeBack {
            session: id.clone(),
            message,
            id: Id::random()
        }),
        Reply::TakenBack(_)
    ));
    jobs.machine.restart();
    assert!(jobs.machine.info(&id).queue.paused);

    jobs.machine.say(&id, "ask during ordinary talk");
    let question = jobs.machine.wait_for_question(&id);
    continue_session(&jobs.machine, &id);
    assert_queued_paused(&jobs.machine, "say queued talk");
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    jobs.machine.wait_for(&id, SessionState::Ready);
    assert_eq!(queue(&jobs.machine, &id)["paused"], true);
    assert!(jobs.machine.info(&id).queue.paused);
    continue_session(&jobs.machine, &id);
    jobs.machine.wait_for_word(&id, "text: queued talk");
    assert_eq!(
        jobs.last_run(&job).unwrap().state,
        RunState::FinishedNotChecked
    );
    assert!(jobs.machine.messages()[3].contains("finish the task"));
}

#[test]
fn a_stop_while_the_finished_run_cannot_save_keeps_the_queue() {
    use crate::jobs::{Jobs, pull_request};
    use essorun_core::api::RunState;

    let mut machine = Machine::new();
    let disk = disk_gate(&mut machine);
    let jobs = Jobs::on(machine, None, json!({}));
    let job = pull_request("write work.txt from-work\nask whether to finish");
    jobs.add(&job);
    let id = jobs.run_now(&job);
    let question = jobs.machine.wait_for_question(&id);
    let message = enqueue(&jobs.machine, &id, "say kept after run");
    std::fs::write(&disk, "ready").unwrap();
    assert_eq!(jobs.machine.answer(&id, question, "yes"), Reply::Done);
    eventually("the run end could not be saved", || {
        disk.with_extension("tried").exists().then_some(())
    });
    let cancel = Request::Cancel {
        session: id.clone(),
    };
    assert!(
        matches!(jobs.machine.ask(cancel.clone()), Reply::Problem(Problem::Other { text }) if text.contains("full"))
    );
    assert_eq!(jobs.machine.ask(cancel.clone()), Reply::Done);
    std::fs::remove_file(disk).unwrap();
    jobs.wait_for(&job, RunState::FinishedNotChecked);
    assert_eq!(jobs.machine.ask(cancel), Reply::Done);
    assert_eq!(queue(&jobs.machine, &id)["paused"], true);
    assert_eq!(
        queue(&jobs.machine, &id)["messages"][0]["id"],
        json!(message)
    );
    assert_eq!(jobs.machine.messages().len(), 1);
    continue_session(&jobs.machine, &id);
    jobs.machine.wait_for_word(&id, "text: kept after run");
}

#[cfg(target_os = "linux")]
#[test]
fn an_idle_agent_pause_owed_to_disk_keeps_the_session_at_rest() {
    let mut machine = Machine::new();
    let disk = disk_gate(&mut machine);
    machine.start();
    machine.add_project();
    let id = machine.start_session("say first");
    machine.wait_for(&id, SessionState::Ready);
    let agent = machine
        .programs()
        .into_iter()
        .find(|&pid| pid != machine.pid())
        .unwrap();
    std::fs::write(&disk, "pause-queue").unwrap();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(agent),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    eventually("the idle pause could not be saved", || {
        disk.with_extension("tried").exists().then_some(())
    });

    assert_eq!(
        machine.ask(Request::Cancel {
            session: id.clone()
        }),
        Reply::Done
    );
    assert!(
        matches!(machine.try_to_say(&id, "say when saved"), Reply::Problem(Problem::Other { text }) if text.contains("full"))
    );
    assert_eq!(machine.info(&id).state, SessionState::Ready);
    std::fs::remove_file(disk).unwrap();
    machine.wait_for_word(&id, "The agent ended while it had nothing to do");
    machine.say(&id, "say when saved");
    machine.wait_for_word(&id, "text: when saved");
    assert_eq!(machine.messages(), ["say first", "say when saved"]);
}

#[test]
fn a_new_follow_up_wakes_the_queue_after_deferred_ready() {
    let mut machine = Machine::new();
    let disk = disk_gate(&mut machine);
    let opened = machine.home().join("opened");
    let release = machine.home().join("release");
    machine.set_agent_behind(&format!(
        r#"if [ -e '{opened}' ]; then
              while [ ! -e '{release}' ]; do sleep 0.1; done
           fi
           touch '{opened}'; exec "$@""#,
        opened = opened.display(),
        release = release.display(),
    ));
    machine.start();
    machine.add_project();
    let id = machine.start_session("say first");
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(
        machine.ask(Request::Archive {
            session: id.clone()
        }),
        Reply::Done
    );
    let first = Id::random();
    assert_eq!(
        ask(&machine, say(&id, &first, "say taken back")),
        json!("done")
    );
    let reply = machine.ask(Request::TakeBack {
        session: id.clone(),
        message: first,
        id: Id::random(),
    });
    assert!(matches!(reply, Reply::TakenBack(_)));
    std::fs::write(&disk, "ready").unwrap();
    std::fs::write(release, "").unwrap();
    eventually("Ready could not be saved", || {
        disk.with_extension("tried").exists().then_some(())
    });
    enqueue(&machine, &id, "say after deferred ready");
    std::fs::remove_file(disk).unwrap();
    machine.wait_for_word(&id, "text: after deferred ready");
    assert_eq!(
        machine.messages(),
        ["say first", "say after deferred ready"]
    );
}

#[test]
fn a_stop_owes_its_pause_and_starts_its_grace_when_saved() {
    let mut machine = Machine::new();
    let disk = disk_gate(&mut machine);
    let mut project = machine.project_settings();
    project.setup = Some("sleep 40".into());
    machine.start();
    assert_eq!(machine.ask(Request::AddProject(project)), Reply::Done);
    let id = machine.start_session("say first");
    machine.wait_for(&id, SessionState::Preparing);
    enqueue(&machine, &id, "say keep me");
    std::fs::write(&disk, "ready").unwrap();
    let cancel = Request::Cancel {
        session: id.clone(),
    };
    assert!(matches!(machine.ask(cancel.clone()), Reply::Problem(_)));
    assert!(disk.with_extension("tried").exists());
    std::thread::sleep(std::time::Duration::from_millis(2100));
    assert_eq!(machine.ask(cancel.clone()), Reply::Done);
    assert_eq!(queue(&machine, &id)["messages"][0]["text"], "say keep me");
    std::fs::remove_file(disk).unwrap();
    machine.wait_for_word(&id, "You stopped it before the message was sent");
    assert_eq!(machine.ask(cancel), Reply::Done);
    assert_eq!(queue(&machine, &id)["messages"][0]["text"], "say keep me");
    assert_eq!(queue(&machine, &id)["paused"], true);
}

#[test]
fn a_permission_that_cannot_be_saved_pauses_the_queue() {
    let mut machine = Machine::new();
    let disk = disk_gate(&mut machine);
    let release = machine.home().join("release");
    machine.start();
    machine.add_project();
    let id = machine.start_session(&format!(
        "say first\nrun while [ ! -e '{}' ]; do sleep 0.1; done\nask-late example.com",
        release.display(),
    ));
    machine.wait_for_word(&id, "release");
    enqueue(&machine, &id, "say after unsaved permission");
    std::fs::write(&disk, "question").unwrap();
    std::fs::write(release, "").unwrap();
    eventually("the question could not be saved", || {
        disk.with_extension("tried").exists().then_some(())
    });
    machine.wait_for(&id, SessionState::Ready);
    assert_eq!(queue(&machine, &id)["paused"], true);
    assert_eq!(
        queue(&machine, &id)["messages"][0]["text"],
        "say after unsaved permission"
    );
    assert_eq!(machine.messages().len(), 1);
}
