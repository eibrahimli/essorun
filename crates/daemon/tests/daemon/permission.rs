//! The permission mode of sessions and jobs: chosen, saved, changed and shown.
//! The fake agent writes down the mode in which it would have been started.

use essorun_core::{
    api::{JobSettings, Problem, Reply, Request, RunState, SessionState},
    id::Id,
    permission::Permission,
};
use serde_json::json;

use crate::{
    jobs::{Jobs, job},
    machine::{Machine, eventually},
};

/// A machine whose agent notes its mode at each start, after this many seconds.
pub fn machine_that_notes_modes(seconds: &str) -> Machine {
    let mut machine = Machine::new();
    let file = machine.fake().join("modes");
    machine.set_agent_behind(&format!(
        "sleep {seconds}; echo \"$ESSORUN_TEST_MODE\" >> '{}'; exec \"$@\"",
        file.display()
    ));
    machine
}

/// The mode of each start of the agent, the first one first.
pub fn modes(machine: &Machine) -> Vec<String> {
    let text = std::fs::read_to_string(machine.fake().join("modes")).unwrap_or_default();
    text.lines().map(Into::into).collect()
}

pub fn change(session: &Id, permission: Permission) -> Request {
    Request::ChangePermission {
        session: session.clone(),
        permission,
    }
}

pub fn has_changed(machine: &Machine, session: &Id, permission: Permission) {
    let reply = machine.ask(change(session, permission));
    assert!(
        matches!(&reply, Reply::Session(info) if info.permission == Some(permission)),
        "{reply:?}"
    );
}

#[track_caller]
fn refused(reply: Reply, word: &str) {
    let Reply::Problem(problem @ Problem::NotApplied { .. }) = reply else {
        panic!("{reply:?}")
    };
    assert!(problem.to_string().contains(word), "{problem}");
}

#[test]
fn a_session_keeps_its_mode_and_gets_another_one_when_the_user_wants_it() {
    let mut machine = machine_that_notes_modes("0");
    machine.start();
    machine.add_project();
    let session = machine.start_session("remember otter");
    let info = machine.wait_for(&session, SessionState::Ready);
    assert_eq!(info.permission, Some(Permission::Ask));
    assert_eq!(modes(&machine), ["ask"]);

    let open_agents = || match machine.ask(Request::Status) {
        Reply::Status(status) => status.sessions_open,
        other => panic!("{other:?}"),
    };
    assert_eq!(open_agents(), 1);
    has_changed(&machine, &session, Permission::FullAccess);
    assert_eq!(open_agents(), 0, "the agent with the old mode is closed");
    machine.say(&session, "recall");
    machine.wait_for_word(&session, "otter");
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(modes(&machine), ["ask", "full-access"]);

    // The same mode once more changes nothing.
    has_changed(&machine, &session, Permission::FullAccess);
    assert_eq!(open_agents(), 1);
    let story = machine.story(&session);
    let notices = story
        .iter()
        .filter(|line| line.contains("permission mode is now"));
    assert_eq!(notices.count(), 1, "{story:#?}");

    machine.kill();
    machine.start();
    assert_eq!(
        machine.info(&session).permission,
        Some(Permission::FullAccess)
    );
    has_changed(&machine, &session, Permission::Ask);
    machine.kill();
    machine.start();
    machine.say(&session, "say careful");
    machine.wait_for_word(&session, "careful");
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(modes(&machine), ["ask", "full-access", "ask"]);
    assert_eq!(
        machine.messages(),
        ["remember otter", "recall", "say careful"]
    );
}

#[test]
fn a_change_while_the_agent_works_counts_from_the_next_message_on() {
    let mut machine = machine_that_notes_modes("0");
    machine.start();
    machine.add_project();
    let mut new = machine.new_session("wait 1500\nsay one");
    new.agent = "claude-code".into();
    new.permission = Some(Permission::FullAccess);
    let session = new.id.clone();
    assert!(matches!(
        machine.ask(Request::Start(new)),
        Reply::Session(_)
    ));
    eventually("the agent works", || {
        (machine.messages().len() == 1).then_some(())
    });
    has_changed(&machine, &session, Permission::AcceptEdits);
    let queued = machine.ask(Request::Say {
        id: Id::random(),
        session: session.clone(),
        text: "say two".into(),
        files: Vec::new(),
        queue: true,
    });
    assert!(matches!(queued, Reply::Queued { .. }), "{queued:?}");
    assert_eq!(modes(&machine), ["full-access"]);
    machine.wait_for_word(&session, "text: two");
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(modes(&machine), ["full-access", "accept-edits"]);
    assert_eq!(machine.messages().len(), 2);
}

/// The notes about a changed mode, and how many lines stand before the first one.
fn mode_notes(machine: &Machine, session: &Id) -> (Vec<String>, usize) {
    let story = machine.story(session);
    let is_note = |line: &String| line.contains("permission mode is now");
    let before = story.iter().take_while(|line| !is_note(line)).count();
    (story.into_iter().filter(is_note).collect(), before)
}

/// Nothing else saves the history in time here, and the daemon dies at once.
#[test]
fn the_note_about_a_new_mode_is_saved_before_the_answer() {
    let mut machine = Machine::with_limits(json!({ "collect": 600_000 }));
    let session = machine.start_session("say hi");
    machine.wait_for(&session, SessionState::Ready);
    has_changed(&machine, &session, Permission::FullAccess);
    machine.kill();
    machine.start();
    let (notes, _) = mode_notes(&machine, &session);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("Full access"), "{notes:?}");
    has_changed(&machine, &session, Permission::FullAccess);
    has_changed(&machine, &session, Permission::Ask);
    let (notes, _) = mode_notes(&machine, &session);
    assert_eq!(notes.len(), 2, "{notes:?}");
    machine.restart();
    assert_eq!(mode_notes(&machine, &session).0, notes);
}

/// What the agent said before stays before the note, and nothing is lost when the
/// disk does not take the change.
#[test]
fn a_new_mode_during_the_work_is_noted_once_and_in_order() {
    let mut machine = Machine::new();
    let gate = machine.home().join("disk-full");
    machine.settings["full_disk_gate"] = json!(gate);
    machine.settings["limits"] = json!({ "collect": 600_000 });
    machine.start();
    machine.add_project();
    let session = machine.start_session("say one\nwait 3000\nsay two");
    eventually("the agent works", || {
        (machine.messages().len() == 1).then_some(())
    });
    // The first word is with the daemon by then.
    std::thread::sleep(std::time::Duration::from_millis(1000));
    std::fs::write(&gate, "permission").unwrap();
    let reply = machine.ask(change(&session, Permission::FullAccess));
    assert!(matches!(reply, Reply::Problem(_)), "{reply:?}");
    assert_eq!(machine.info(&session).permission, Some(Permission::Ask));
    assert!(mode_notes(&machine, &session).0.is_empty());

    std::fs::remove_file(&gate).unwrap();
    has_changed(&machine, &session, Permission::FullAccess);
    let (notes, before) = mode_notes(&machine, &session);
    assert_eq!(notes.len(), 1);
    let story = machine.story(&session);
    assert_eq!(story[before - 1], "text: one", "{story:#?}");
    assert_eq!(story.len(), before + 1, "{story:#?}");
    machine.wait_for(&session, SessionState::Ready);
    let story = machine.story(&session);
    assert_eq!(story[before + 1], "text: two", "{story:#?}");
    assert_eq!(mode_notes(&machine, &session).0.len(), 1);
}

/// The user changes the mode while the agent is being opened.
#[test]
fn no_message_goes_to_an_agent_with_the_old_mode() {
    let mut machine = machine_that_notes_modes("1");
    machine.start();
    machine.add_project();
    let mut new = machine.new_session("say hi");
    new.permission = Some(Permission::FullAccess);
    let session = new.id.clone();
    machine.ask(Request::Start(new));
    machine.wait_for(&session, SessionState::Working);
    has_changed(&machine, &session, Permission::Ask);
    machine.wait_for(&session, SessionState::Ready);
    assert_eq!(modes(&machine).last().unwrap(), "ask");
    assert_eq!(machine.messages(), ["say hi"]);
}

#[test]
fn a_mode_that_the_agent_does_not_have_is_refused_everywhere() {
    let jobs = Jobs::new(None, json!({}));
    let machine = &jobs.machine;
    let mut new = machine.new_session("say hi");
    new.permission = Some(Permission::AcceptEdits);
    let word = "does not offer the permission mode \"Accept edits\"";
    refused(machine.ask(Request::Start(new)), word);
    assert_eq!(
        machine.ask(Request::Sessions { archived: false }),
        Reply::Sessions(Vec::new())
    );
    let session = machine.start_session("say hi");
    machine.wait_for(&session, SessionState::Ready);
    refused(machine.ask(change(&session, Permission::AcceptEdits)), word);
    assert_eq!(machine.info(&session).permission, Some(Permission::Ask));

    let wrong = JobSettings {
        permission: Some(Permission::AcceptEdits),
        ..job("say hi")
    };
    refused(jobs.try_to_add(&wrong), word);
    let good = job("say hi");
    jobs.add(&good);
    let wrong = JobSettings {
        permission: Some(Permission::AcceptEdits),
        ..good.clone()
    };
    refused(machine.ask(Request::ChangeJob(wrong)), word);
    assert_eq!(jobs.info(&good).job, good);

    // Nobody goes around the choice with a setting of the agent.
    let mut new = machine.new_session("say hi");
    new.settings.insert("mode".into(), "full-access".into());
    assert!(matches!(
        machine.ask(Request::Start(new)),
        Reply::Problem(_)
    ));
    let Reply::Status(status) = machine.ask(Request::Status) else {
        panic!("no status")
    };
    let codex = &status.agents[0];
    assert_eq!(codex.id, "codex");
    assert_eq!(
        codex.permissions,
        [
            Permission::Ask,
            Permission::ApproveForMe,
            Permission::FullAccess
        ]
    );
}

#[test]
fn a_run_keeps_the_mode_that_its_job_had_when_it_started() {
    let jobs = Jobs::on(machine_that_notes_modes("0"), None, json!({}));
    let mut job = JobSettings {
        permission: Some(Permission::FullAccess),
        ..job("ask may I work\nsay done")
    };
    assert_eq!(jobs.add(&job).job, job);
    jobs.set_clock(15);
    let run = jobs.wait_for(&job, RunState::NeedsYou);
    assert_eq!(modes(&jobs.machine), ["full-access"]);

    // Somebody who does not know the mode changes something else.
    job.permission = None;
    job.message = "say careful".into();
    let Reply::Job(info) = jobs.machine.ask(Request::ChangeJob(job.clone())) else {
        panic!("it was not changed")
    };
    assert_eq!(info.job.permission, Some(Permission::FullAccess));
    job.permission = Some(Permission::Ask);
    jobs.machine.ask(Request::ChangeJob(job.clone()));
    assert_eq!(jobs.info(&job).job, job);
    assert_eq!(
        jobs.machine.info(&run.id).permission,
        Some(Permission::FullAccess)
    );
    let question = jobs.machine.wait_for_question(&run.id);
    assert_eq!(jobs.machine.answer(&run.id, question, "yes"), Reply::Done);
    jobs.wait_for(&job, RunState::NothingChanged);
    jobs.run_now(&job);
    jobs.wait_for(&job, RunState::NothingChanged);
    assert_eq!(modes(&jobs.machine), ["full-access", "ask"]);

    // Full access for one agent is no choice for another one.
    job.permission = Some(Permission::FullAccess);
    jobs.machine.ask(Request::ChangeJob(job.clone()));
    job.permission = None;
    job.agent = "claude-code".into();
    jobs.machine.ask(Request::ChangeJob(job.clone()));
    assert_eq!(jobs.info(&job).job.mode(), Permission::AcceptEdits);
}

#[test]
fn closing_the_agent_stops_background_writes_without_a_control_group() {
    let mut machine = Machine::new();
    machine.no_agent_control_group = true;
    machine.start();
    machine.add_project();

    for kind in essorun_agent::AgentKind::ALL {
        for archive in [false, true] {
            let samples = machine
                .home()
                .join(format!("samples-{}-{archive}", kind.id()));
            let release = samples.with_extension("release");
            let mut order = format!(
                "run (n=0; while [ \"$n\" -lt 100 ]; do echo x >> '{}'; \
                 n=$((n+1)); sleep 0.1; done) >/dev/null 2>&1 &",
                samples.display()
            );
            if !archive {
                order.push_str(&format!(
                    "\nrun while [ ! -f '{}' ]; do sleep 0.05; done",
                    release.display()
                ));
            }
            let mut new = machine.new_session(&order);
            new.agent = kind.id().into();
            new.permission = Some(Permission::FullAccess);
            let session = new.id.clone();
            assert!(matches!(
                machine.ask(Request::Start(new)),
                Reply::Session(_)
            ));
            eventually("the command writes", || samples.exists().then_some(()));
            if archive {
                machine.wait_for(&session, SessionState::Ready);
                assert_eq!(machine.ask(Request::Archive { session }), Reply::Done);
            } else {
                assert_eq!(machine.info(&session).state, SessionState::Working);
                has_changed(&machine, &session, Permission::Ask);
                std::fs::write(&release, "").unwrap();
                machine.wait_for(&session, SessionState::Ready);
                eventually("the old agent is closed", || {
                    match machine.ask(Request::Status) {
                        Reply::Status(status) if status.sessions_open == 0 => Some(()),
                        _ => None,
                    }
                });
            }
            let stopped = std::fs::read(&samples).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
            assert_eq!(
                std::fs::read(&samples).unwrap(),
                stopped,
                "{kind:?} archive={archive}"
            );
        }
    }
}
