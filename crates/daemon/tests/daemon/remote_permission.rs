//! Full access on one of the user's computers starts only from a computer, never
//! from a phone (decision 0074). Here, a phone in the wrong hands tries every way.

use essorun_core::{
    api::{JobSettings, NewSession, Problem as Refusal},
    devices::COMPUTER_KEYS,
    permission::Permission,
};

use super::*;
use crate::{
    jobs::job,
    permission::{change, machine_that_notes_modes, modes},
};

struct Phone {
    keys: DeviceKeys,
    line: Client,
}

/// A computer and a phone of the user, and a machine with both in its list.
struct Place {
    machine: Machine,
    computer: Device,
    phone: Phone,
    daemon: Id,
    _server: ServerProcess,
    _folder: tempfile::TempDir,
}

impl Place {
    async fn new() -> Self {
        let mut machine = machine_that_notes_modes("0");
        machine.start();
        machine.add_project();
        let socket = machine.folder().join("private/daemon.sock");
        let folder = tempfile::tempdir_in("/tmp").unwrap();
        let (server, address) = address(folder.path()).await;
        let mut computer = Device::start(&address, folder.path()).await;
        let daemon = computer.pair(&socket, &address).await;
        let keys = DeviceKeys::random();
        let known = Known {
            id: Id::random(),
            device: keys.id(),
            kind: MemberKind::Phone,
            name: Name::new("phone").unwrap(),
        };
        computer.change(Edit::Add(&known)).await;
        computer.ready(&daemon).await;
        let line = Client::connect(&address, &keys.signing).await.unwrap();
        Self {
            machine,
            computer,
            phone: Phone { keys, line },
            daemon,
            _server: server,
            _folder: folder,
        }
    }

    /// The command-line tool or the Mac app is set up next to the daemon.
    fn becomes_a_computer(&self) {
        let private = self.machine.folder().join("private");
        std::fs::write(private.join(COMPUTER_KEYS), "").unwrap();
    }

    async fn computer_asks(&mut self, request: Request) -> Reply {
        self.computer.order(&self.daemon, request).await
    }

    async fn phone_asks(&mut self, request: Request) -> Reply {
        let Phone { keys, line } = &mut self.phone;
        let order = Order {
            id: Id::random(),
            from: keys.id().signer,
            to: self.daemon.clone(),
            sent: Moment::now(),
            lifetime_seconds: 30,
            request,
        };
        let list = &self.computer.list;
        let locked = order.lock(&keys.signing, list).unwrap().to_bytes();
        let route = ok(line, Kind::Command, locked).await;
        let answer = async {
            loop {
                let event = line.receive().await.unwrap();
                if event.kind == Kind::ForwardAnswer && event.body.starts_with(&route) {
                    return LockedAnswer::from_bytes(&event.body[16..])
                        .open(&keys.lock, list, &order.to, &order.id)
                        .unwrap()
                        .reply;
                }
            }
        };
        timeout(WAIT, answer).await.unwrap()
    }

    fn session(&self, permission: Permission, message: &str) -> NewSession {
        NewSession {
            permission: Some(permission),
            ..self.machine.new_session(message)
        }
    }

    /// Starts a session and waits until its agent is done.
    async fn done(&mut self, by_phone: bool, new: NewSession) -> Id {
        let (id, request) = (new.id.clone(), Request::Start(new));
        let reply = match by_phone {
            true => self.phone_asks(request).await,
            false => self.computer_asks(request).await,
        };
        assert!(matches!(reply, Reply::Session(_)), "{reply:?}");
        self.machine.wait_for(&id, SessionState::Ready);
        id
    }
}

fn say(session: &Id, text: &str, queue: bool) -> Request {
    Request::Say {
        id: Id::random(),
        session: session.clone(),
        text: text.into(),
        files: Vec::new(),
        queue,
    }
}

fn full_access(message: &str, name: &str) -> JobSettings {
    JobSettings {
        name: name.into(),
        permission: Some(Permission::FullAccess),
        ..job(message)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_gives_no_work_to_full_access_on_a_computer() {
    let mut place = Place::new().await;
    place.becomes_a_computer();

    let full = place.session(Permission::FullAccess, "say full");
    let full = place.done(false, full).await;
    let careful = place.session(Permission::Ask, "say careful");
    let careful = place.done(true, careful).await;
    let nightly = full_access("say night", "nightly");
    let added = place.computer_asks(Request::AddJob(nightly.clone())).await;
    assert!(matches!(added, Reply::Job(_)), "{added:?}");
    let before = (place.machine.messages(), modes(&place.machine));
    assert_eq!(before.1, ["full-access", "ask"]);

    let attacks = [
        Request::Start(place.session(Permission::FullAccess, "say stolen")),
        change(&careful, Permission::FullAccess),
        // It is there already, and the phone wants to be the one who chose it.
        change(&full, Permission::FullAccess),
        say(&full, "say stolen", false),
        say(&full, "say stolen", true),
        Request::Continue {
            session: full.clone(),
        },
        Request::Answer {
            session: full.clone(),
            question: 1,
            choice: "yes".into(),
        },
        Request::AnswerSaved {
            id: Id::random(),
            session: full.clone(),
            question: 1,
            choice: "yes".into(),
        },
        Request::RetryRun { run: full.clone() },
        Request::AddJob(full_access("say stolen", "stolen")),
        Request::ChangeJob(JobSettings {
            message: "say stolen".into(),
            ..nightly.clone()
        }),
        // An app that does not know the mode, or says so.
        Request::ChangeJob(JobSettings {
            message: "say stolen".into(),
            permission: None,
            ..nightly.clone()
        }),
        Request::RunJob {
            id: Id::random(),
            job: nightly.id.clone(),
        },
        Request::PauseJob {
            job: nightly.id.clone(),
            paused: false,
        },
    ];
    for attack in attacks {
        let reply = place.phone_asks(attack.clone()).await;
        assert!(
            matches!(&reply, Reply::Problem(Refusal::NotApplied { text }) if text.contains("from a computer")),
            "{attack:?}: {reply:?}"
        );
    }
    assert_eq!(
        (place.machine.messages(), modes(&place.machine)),
        before,
        "nothing has started"
    );
    let Reply::Jobs(jobs) = place.phone_asks(Request::Jobs).await else {
        panic!("the phone can still look")
    };
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].job, nightly);
    assert!(jobs[0].last_runs.is_empty());
    let info = place.machine.info(&careful);
    assert_eq!(info.permission, Some(Permission::Ask));

    // A phone can say what the user has seen.
    let see = Request::SeeRun {
        run: full.clone(),
        ended: Moment(1),
    };
    assert_eq!(place.phone_asks(see).await, Reply::Done);

    // A phone can always stop something or take freedom away.
    let paused = Request::PauseJob {
        job: nightly.id.clone(),
        paused: true,
    };
    assert!(matches!(place.phone_asks(paused).await, Reply::Job(_)));
    let cancel = Request::Cancel {
        session: full.clone(),
    };
    assert_eq!(place.phone_asks(cancel).await, Reply::Done);
    let less = place.phone_asks(change(&full, Permission::Ask)).await;
    assert!(matches!(less, Reply::Session(_)), "{less:?}");
    let said = place
        .phone_asks(say(&full, "say from the phone", false))
        .await;
    assert_eq!(said, Reply::Done);
    place.machine.wait_for(&full, SessionState::Ready);
    assert_eq!(modes(&place.machine), ["full-access", "ask", "ask"]);
    // And there is no way back.
    let back = place
        .phone_asks(change(&full, Permission::FullAccess))
        .await;
    assert!(matches!(back, Reply::Problem(_)), "{back:?}");

    // All other modes are for the phone too.
    let mut new = place.session(Permission::ApproveForMe, "say checked");
    new.agent = "claude-code".into();
    place.done(true, new).await;
}

/// On a VPS there are no keys of a computer. A Mac always counts as a computer.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn what_a_phone_started_on_a_vps_stops_when_the_vps_becomes_a_computer() {
    let mut place = Place::new().await;
    let new = place.session(Permission::FullAccess, "say one");
    let session = place.done(true, new).await;
    let nightly = full_access("say night", "nightly");
    let added = place.phone_asks(Request::AddJob(nightly.clone())).await;
    assert!(matches!(added, Reply::Job(_)), "{added:?}");
    assert_eq!(modes(&place.machine), ["full-access"]);

    place.becomes_a_computer();
    // Also a message from a computer does not start what a phone chose.
    assert_eq!(place.machine.try_to_say(&session, "say two"), Reply::Done);
    place.machine.wait_for(&session, SessionState::Failed);
    let story = place.machine.story(&session).join("\n");
    assert!(story.contains("phone chose Full access"), "{story}");
    let run = Id::random();
    place.machine.ask(Request::RunJob {
        id: run.clone(),
        job: nightly.id.clone(),
    });
    place.machine.wait_for(&run, SessionState::Failed);
    let Reply::Jobs(jobs) = place.machine.ask(Request::Jobs) else {
        panic!("no jobs")
    };
    assert_eq!(
        jobs[0].last_runs[0].state,
        essorun_core::api::RunState::Interrupted
    );
    assert_eq!(place.machine.messages(), ["say one"]);
    assert_eq!(modes(&place.machine), ["full-access"]);

    // The user chooses it again on the computer. The message still waits, and
    // goes to the agent once.
    let again = place.machine.ask(change(&session, Permission::FullAccess));
    assert!(matches!(again, Reply::Session(_)), "{again:?}");
    let go_on = Request::Continue {
        session: session.clone(),
    };
    assert_eq!(place.machine.ask(go_on), Reply::Done);
    place.machine.wait_for(&session, SessionState::Ready);
    assert_eq!(place.machine.messages(), ["say one", "say two"]);
    assert_eq!(modes(&place.machine), ["full-access", "full-access"]);
}
